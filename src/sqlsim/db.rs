//! [`SimDb`] over real databases: Oracle and MySQL through kernway's own
//! drivers. Only **reads** are ever sent: queries, the data dictionary
//! (columns, sources, sequences, triggers) — the engine never hands a write
//! to this layer.
//!
//! Sources fetched for step-in are written to a cache folder (the project's
//! `.kernway/db/<connection>/`) so the editor can show them and breakpoints
//! can be set in them; their line numbers are the database's (`ALL_SOURCE.LINE`).

use super::engine::{DbError, Rows, SimDb, Source};
use super::lex::{self, Dialect, Tok};
use super::value::V;
use crate::db::{self, ConnConfig, Kind};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

// ------------------------------------------------------------------ registry

/// Connections the simulator may open, by name — filled by the app from the
/// project's (unlocked) connections, so passwords never travel through
/// debug configurations or files.
fn registry() -> &'static Mutex<Vec<ConnConfig>> {
    static R: OnceLock<Mutex<Vec<ConnConfig>>> = OnceLock::new();
    R.get_or_init(Default::default)
}

pub fn register(conns: &[ConnConfig]) {
    *registry().lock().unwrap() = conns.to_vec();
}

pub fn connection(name: &str) -> Option<ConnConfig> {
    registry().lock().unwrap().iter().find(|c| c.name == name).cloned()
}

pub fn connection_names() -> Vec<String> {
    registry().lock().unwrap().iter().map(|c| c.name.clone()).collect()
}

/// Open the simulator's database for a registered connection.
pub fn open(name: &str, cache: Option<PathBuf>) -> Result<Box<dyn SimDb>, String> {
    let cfg = connection(name).ok_or_else(|| format!("no connection named \"{name}\" (open the project and unlock its connections)"))?;
    open_cfg(&cfg, cache)
}

pub fn open_cfg(cfg: &ConnConfig, cache: Option<PathBuf>) -> Result<Box<dyn SimDb>, String> {
    let cfg = &db::via_ssh::reachable(cfg)?;
    let cache = cache.map(|c| c.join(safe(&cfg.name)));
    match cfg.kind {
        Kind::Oracle => Ok(Box::new(OracleSim { conn: db::oracle::connect(cfg)?, cache })),
        Kind::MySql => Ok(Box::new(MySqlSim::connect(cfg, cache)?)),
        k => Err(format!("{}: simulation supports Oracle and MySQL", k.label())),
    }
}

fn safe(s: &str) -> String {
    s.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') { c } else { '_' }).collect()
}

fn write_cache(cache: &Option<PathBuf>, file: &str, text: &str) -> Option<PathBuf> {
    let dir = cache.as_ref()?;
    std::fs::create_dir_all(dir).ok()?;
    // Cached sources are copies of the database: never commit them.
    let ignore = dir.parent().map(|p| p.join(".gitignore"));
    if let Some(i) = ignore
        && !i.exists()
    {
        let _ = std::fs::write(i, "# Sources fetched from databases by kernway studio (copies; not project files).\n*\n");
    }
    let p = dir.join(safe(file));
    // Keep the file if it is already identical (an open editor tab stays clean).
    if std::fs::read_to_string(&p).ok().as_deref() != Some(text) {
        std::fs::write(&p, text).ok()?;
    }
    Some(p)
}

/// The `ORA-nnnnn` code in a driver error message.
fn ora_code(msg: &str) -> Option<String> {
    let i = msg.find("ORA-")?;
    let code: String = msg[i..].chars().take(9).collect();
    (code.len() == 9 && code[4..].chars().all(|c| c.is_ascii_digit())).then_some(code)
}

// ------------------------------------------------------------------ Oracle

pub struct OracleSim {
    conn: kernway_orm_oracle::Conn,
    cache: Option<PathBuf>,
}

fn ora_v(v: &kernway_orm_oracle::Value) -> V {
    use kernway_orm_oracle::Value as O;
    match v {
        O::Null => V::Null,
        O::Str(s) => V::Str(s.clone()),
        O::Number(n) => V::Num(n.clone()),
        O::Float(f) => V::Num(f.to_string()),
        O::Bool(b) => V::Bool(*b),
        O::Date(_) | O::Timestamp(_) | O::TimestampTz(..) | O::TimestampTzRegion(..) => V::Date(db::oracle::text(v).unwrap_or_default()),
        other => db::oracle::text(other).map(V::Str).unwrap_or(V::Null),
    }
}

fn ora_bind(v: &V) -> kernway_orm_oracle::Bind {
    use kernway_orm_oracle::{Bind, Value as O};
    Bind::In(match v {
        V::Null => O::Null,
        V::Num(n) => O::Number(n.clone()),
        V::Str(s) | V::Date(s) => O::Str(s.clone()),
        V::Bool(b) => O::Number(if *b { "1".into() } else { "0".into() }),
        other => O::Str(other.text()),
    })
}

impl OracleSim {
    fn rows(&mut self, sql: &str, binds: &[V], max: usize) -> Result<Rows, DbError> {
        let b: Vec<_> = binds.iter().map(ora_bind).collect();
        let (columns, rows, _, _) = db::oracle::run(&mut self.conn, sql, &b, max).map_err(|e| DbError { code: ora_code(&e), message: e })?;
        Ok(Rows { columns, rows: rows.iter().map(|r| r.iter().map(ora_v).collect()).collect() })
    }
}

/// `SCHEMA.NAME` → (Some(SCHEMA), NAME); upper-cased unless quoted.
fn owner_name(table: &str) -> (Option<String>, String) {
    let parts: Vec<String> = table.split('.').map(|p| if p.starts_with('"') { p.trim_matches('"').to_string() } else { p.to_ascii_uppercase() }).collect();
    match parts.len() {
        1 => (None, parts[0].clone()),
        _ => (Some(parts[parts.len() - 2].clone()), parts[parts.len() - 1].clone()),
    }
}

impl SimDb for OracleSim {
    fn dialect(&self) -> Dialect {
        Dialect::Oracle
    }

    fn query(&mut self, sql: &str, binds: &[V], max_rows: usize) -> Result<Rows, DbError> {
        self.rows(sql, binds, max_rows)
    }

    fn columns(&mut self, table: &str) -> Result<Vec<String>, DbError> {
        let (owner, name) = owner_name(table.split('@').next().unwrap_or(table));
        let owner = owner.map(V::Str).unwrap_or(V::Null);
        // The table as the current user sees it: own schema first, then any.
        let rs = self.rows(
            "SELECT column_name FROM all_tab_columns WHERE table_name = :1 AND owner = NVL(:2, (SELECT owner FROM (SELECT owner FROM all_tab_columns WHERE table_name = :3 ORDER BY CASE owner WHEN USER THEN 0 ELSE 1 END) WHERE ROWNUM = 1)) ORDER BY column_id",
            &[V::Str(name.clone()), owner, V::Str(name)],
            2000,
        )?;
        Ok(rs.rows.into_iter().filter_map(|r| r.into_iter().next()).map(|v| v.text()).collect())
    }

    fn source(&mut self, owner: Option<&str>, name: &str) -> Result<Option<Source>, DbError> {
        let name = name.trim_matches('"').to_ascii_uppercase();
        let owner = owner.map(|o| V::Str(o.trim_matches('"').to_ascii_uppercase())).unwrap_or(V::Null);
        for (ty, ext) in [("PACKAGE BODY", "pkb"), ("PROCEDURE", "prc"), ("FUNCTION", "fnc")] {
            let rs = self.rows(
                "SELECT owner, text FROM all_source WHERE name = :1 AND type = :2 AND owner = NVL(:3, (SELECT owner FROM (SELECT owner FROM all_source WHERE name = :4 AND type = :5 ORDER BY CASE owner WHEN USER THEN 0 ELSE 1 END) WHERE ROWNUM = 1)) ORDER BY line",
                &[V::Str(name.clone()), V::Str(ty.into()), owner.clone(), V::Str(name.clone()), V::Str(ty.into())],
                1_000_000,
            )?;
            if rs.rows.is_empty() {
                continue;
            }
            let own = rs.rows[0][0].text();
            let text: String = rs.rows.iter().map(|r| r[1].text()).collect();
            // Wrapped (obfuscated) code cannot be stepped through.
            if text.lines().next().is_some_and(|l| l.to_ascii_lowercase().contains(" wrapped")) {
                return Ok(None);
            }
            let path = write_cache(&self.cache, &format!("{own}.{name}.{ext}"), &text);
            return Ok(Some(Source { name: format!("{own}.{name}"), path, text }));
        }
        Ok(None)
    }

    fn spec(&mut self, name: &str) -> Result<Option<Source>, DbError> {
        let name = name.trim_matches('"').to_ascii_uppercase();
        let rs = self.rows(
            "SELECT owner, text FROM all_source WHERE name = :1 AND type = 'PACKAGE' AND owner = (SELECT owner FROM (SELECT owner FROM all_source WHERE name = :2 AND type = 'PACKAGE' ORDER BY CASE owner WHEN USER THEN 0 ELSE 1 END) WHERE ROWNUM = 1) ORDER BY line",
            &[V::Str(name.clone()), V::Str(name.clone())],
            1_000_000,
        )?;
        if rs.rows.is_empty() {
            return Ok(None);
        }
        let own = rs.rows[0][0].text();
        let text: String = rs.rows.iter().map(|r| r[1].text()).collect();
        let path = write_cache(&self.cache, &format!("{own}.{name}.pks"), &text);
        Ok(Some(Source { name: format!("{own}.{name} (spec)"), path, text }))
    }

    fn sequence_start(&mut self, name: &str) -> Result<Option<i64>, DbError> {
        let (owner, seq) = owner_name(name);
        let rs = self.rows(
            "SELECT last_number FROM all_sequences WHERE sequence_name = :1 AND sequence_owner = NVL(:2, USER)",
            &[V::Str(seq), owner.map(V::Str).unwrap_or(V::Null)],
            1,
        )?;
        Ok(rs.rows.first().and_then(|r| r.first()).and_then(V::as_i64))
    }

    fn triggers(&mut self, table: &str) -> Result<Vec<String>, DbError> {
        let (owner, name) = owner_name(table);
        let rs = self.rows(
            "SELECT trigger_name FROM all_triggers WHERE table_name = :1 AND table_owner = NVL(:2, USER) AND status = 'ENABLED' ORDER BY trigger_name",
            &[V::Str(name), owner.map(V::Str).unwrap_or(V::Null)],
            100,
        )?;
        Ok(rs.rows.into_iter().filter_map(|r| r.into_iter().next()).map(|v| v.text()).collect())
    }
}

// ------------------------------------------------------------------ MySQL

pub struct MySqlSim {
    conn: kernway_orm_mysql::Conn,
    cache: Option<PathBuf>,
}

impl MySqlSim {
    fn connect(cfg: &ConnConfig, cache: Option<PathBuf>) -> Result<Self, String> {
        Ok(Self { conn: db::mysql::connect(cfg)?, cache })
    }

    fn rows(&mut self, sql: &str, binds: &[V], max: usize) -> Result<Rows, DbError> {
        use kernway_orm_core::decode::Cell;
        use kernway_orm_mysql::{BindValue, Fetched};
        // :1 :2 … → ?
        let toks = lex::tokenize(sql, Dialect::MySql);
        let mut q = String::with_capacity(sql.len());
        let mut last = 0;
        for t in &toks {
            if t.kind == Tok::Bind && t.text(sql)[1..].chars().all(|c| c.is_ascii_digit()) {
                q.push_str(&sql[last..t.start]);
                q.push('?');
                last = t.end;
            }
        }
        q.push_str(&sql[last..]);
        let params: Vec<BindValue> = binds
            .iter()
            .map(|v| match v {
                V::Null => BindValue::Null,
                V::Num(n) => n.parse::<i64>().map(BindValue::Int).unwrap_or_else(|_| BindValue::Str(n.clone())),
                V::Bool(b) => BindValue::Int(*b as i64),
                other => BindValue::Str(other.text()),
            })
            .collect();
        let cell = |c: &Cell<'_>| -> Result<V, kernway_orm_core::error::OrmError> {
            Ok(match c {
                Cell::Null => V::Null,
                Cell::Int(i) => V::num(i),
                Cell::UInt(u) => V::num(u),
                Cell::F32(f) => V::num(f),
                Cell::F64(f) => V::num(f),
                Cell::Bool(b) => V::Bool(*b),
                Cell::Bytes(b) => V::Str(String::from_utf8_lossy(b).into_owned()),
                Cell::Owned(s) => {
                    // Binary dates come back formatted by the driver.
                    if s.len() >= 10 && s.as_bytes()[4] == b'-' && s.as_bytes()[7] == b'-' { V::Date(s.clone()) } else { V::Str(s.clone()) }
                }
            })
        };
        let r = db::block_on(self.conn.exec_prepared_with(&q, &params, |cells| cells.iter().map(cell).collect::<Result<Vec<V>, _>>()))
            .map_err(DbError::msg)?
            .map_err(|e| {
                let m = e.to_string();
                let code = m.split(|c: char| !c.is_ascii_digit()).find(|s| s.len() == 4).map(str::to_string);
                DbError { code, message: m }
            })?;
        Ok(match r {
            Fetched::Rows { columns, rows, .. } => Rows { columns, rows: rows.into_iter().take(max).collect() },
            Fetched::Ok { .. } => Rows::default(),
        })
    }
}

impl SimDb for MySqlSim {
    fn dialect(&self) -> Dialect {
        Dialect::MySql
    }

    fn query(&mut self, sql: &str, binds: &[V], max_rows: usize) -> Result<Rows, DbError> {
        self.rows(sql, binds, max_rows)
    }

    fn columns(&mut self, table: &str) -> Result<Vec<String>, DbError> {
        let t = table.trim_matches('`');
        let (schema, name) = match t.split_once('.') {
            Some((s, n)) => (V::Str(s.trim_matches('`').into()), n.trim_matches('`').to_string()),
            None => (V::Null, t.to_string()),
        };
        let rs = self.rows(
            "SELECT column_name FROM information_schema.columns WHERE table_schema = COALESCE(:1, DATABASE()) AND table_name = :2 ORDER BY ordinal_position",
            &[schema, V::Str(name)],
            2000,
        )?;
        Ok(rs.rows.into_iter().filter_map(|r| r.into_iter().next()).map(|v| v.text().to_ascii_uppercase()).collect())
    }

    fn source(&mut self, owner: Option<&str>, name: &str) -> Result<Option<Source>, DbError> {
        let n = name.trim_matches('`');
        let schema = owner.map(|o| o.trim_matches('`').to_string());
        let rs = self.rows(
            "SELECT routine_type, routine_schema FROM information_schema.routines WHERE routine_schema = COALESCE(:1, DATABASE()) AND routine_name = :2",
            &[schema.clone().map(V::Str).unwrap_or(V::Null), V::Str(n.into())],
            1,
        )?;
        let Some(row) = rs.rows.first() else { return Ok(None) };
        let (ty, sch) = (row[0].text(), row[1].text());
        let rs = self.rows(&format!("SHOW CREATE {ty} `{}`.`{}`", sch.replace('`', "``"), n.replace('`', "``")), &[], 1)?;
        let col = rs.columns.iter().position(|c| c.starts_with("Create ")).unwrap_or(2);
        let Some(text) = rs.rows.first().and_then(|r| r.get(col)).map(V::text) else { return Ok(None) };
        let text = format!("{text}\n");
        let path = write_cache(&self.cache, &format!("{sch}.{n}.sql"), &text);
        Ok(Some(Source { name: format!("{sch}.{n}"), path, text }))
    }

    fn triggers(&mut self, table: &str) -> Result<Vec<String>, DbError> {
        let t = table.trim_matches('`');
        let rs = self.rows("SELECT trigger_name FROM information_schema.triggers WHERE event_object_schema = DATABASE() AND event_object_table = :1", &[V::Str(t.into())], 100)?;
        Ok(rs.rows.into_iter().filter_map(|r| r.into_iter().next()).map(|v| v.text()).collect())
    }
}
