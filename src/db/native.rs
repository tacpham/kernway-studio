//! Complete backups with each database's own engine, so that nothing is lost
//! — whatever the database holds besides tables (jobs, queues, policies,
//! events, extensions, users, grants, statistics, large objects…).
//!
//! A backup is a folder `<name>.kwbackup/`:
//!
//! * `manifest.json` — the database (type, server version, name, user), the
//!   engine used, the files, and an **inventory** taken at backup time: every
//!   object of the catalog, and each table's row count and content checksum;
//! * the database's own backup:
//!   * SQL Server — `database.bak`, a native `BACKUP DATABASE … WITH CHECKSUM,
//!     COPY_ONLY`, verified with `RESTORE VERIFYONLY` (the server also keeps
//!     it: a restore reads it there);
//!   * Oracle — `schema.dmp` + `export.log`, a Data Pump export of the schema
//!     (`DBMS_DATAPUMP`, consistent at one point in time), brought over the
//!     connection;
//!   * PostgreSQL — `database.pgdump`, `pg_dump --format=custom` of the whole
//!     database (every schema, extensions, policies, large objects…);
//!   * MySQL — `database.sql`, kernway's script made like `mysqldump`
//!     (`SHOW CREATE` of tables, views, routines, triggers and events, the rows
//!     with binary values in hex);
//!   * SQLite — `database.sqlite`, a copy of the file (`VACUUM INTO`);
//! * `portable.sql` (when asked) — kernway's portable script, to move a schema
//!   to another server version.
//!
//! A restore runs the same engine back, then takes the inventory of what it
//! restored and compares it with the manifest's: it says the database is
//! identical, or exactly what differs.

use super::backup::{self as script, RestoreMode};
use super::inventory::{self, Inventory};
use super::{ConnConfig, Driver, Kind};
use super::transfer::quote_str;
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub const FORMAT: &str = "kernway-backup";
pub const VERSION: u32 = 3;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Manifest {
    pub format: String,
    pub version: u32,
    /// `oracle`, `postgres`, `mysql`, `sqlserver`, `sqlite`.
    pub database_type: String,
    pub server_version: String,
    /// Database (PostgreSQL, MySQL, SQL Server, SQLite file) or schema (Oracle).
    pub database: String,
    pub user: String,
    /// What made it: `BACKUP DATABASE`, `Data Pump`, `pg_dump 18.1`…
    pub engine: String,
    /// Unix seconds.
    pub taken_at: u64,
    /// The backup's files (in the folder).
    pub files: Vec<String>,
    /// A copy kept on the database server (SQL Server: where RESTORE reads it).
    pub server_file: Option<String>,
    pub inventory: Inventory,
    pub notes: Vec<String>,
}

/// What a restore did, and how the result compares with the backup.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Restored {
    /// Differences between the inventory at backup time and now (empty: identical).
    pub differences: Vec<String>,
    pub inventory: Inventory,
    pub notes: Vec<String>,
}

fn rows(d: &mut dyn Driver, sql: &str) -> Result<Vec<Vec<Option<String>>>, String> {
    Ok(d.query(sql, 10_000_000)?.rows)
}

fn one(d: &mut dyn Driver, sql: &str) -> Result<String, String> {
    Ok(rows(d, sql)?.first().and_then(|r| r.first().cloned().flatten()).unwrap_or_default())
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn unhex(s: &str) -> Result<Vec<u8>, String> {
    let s = s.trim().trim_start_matches("0x").trim_start_matches("0X");
    if !s.len().is_multiple_of(2) {
        return Err("odd hex length".into());
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).map_err(|e| e.to_string())).collect()
}

fn hex(b: &[u8]) -> String {
    let mut s = String::with_capacity(b.len() * 2);
    for x in b {
        s.push_str(&format!("{x:02X}"));
    }
    s
}

/// Read a backup folder's manifest.
pub fn read_manifest(dir: &Path) -> Result<Manifest, String> {
    let p = if dir.is_file() { dir.to_path_buf() } else { dir.join("manifest.json") };
    let text = std::fs::read_to_string(&p).map_err(|e| format!("{}: {e}", p.display()))?;
    let m: Manifest = serde_json::from_str(&text).map_err(|e| format!("{}: not a kernway backup ({e})", p.display()))?;
    if m.format != FORMAT {
        return Err(format!("{}: not a kernway backup", p.display()));
    }
    Ok(m)
}

/// Back up the connection's database into the folder `dir` (created).
pub fn backup(d: &mut dyn Driver, cfg: &ConnConfig, dir: &Path, portable: bool, progress: &dyn Fn(&str)) -> Result<Manifest, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let kind = cfg.kind;
    // The engines run in sessions of their own: they would not see this
    // session's uncommitted changes, while the inventory would.
    let open_tx = match kind {
        Kind::Oracle => !one(d, "SELECT DBMS_TRANSACTION.LOCAL_TRANSACTION_ID FROM dual")?.is_empty(),
        Kind::Postgres => !one(d, "SELECT txid_current_if_assigned()::text")?.is_empty(),
        Kind::SqlServer => one(d, "SELECT @@TRANCOUNT")? != "0",
        _ => false,
    };
    if open_tx {
        return Err("this session has uncommitted changes: commit or roll back first (the backup holds committed data)".into());
    }
    progress("reading the catalog");
    let inv = inventory::take(d, kind, true, &|t| progress(&format!("checksum of {t}")))?;
    let mut m = Manifest { format: FORMAT.into(), version: VERSION, database_type: kind.id().into(), user: cfg.user.clone(), taken_at: now(), inventory: inv, ..Default::default() };
    match kind {
        Kind::Sqlite => {
            m.server_version = one(d, "SELECT sqlite_version()")?;
            m.database = cfg.database.clone();
            m.engine = format!("SQLite {} VACUUM INTO", m.server_version);
            let f = dir.join("database.sqlite");
            let _ = std::fs::remove_file(&f);
            progress("copying the database file");
            d.query(&format!("VACUUM INTO {}", quote_str(&f.display().to_string(), super::dialect(kind))), 1)?;
            m.files.push("database.sqlite".into());
        }
        Kind::SqlServer => mssql_backup(d, dir, &mut m, progress)?,
        Kind::Oracle => oracle_backup(d, dir, &mut m, progress)?,
        Kind::Postgres => pg_backup(d, cfg, dir, &mut m, progress)?,
        Kind::MySql => {
            m.server_version = one(d, "SELECT VERSION()")?;
            m.database = one(d, "SELECT DATABASE()")?;
            m.engine = "kernway (SHOW CREATE + rows, like mysqldump)".into();
            progress("writing the script");
            let b = script::backup(d, kind, &dir.join("database.sql"), true, &|t, n| progress(&format!("{t}: {n} rows")))?;
            for (o, why) in b.skipped {
                m.notes.push(format!("{o} could not be read: {why}"));
            }
            m.files.push("database.sql".into());
        }
        _ => return Err("backups need a SQL database".into()),
    }
    if portable && kind != Kind::MySql {
        progress("writing the portable script");
        match script::backup(d, kind, &dir.join("portable.sql"), true, &|_, _| {}) {
            Ok(_) => m.files.push("portable.sql".into()),
            Err(e) => m.notes.push(format!("portable script not written: {e}")),
        }
    }
    let text = serde_json::to_string_pretty(&m).map_err(|e| e.to_string())?;
    std::fs::write(dir.join("manifest.json"), text).map_err(|e| e.to_string())?;
    Ok(m)
}

/// Restore the backup in `dir` on the connection, then compare inventories.
pub fn restore(d: &mut dyn Driver, cfg: &ConnConfig, dir: &Path, mode: RestoreMode, progress: &dyn Fn(&str)) -> Result<Restored, String> {
    let dir = if dir.is_file() { dir.parent().unwrap_or(Path::new(".")).to_path_buf() } else { dir.to_path_buf() };
    let m = read_manifest(&dir)?;
    if m.database_type != cfg.kind.id() {
        return Err(format!("this backup is of a {} database, the connection is {}", m.database_type, cfg.kind.label()));
    }
    let mut out = Restored::default();
    match cfg.kind {
        Kind::Sqlite => sqlite_restore(d, &dir.join("database.sqlite"), progress)?,
        Kind::SqlServer => mssql_restore(d, &dir, &m, &mut out, progress)?,
        Kind::Oracle => oracle_restore(d, &dir, &m, mode, &mut out, progress)?,
        Kind::Postgres => pg_restore(d, cfg, &dir, mode, &mut out, progress)?,
        Kind::MySql => {
            progress("running the script");
            script::restore(d, cfg.kind, &dir.join("database.sql"), mode, &|n| progress(&format!("{n} statements")))?;
        }
        _ => return Err("backups need a SQL database".into()),
    }
    progress("checking the restored database");
    out.inventory = inventory::take(d, cfg.kind, true, &|t| progress(&format!("checksum of {t}")))?;
    out.differences = inventory::compare(&m.inventory, &out.inventory);
    Ok(out)
}

// ------------------------------------------------------------------ SQLite

fn sqlite_restore(d: &mut dyn Driver, file: &Path, progress: &dyn Fn(&str)) -> Result<(), String> {
    let dl = super::dialect(Kind::Sqlite);
    let q = |s: &str| super::transfer::ident(s, dl);
    progress("copying from the backup");
    d.query(&format!("ATTACH DATABASE {} AS kwsrc", quote_str(&file.display().to_string(), dl)), 1)?;
    let r = (|| -> Result<(), String> {
        d.query("PRAGMA foreign_keys = OFF", 1)?;
        // Empty the database: everything goes.
        for r in rows(d, "SELECT type, name FROM main.sqlite_master WHERE name NOT LIKE 'sqlite_%' AND type IN ('view', 'trigger', 'table') ORDER BY type = 'table'")? {
            let (t, n) = (r[0].clone().unwrap_or_default(), r[1].clone().unwrap_or_default());
            let _ = d.query(&format!("DROP {} IF EXISTS main.{}", t.to_uppercase(), q(&n)), 1);
        }
        let objs = rows(d, "SELECT type, name, sql FROM kwsrc.sqlite_master WHERE name NOT LIKE 'sqlite_%' AND sql IS NOT NULL ORDER BY CASE type WHEN 'table' THEN 0 WHEN 'index' THEN 1 WHEN 'view' THEN 2 ELSE 3 END, rowid")?;
        for o in objs.iter().filter(|o| o[0].as_deref() == Some("table")) {
            let name = o[1].clone().unwrap_or_default();
            d.query(o[2].as_deref().unwrap_or_default(), 1)?;
            let cols: Vec<String> = rows(d, &format!("SELECT name FROM pragma_table_xinfo({}, 'kwsrc') WHERE hidden = 0", quote_str(&name, dl)))?.into_iter().filter_map(|r| r[0].clone()).collect();
            let list = cols.iter().map(|c| q(c)).collect::<Vec<_>>().join(", ");
            d.query(&format!("INSERT INTO main.{t} ({list}) SELECT {list} FROM kwsrc.{t}", t = q(&name)), 1)?;
        }
        if one(d, "SELECT count(*) FROM kwsrc.sqlite_master WHERE name = 'sqlite_sequence'")? == "1" {
            d.query("DELETE FROM main.sqlite_sequence", 1)?;
            d.query("INSERT INTO main.sqlite_sequence SELECT * FROM kwsrc.sqlite_sequence", 1)?;
        }
        for o in objs.iter().filter(|o| o[0].as_deref() != Some("table")) {
            d.query(o[2].as_deref().unwrap_or_default(), 1)?;
        }
        let uv = one(d, "PRAGMA kwsrc.user_version")?;
        d.query(&format!("PRAGMA main.user_version = {}", uv.parse::<i64>().unwrap_or(0)), 1)?;
        d.query("PRAGMA foreign_keys = ON", 1)?;
        Ok(())
    })();
    let _ = d.query("DETACH DATABASE kwsrc", 1);
    r
}

// -------------------------------------------------------------- SQL Server

fn mssql_backup(d: &mut dyn Driver, dir: &Path, m: &mut Manifest, progress: &dyn Fn(&str)) -> Result<(), String> {
    m.server_version = one(d, "SELECT CAST(SERVERPROPERTY('ProductVersion') AS nvarchar(40)) + N' ' + CAST(SERVERPROPERTY('Edition') AS nvarchar(100))")?;
    m.database = one(d, "SELECT DB_NAME()")?;
    let folder = one(d, "SELECT CAST(COALESCE(SERVERPROPERTY('InstanceDefaultBackupPath'), SERVERPROPERTY('InstanceDefaultDataPath')) AS nvarchar(400))")?;
    let sep = if folder.contains('\\') { '\\' } else { '/' };
    let file = format!("{}{sep}kernway-{}-{}.bak", folder.trim_end_matches(['/', '\\']), m.database, m.taken_at);
    let lit = format!("N'{}'", file.replace('\'', "''"));
    let db = format!("[{}]", m.database.replace(']', "]]"));
    progress("BACKUP DATABASE");
    // Compressed when the edition can (not Express).
    if d.query(&format!("BACKUP DATABASE {db} TO DISK = {lit} WITH COPY_ONLY, CHECKSUM, INIT, FORMAT, COMPRESSION, NAME = N'kernway studio'"), 1).is_err() {
        d.query(&format!("BACKUP DATABASE {db} TO DISK = {lit} WITH COPY_ONLY, CHECKSUM, INIT, FORMAT, NAME = N'kernway studio'"), 1)?;
    }
    progress("RESTORE VERIFYONLY");
    d.query(&format!("RESTORE VERIFYONLY FROM DISK = {lit} WITH CHECKSUM"), 1)?;
    m.engine = "SQL Server BACKUP DATABASE (COPY_ONLY, CHECKSUM), verified".into();
    m.server_file = Some(file.clone());
    // A copy here too, read through the connection.
    match one(d, &format!("SELECT DATALENGTH(BulkColumn) FROM OPENROWSET(BULK {lit}, SINGLE_BLOB) x")) {
        Ok(len) => {
            let len: u64 = len.parse().unwrap_or(0);
            let mut f = std::io::BufWriter::new(std::fs::File::create(dir.join("database.bak")).map_err(|e| e.to_string())?);
            let chunk: u64 = 4 << 20;
            let mut off = 0u64;
            while off < len {
                progress(&format!("copying the backup here: {} of {} MB", off >> 20, len >> 20));
                let h = one(d, &format!("SELECT CONVERT(varchar(max), SUBSTRING(BulkColumn, {}, {chunk}), 2) FROM OPENROWSET(BULK {lit}, SINGLE_BLOB) x", off + 1))?;
                f.write_all(&unhex(&h)?).map_err(|e| e.to_string())?;
                off += chunk;
            }
            f.flush().map_err(|e| e.to_string())?;
            m.files.push("database.bak".into());
        }
        Err(e) => m.notes.push(format!("the .bak stays on the server only ({file}): reading it here needs ADMINISTER BULK OPERATIONS ({e})")),
    }
    Ok(())
}

fn mssql_restore(d: &mut dyn Driver, dir: &Path, m: &Manifest, out: &mut Restored, progress: &dyn Fn(&str)) -> Result<(), String> {
    let db = one(d, "SELECT DB_NAME()")?;
    let file = m.server_file.clone().ok_or("the backup has no server file")?;
    let lit = format!("N'{}'", file.replace('\'', "''"));
    // The .bak must be on the server (T-SQL cannot write it there).
    let list = rows(d, &format!("RESTORE FILELISTONLY FROM DISK = {lit}")).map_err(|e| {
        format!(
            "the backup file is not on the server ({file}): copy {} there (Remote Hosts ▸ SFTP, or docker cp), then Restore again — {e}",
            dir.join("database.bak").display()
        )
    })?;
    // Its files onto this database's files (by kind: data, log), when names differ.
    let current = rows(d, "SELECT type_desc, physical_name FROM sys.database_files ORDER BY file_id")?;
    let mut moves = vec![];
    let mut used = std::collections::HashSet::new();
    for f in &list {
        let (logical, ty) = (f[0].clone().unwrap_or_default(), f[2].clone().unwrap_or_default());
        let want = if ty == "L" { "LOG" } else { "ROWS" };
        if let Some((i, target)) = current.iter().enumerate().find(|(i, c)| c[0].as_deref() == Some(want) && !used.contains(i)).map(|(i, c)| (i, c[1].clone().unwrap_or_default())) {
            used.insert(i);
            moves.push(format!("MOVE N'{}' TO N'{}'", logical.replace('\'', "''"), target.replace('\'', "''")));
        }
    }
    let q = format!("[{}]", db.replace(']', "]]"));
    progress("RESTORE DATABASE");
    d.query("USE master", 1)?;
    let r = (|| -> Result<(), String> {
        d.query(&format!("ALTER DATABASE {q} SET SINGLE_USER WITH ROLLBACK IMMEDIATE"), 1)?;
        let with = std::iter::once("REPLACE".to_string()).chain(std::iter::once("CHECKSUM".into())).chain(moves).collect::<Vec<_>>().join(", ");
        d.query(&format!("RESTORE DATABASE {q} FROM DISK = {lit} WITH {with}"), 1)?;
        Ok(())
    })();
    let _ = d.query(&format!("ALTER DATABASE {q} SET MULTI_USER"), 1);
    d.query(&format!("USE {q}"), 1)?;
    r?;
    out.notes.push(format!("restored from {file} (on the server)"));
    Ok(())
}

// ------------------------------------------------------------------ Oracle

/// Bytes of a file in an Oracle directory, read in RAW chunks (streamed).
fn oracle_read_file(d: &mut dyn Driver, dir_obj: &str, name: &str, to: &Path, progress: &dyn Fn(&str)) -> Result<u64, String> {
    let bf = format!("BFILENAME({}, {})", quote_str(dir_obj, super::dialect(Kind::Oracle)), quote_str(name, super::dialect(Kind::Oracle)));
    let len: u64 = one(d, &format!("SELECT DBMS_LOB.GETLENGTH({bf}) FROM dual"))?.parse().unwrap_or(0);
    let chunk = 2000u64;
    let n = len.div_ceil(chunk);
    let mut f = std::io::BufWriter::new(std::fs::File::create(to).map_err(|e| format!("{}: {e}", to.display()))?);
    if n > 0 {
        let sql = format!(
            "WITH FUNCTION kw_chunk(o NUMBER) RETURN RAW IS b BFILE := {bf}; r RAW(2000); BEGIN DBMS_LOB.FILEOPEN(b); r := DBMS_LOB.SUBSTR(b, {chunk}, o); DBMS_LOB.FILECLOSE(b); RETURN r; END;
             SELECT kw_chunk((LEVEL - 1) * {chunk} + 1) FROM dual CONNECT BY LEVEL <= {n}"
        );
        let mut done = 0u64;
        let mut err: Option<String> = None;
        d.query_each(&sql, 500, &mut |batch| {
            for r in batch {
                let b = unhex(r.first().cloned().flatten().as_deref().unwrap_or(""))?;
                f.write_all(&b).map_err(|e| e.to_string())?;
                done += b.len() as u64;
            }
            progress(&format!("copying {name}: {} of {} MB", done >> 20, len >> 20));
            Ok(())
        })
        .map_err(|e| err.take().unwrap_or(e))?;
    }
    f.flush().map_err(|e| e.to_string())?;
    Ok(len)
}

/// Write a local file into an Oracle directory (UTL_FILE, 16 KB at a time).
fn oracle_write_file(d: &mut dyn Driver, dir_obj: &str, name: &str, from: &Path, progress: &dyn Fn(&str)) -> Result<(), String> {
    let data = std::fs::read(from).map_err(|e| format!("{}: {e}", from.display()))?;
    let dl = super::dialect(Kind::Oracle);
    let (dq, nq) = (quote_str(dir_obj, dl), quote_str(name, dl));
    d.query(&format!("DECLARE f UTL_FILE.FILE_TYPE; BEGIN f := UTL_FILE.FOPEN({dq}, {nq}, 'wb', 32767); UTL_FILE.FCLOSE(f); END;"), 1)?;
    for (i, c) in data.chunks(16000).enumerate() {
        if i % 64 == 0 {
            progress(&format!("sending {name}: {} of {} MB", (i * 16000) >> 20, data.len() >> 20));
        }
        d.query(&format!("DECLARE f UTL_FILE.FILE_TYPE; BEGIN f := UTL_FILE.FOPEN({dq}, {nq}, 'ab', 32767); UTL_FILE.PUT_RAW(f, HEXTORAW('{}'), TRUE); UTL_FILE.FCLOSE(f); END;", hex(c)), 1)?;
    }
    Ok(())
}

fn oracle_remove(d: &mut dyn Driver, dir_obj: &str, name: &str) {
    let dl = super::dialect(Kind::Oracle);
    let _ = d.query(&format!("BEGIN UTL_FILE.FREMOVE({}, {}); EXCEPTION WHEN OTHERS THEN NULL; END;", quote_str(dir_obj, dl), quote_str(name, dl)), 1);
}

const DP_DIR: &str = "DATA_PUMP_DIR";

/// Run a Data Pump job (export or import) and wait for it; errors with the
/// job's state when it did not complete.
fn oracle_datapump(d: &mut dyn Driver, setup: &str, job: &str) -> Result<(), String> {
    let plsql = format!(
        "DECLARE h NUMBER; st VARCHAR2(30);
         BEGIN
           {setup}
           DBMS_DATAPUMP.START_JOB(h);
           DBMS_DATAPUMP.WAIT_FOR_JOB(h, st);
           IF st NOT IN ('COMPLETED', 'COMPLETED WITH ERRORS') THEN RAISE_APPLICATION_ERROR(-20001, 'Data Pump job {job}: ' || st); END IF;
         EXCEPTION WHEN OTHERS THEN
           BEGIN DBMS_DATAPUMP.STOP_JOB(h, 1, 0); EXCEPTION WHEN OTHERS THEN NULL; END;
           RAISE;
         END;"
    );
    d.query(&plsql, 1).map(|_| ()).map_err(|e| {
        if e.contains("ORA-29283") || e.contains("ORA-39087") || e.contains("ORA-39070") || e.contains("ORA-22285") {
            format!("{e}\nData Pump needs the directory {DP_DIR}: ask the DBA for `GRANT READ, WRITE ON DIRECTORY {DP_DIR} TO {}`", "<user>")
        } else {
            e
        }
    })
}

fn oracle_backup(d: &mut dyn Driver, dir: &Path, m: &mut Manifest, progress: &dyn Fn(&str)) -> Result<(), String> {
    m.server_version = one(d, "SELECT banner_full FROM v$version WHERE ROWNUM = 1").or_else(|_| one(d, "SELECT version FROM product_component_version WHERE ROWNUM = 1"))?;
    m.database = one(d, "SELECT USER FROM dual")?;
    let tag = m.taken_at % 100_000_000;
    let (job, dmp, log) = (format!("KWEXP{tag}"), format!("kw_{}_{tag}.dmp", m.database.to_lowercase()), format!("kw_{}_{tag}.log", m.database.to_lowercase()));
    progress("Data Pump export");
    let dl = super::dialect(Kind::Oracle);
    let setup = format!(
        "h := DBMS_DATAPUMP.OPEN('EXPORT', 'SCHEMA', NULL, {j});
         DBMS_DATAPUMP.ADD_FILE(h, {f}, '{DP_DIR}', reusefile => 1);
         DBMS_DATAPUMP.ADD_FILE(h, {l}, '{DP_DIR}', NULL, DBMS_DATAPUMP.KU$_FILE_TYPE_LOG_FILE, 1);
         DBMS_DATAPUMP.METADATA_FILTER(h, 'SCHEMA_EXPR', '= ''' || USER || '''');
         -- Consistent at this SCN (exact; FLASHBACK_TIME maps to an SCN up to seconds off).
         DECLARE scn NUMBER; BEGIN
           EXECUTE IMMEDIATE 'SELECT DBMS_FLASHBACK.GET_SYSTEM_CHANGE_NUMBER FROM dual' INTO scn;
           DBMS_DATAPUMP.SET_PARAMETER(h, 'FLASHBACK_SCN', scn);
         EXCEPTION WHEN OTHERS THEN NULL; END;",
        j = quote_str(&job, dl),
        f = quote_str(&dmp, dl),
        l = quote_str(&log, dl)
    );
    let r = oracle_datapump(d, &setup, &job);
    let got_log = oracle_read_file(d, DP_DIR, &log, &dir.join("export.log"), progress).is_ok();
    r?;
    oracle_read_file(d, DP_DIR, &dmp, &dir.join("schema.dmp"), progress)?;
    oracle_remove(d, DP_DIR, &dmp);
    oracle_remove(d, DP_DIR, &log);
    m.engine = "Oracle Data Pump (DBMS_DATAPUMP, schema mode, consistent)".into();
    m.files.push("schema.dmp".into());
    if got_log {
        m.files.push("export.log".into());
        let text = std::fs::read_to_string(dir.join("export.log")).unwrap_or_default();
        for l in text.lines().filter(|l| l.contains("ORA-")) {
            m.notes.push(l.trim().to_string());
        }
        // Every table's rows are in the dump: its log says how many.
        let exported = datapump_rows(&text);
        for (t, want) in m.inventory.tables.iter().map(|(t, s)| (t.clone(), s.rows)) {
            let got = exported.iter().find(|(n, _)| *n == t).map(|(_, n)| *n);
            if got != Some(want) {
                return Err(format!("the Data Pump dump does not hold table {t} whole: {} rows exported, {want} in the database", got.map(|n| n.to_string()).unwrap_or_else(|| "no".into())));
            }
        }
    }
    Ok(())
}

fn oracle_restore(d: &mut dyn Driver, dir: &Path, m: &Manifest, mode: RestoreMode, out: &mut Restored, progress: &dyn Fn(&str)) -> Result<(), String> {
    let user = one(d, "SELECT USER FROM dual")?;
    let tag = now() % 100_000_000;
    let (job, dmp, log) = (format!("KWIMP{tag}"), format!("kw_restore_{tag}.dmp"), format!("kw_restore_{tag}.log"));
    oracle_write_file(d, DP_DIR, &dmp, &dir.join("schema.dmp"), progress)?;
    if mode == RestoreMode::Empty {
        progress("emptying the schema");
        oracle_empty_schema(d)?;
    }
    let dl = super::dialect(Kind::Oracle);
    let remap = if m.database != user { format!("DBMS_DATAPUMP.METADATA_REMAP(h, 'REMAP_SCHEMA', {}, USER);", quote_str(&m.database, dl)) } else { String::new() };
    let setup = format!(
        "h := DBMS_DATAPUMP.OPEN('IMPORT', 'SCHEMA', NULL, {j});
         DBMS_DATAPUMP.ADD_FILE(h, {f}, '{DP_DIR}');
         DBMS_DATAPUMP.ADD_FILE(h, {l}, '{DP_DIR}', NULL, DBMS_DATAPUMP.KU$_FILE_TYPE_LOG_FILE, 1);
         {remap}
         DBMS_DATAPUMP.SET_PARAMETER(h, 'TABLE_EXISTS_ACTION', 'REPLACE');",
        j = quote_str(&job, dl),
        f = quote_str(&dmp, dl),
        l = quote_str(&log, dl)
    );
    progress("Data Pump import");
    let r = oracle_datapump(d, &setup, &job);
    // The import's log stays in the backup folder (import.log).
    let local_log = dir.join("import.log");
    if oracle_read_file(d, DP_DIR, &log, &local_log, progress).is_ok() {
        let text = std::fs::read_to_string(&local_log).unwrap_or_default();
        // "already exists" is expected when replacing over existing objects.
        for l in text.lines().filter(|l| l.contains("ORA-") && !l.contains("ORA-31684")) {
            out.notes.push(l.trim().to_string());
        }
    }
    oracle_remove(d, DP_DIR, &dmp);
    oracle_remove(d, DP_DIR, &log);
    r?;
    let _ = d.query("BEGIN DBMS_UTILITY.COMPILE_SCHEMA(schema => USER, compile_all => FALSE); END;", 1);
    Ok(())
}

/// `. . exported "SHOP"."ORDERS"   6.5 KB   12 rows` → (ORDERS, 12).
fn datapump_rows(log: &str) -> Vec<(String, u64)> {
    log.lines()
        .filter_map(|l| {
            let rest = l.trim().strip_prefix(". . exported ")?;
            let name = rest.split_whitespace().next()?.rsplit('.').next()?.trim_matches('"').to_string();
            let n = rest.split_whitespace().rev().nth(1)?.parse().ok()?;
            Some((name, n))
        })
        .collect()
}

/// Drop every object of the current schema (Restore ▸ empty the schema first).
pub fn oracle_empty_schema(d: &mut dyn Driver) -> Result<(), String> {
    d.query(
        "BEGIN
           FOR j IN (SELECT job_name FROM user_scheduler_jobs) LOOP BEGIN DBMS_SCHEDULER.DROP_JOB(j.job_name, TRUE); EXCEPTION WHEN OTHERS THEN NULL; END; END LOOP;
           FOR pass IN 1 .. 3 LOOP
             FOR o IN (SELECT object_type, object_name FROM user_objects
                        WHERE object_type IN ('TABLE', 'VIEW', 'MATERIALIZED VIEW', 'SEQUENCE', 'SYNONYM', 'FUNCTION', 'PROCEDURE', 'PACKAGE', 'TYPE', 'TRIGGER', 'DATABASE LINK', 'PROGRAM', 'SCHEDULE', 'JAVA SOURCE')
                          AND object_name NOT LIKE 'BIN$%' AND generated = 'N'
                        ORDER BY DECODE(object_type, 'MATERIALIZED VIEW', 0, 'VIEW', 1, 'TRIGGER', 2, 'PACKAGE', 3, 'FUNCTION', 4, 'PROCEDURE', 5, 'TABLE', 6, 'SEQUENCE', 7, 'TYPE', 9, 8)) LOOP
               BEGIN
                 EXECUTE IMMEDIATE 'DROP ' || o.object_type || ' \"' || o.object_name || '\"' ||
                   CASE o.object_type WHEN 'TABLE' THEN ' CASCADE CONSTRAINTS PURGE' WHEN 'TYPE' THEN ' FORCE' ELSE '' END;
               EXCEPTION WHEN OTHERS THEN NULL; END;
             END LOOP;
           END LOOP;
           EXECUTE IMMEDIATE 'PURGE RECYCLEBIN';
         END;",
        1,
    )?;
    Ok(())
}

// -------------------------------------------------------------- PostgreSQL

/// A PostgreSQL client program (`pg_dump`, `pg_restore`) of major version
/// `min_major` or newer: `KERNWAY_PG_BIN`, PATH, Homebrew's libpq,
/// Postgres.app, the Linux / Windows install folders.
pub fn pg_tool(name: &str, min_major: u32) -> Result<(PathBuf, u32), String> {
    let exe = if cfg!(windows) { format!("{name}.exe") } else { name.to_string() };
    let mut dirs: Vec<PathBuf> = vec![];
    if let Some(b) = std::env::var_os("KERNWAY_PG_BIN") {
        dirs.push(PathBuf::from(b));
    }
    dirs.extend(std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect::<Vec<_>>()).unwrap_or_default());
    for base in ["/opt/homebrew/opt/libpq/bin", "/usr/local/opt/libpq/bin", "/Applications/Postgres.app/Contents/Versions/latest/bin"] {
        dirs.push(base.into());
    }
    for root in ["/opt/homebrew/opt", "/usr/local/opt", "/usr/lib/postgresql", "C:\\Program Files\\PostgreSQL"] {
        if let Ok(rd) = std::fs::read_dir(root) {
            for e in rd.flatten() {
                let n = e.file_name().to_string_lossy().into_owned();
                if n.starts_with("postgresql") || n.chars().all(|c| c.is_ascii_digit()) {
                    dirs.push(e.path().join("bin"));
                }
            }
        }
    }
    let mut best: Option<(PathBuf, u32)> = None;
    for d in dirs {
        let p = d.join(&exe);
        if !p.is_file() {
            continue;
        }
        let Ok(o) = studio_sys::process::command(&p).arg("--version").output() else { continue };
        // "pg_dump (PostgreSQL) 18.1"
        let v = String::from_utf8_lossy(&o.stdout).split_whitespace().last().and_then(|v| v.split('.').next()).and_then(|m| m.parse().ok()).unwrap_or(0);
        if best.as_ref().is_none_or(|(_, b)| v > *b) {
            best = Some((p, v));
        }
    }
    match best {
        Some((p, v)) if v >= min_major => Ok((p, v)),
        Some((p, v)) => Err(format!("{} is version {v}; the server is {min_major}: a {name} of version {min_major} or newer is needed ({})", p.display(), install_hint(min_major))),
        None => Err(format!("{name} was not found: it makes complete PostgreSQL backups ({})", install_hint(min_major))),
    }
}

fn install_hint(major: u32) -> String {
    if cfg!(target_os = "macos") {
        "`brew install libpq`, or Postgres.app".into()
    } else if cfg!(windows) {
        format!("the PostgreSQL {major} installer, \"Command Line Tools\" only")
    } else {
        format!("`apt install postgresql-client-{major}` / `dnf install postgresql{major}`")
    }
}

fn pg_command(tool: &Path, cfg: &ConnConfig) -> Command {
    let mut c = studio_sys::process::command(tool);
    c.arg("--no-password").arg("--host").arg(cfg.host.trim()).arg("--port").arg((if cfg.port == 0 { 5432 } else { cfg.port }).to_string()).arg("--username").arg(&cfg.user).arg("--dbname").arg(&cfg.database);
    c.env("PGPASSWORD", cfg.resolved_password()).env("PGAPPNAME", "kernway studio").env("LC_ALL", "C");
    // TLS when the server offers it (as kernway's own connection does).
    c.env("PGSSLMODE", "prefer");
    c
}

fn pg_server_major(d: &mut dyn Driver) -> Result<u32, String> {
    Ok(one(d, "SHOW server_version_num")?.parse::<u32>().unwrap_or(0) / 10000)
}

fn pg_backup(d: &mut dyn Driver, cfg: &ConnConfig, dir: &Path, m: &mut Manifest, progress: &dyn Fn(&str)) -> Result<(), String> {
    m.server_version = one(d, "SHOW server_version")?;
    m.database = one(d, "SELECT current_database()")?;
    let (tool, v) = pg_tool("pg_dump", pg_server_major(d)?)?;
    progress("pg_dump");
    let file = std::fs::File::create(dir.join("database.pgdump")).map_err(|e| e.to_string())?;
    let o = pg_command(&tool, cfg).arg("--format=custom").arg("--compress=6").stdout(file).stderr(Stdio::piped()).output().map_err(|e| format!("{}: {e}", tool.display()))?;
    if !o.status.success() {
        return Err(format!("pg_dump failed: {}", String::from_utf8_lossy(&o.stderr).trim()));
    }
    // The archive reads back (its table of contents).
    let (restore, _) = pg_tool("pg_restore", 0)?;
    let l = studio_sys::process::command(&restore).arg("--list").arg(dir.join("database.pgdump")).output().map_err(|e| e.to_string())?;
    if !l.status.success() {
        return Err(format!("the pg_dump archive does not read back: {}", String::from_utf8_lossy(&l.stderr).trim()));
    }
    let entries = String::from_utf8_lossy(&l.stdout).lines().filter(|x| !x.starts_with(';') && !x.trim().is_empty()).count();
    m.engine = format!("pg_dump {v} (custom format, whole database), {entries} entries");
    m.files.push("database.pgdump".into());
    Ok(())
}

fn pg_restore(d: &mut dyn Driver, cfg: &ConnConfig, dir: &Path, mode: RestoreMode, out: &mut Restored, progress: &dyn Fn(&str)) -> Result<(), String> {
    let (tool, _) = pg_tool("pg_restore", pg_server_major(d)?)?;
    if mode == RestoreMode::Empty {
        progress("emptying the database");
        for r in rows(d, "SELECT nspname FROM pg_namespace WHERE nspname NOT IN ('pg_catalog', 'information_schema', 'pg_toast') AND nspname NOT LIKE 'pg_temp%' AND nspname NOT LIKE 'pg_toast_temp%'")? {
            let n = r[0].clone().unwrap_or_default();
            d.query(&format!("DROP SCHEMA {} CASCADE", super::transfer::ident(&n, super::dialect(Kind::Postgres))), 1)?;
        }
        d.query("CREATE SCHEMA public", 1)?;
        for r in rows(d, "SELECT extname FROM pg_extension WHERE extname <> 'plpgsql'")? {
            let _ = d.query(&format!("DROP EXTENSION IF EXISTS \"{}\" CASCADE", r[0].clone().unwrap_or_default()), 1);
        }
        for r in rows(d, "SELECT oid FROM pg_largeobject_metadata")? {
            let _ = d.query(&format!("SELECT lo_unlink({})", r[0].clone().unwrap_or_default()), 1);
        }
    }
    progress("pg_restore");
    let mut c = pg_command(&tool, cfg);
    c.arg("--exit-on-error").arg("--single-transaction");
    if mode == RestoreMode::Replace {
        c.arg("--clean").arg("--if-exists");
    }
    let o = c.arg(dir.join("database.pgdump")).stdout(Stdio::piped()).stderr(Stdio::piped()).output().map_err(|e| format!("{}: {e}", tool.display()))?;
    if !o.status.success() {
        return Err(format!("pg_restore failed (nothing was changed): {}", String::from_utf8_lossy(&o.stderr).trim()));
    }
    let warn = String::from_utf8_lossy(&o.stderr);
    out.notes.extend(warn.lines().filter(|l| !l.trim().is_empty()).map(str::to_string));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_pump_logs_tell_rows() {
        let log = ". . exported \"KW\".\"CUSTOMER\"                         6.9 KB       2 rows\n. . exported \"KW\".\"ORDERS\"  6.5 KB       0 rows\nJob done";
        assert_eq!(datapump_rows(log), [("CUSTOMER".to_string(), 2), ("ORDERS".to_string(), 0)]);
    }

    #[test]
    fn hex_both_ways() {
        let b = vec![0u8, 1, 0x7f, 0xff, 0x10];
        assert_eq!(hex(&b), "00017FFF10");
        assert_eq!(unhex("0x00017fff10").unwrap(), b);
        assert!(unhex("abc").is_err());
    }

    #[test]
    fn a_manifest_reads_back() {
        let dir = std::env::temp_dir().join(format!("kw-man-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let m = Manifest { format: FORMAT.into(), version: VERSION, database_type: "postgres".into(), database: "shop".into(), files: vec!["database.pgdump".into()], ..Default::default() };
        std::fs::write(dir.join("manifest.json"), serde_json::to_string(&m).unwrap()).unwrap();
        assert_eq!(read_manifest(&dir).unwrap(), m);
        assert_eq!(read_manifest(&dir.join("manifest.json")).unwrap(), m);
        std::fs::write(dir.join("manifest.json"), "{\"format\": \"x\"}").unwrap();
        assert!(read_manifest(&dir).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
