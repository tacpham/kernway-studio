//! Whole-database backup and restore — kernway's own portable script, made
//! from the database's catalog over the connection (no `pg_dump`, `expdp`,
//! `mysqldump` or server-side files needed).
//!
//! A backup is one SQL script holding every object of the connection's
//! schema, in an order that recreates it:
//!
//! 1. types (Oracle object types, PostgreSQL enums) and sequences;
//! 2. tables, without their foreign keys (PostgreSQL / SQL Server: without
//!    any constraint, added after the data);
//! 3. the rows of every table;
//! 4. primary / unique / check / foreign keys and indexes;
//! 5. functions, procedures, packages, views (in dependency order) and
//!    materialized views;
//! 6. triggers (after the data: they do not fire while it is loaded);
//! 7. sequence and identity positions; Oracle recompiles what is invalid.
//!
//! Its header lists the objects (`-- @object KIND NAME`) and how to drop them
//! (`-- @drop …`, children first): Restore drops those first (or empties the
//! whole schema), then runs the script. PostgreSQL, SQL Server and SQLite run
//! it in one transaction; Oracle and MySQL commit each DDL statement.
//!
//! Not included: users, roles and grants; tablespaces and storage clauses;
//! database links, scheduler jobs, MySQL events; partitions (PostgreSQL),
//! extensions. They belong to the server more than to the schema.

use super::{ColumnInfo, Driver, Kind, TableInfo};
use super::transfer::{self, Writer, ident, quote_str};
use super::export::Format;
use crate::sqlsim::lex::Dialect;
use std::collections::HashMap;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

/// One object of the schema.
#[derive(Clone, Debug, PartialEq)]
pub struct Obj {
    /// `TABLE`, `VIEW`, `SEQUENCE`, `FUNCTION`, `PROCEDURE`, `PACKAGE`, `TYPE`,
    /// `TRIGGER`, `INDEX`, `MATERIALIZED VIEW`, `SYNONYM`.
    pub kind: String,
    pub name: String,
}

/// What a backup wrote.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Backup {
    pub path: PathBuf,
    pub objects: Vec<Obj>,
    /// (table, rows)
    pub tables: Vec<(String, u64)>,
    /// Objects that could not be read (the others still are).
    pub skipped: Vec<(String, String)>,
}

/// What a restore did.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Restored {
    pub dropped: usize,
    pub statements: u64,
    /// Objects of the backup, by kind: (kind, count).
    pub objects: Vec<(String, usize)>,
}

/// Before running the script.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RestoreMode {
    /// Drop the objects the backup holds (children first).
    Replace,
    /// Drop every object of the schema first: it ends up exactly as backed up.
    Empty,
    /// Drop nothing (into an empty schema).
    Keep,
}

/// A table to back up: its DDL and how its rows are read and written.
struct Table {
    name: String,
    ddl: String,
    /// The columns whose values are written (generated columns are not).
    cols: Vec<ColumnInfo>,
    /// SQL Server: rows go in with IDENTITY_INSERT.
    identity: bool,
}

/// The schema, read from its catalog: statements by phase.
#[derive(Default)]
struct Plan {
    objects: Vec<Obj>,
    /// Drop statements, in order (children / dependents first).
    drops: Vec<String>,
    head: Vec<String>,
    types: Vec<String>,
    tables: Vec<Table>,
    after_data: Vec<String>,
    code: Vec<String>,
    triggers: Vec<String>,
    last: Vec<String>,
    tail: Vec<String>,
    skipped: Vec<(String, String)>,
}

fn rows(d: &mut dyn Driver, sql: &str) -> Result<Vec<Vec<Option<String>>>, String> {
    Ok(d.query(sql, 10_000_000)?.rows)
}

/// A boolean column as drivers give it (`t`, `true`, `1`).
fn truthy(s: &str) -> bool {
    matches!(s, "t" | "true" | "1" | "TRUE" | "YES" | "yes")
}

fn cell(r: &[Option<String>], i: usize) -> String {
    r.get(i).cloned().flatten().unwrap_or_default()
}

/// How a statement ends in the script of `kind` (`block`: a PL/SQL or
/// stored-code unit that holds `;`).
fn stmt(kind: Kind, s: &str, block: bool) -> String {
    // PL/SQL ends with its own `END name;` — kept; then `/`.
    if kind == Kind::Oracle && block {
        let body = s.trim().trim_end_matches('/').trim_end();
        let body = if body.ends_with(';') { body.to_string() } else { format!("{body};") };
        return format!("{body}\n/\n");
    }
    let s = s.trim().trim_end_matches(';').trim_end();
    match kind {
        Kind::SqlServer => format!("{s}\nGO\n"),
        Kind::MySql if block => format!("DELIMITER ;;\n{s} ;;\nDELIMITER ;\n"),
        _ => format!("{s};\n"),
    }
}

/// The objects of the connection's schema and how to recreate them.
fn plan(d: &mut dyn Driver, kind: Kind) -> Result<Plan, String> {
    match kind {
        Kind::Oracle => plan_oracle(d),
        Kind::Postgres => plan_postgres(d),
        Kind::MySql => plan_mysql(d),
        Kind::SqlServer => plan_mssql(d),
        Kind::Sqlite => plan_sqlite(d),
        _ => Err("backups need a SQL database (Oracle, PostgreSQL, MySQL, SQL Server, SQLite)".into()),
    }
}

/// The objects a restore would drop to empty the schema (children first).
pub fn schema_drops(d: &mut dyn Driver, kind: Kind) -> Result<Vec<String>, String> {
    Ok(plan(d, kind)?.drops)
}

/// Columns of a table, without the ones that cannot be written.
fn writable(d: &mut dyn Driver, table: &str, skip: &[String]) -> Result<Vec<ColumnInfo>, String> {
    let cols = d.columns(&TableInfo { schema: String::new(), name: table.to_string(), kind: "table".into() })?;
    Ok(cols.into_iter().filter(|c| !skip.iter().any(|s| s.eq_ignore_ascii_case(&c.name))).collect())
}

// ------------------------------------------------------------------ Oracle

fn plan_oracle(d: &mut dyn Driver) -> Result<Plan, String> {
    let mut p = Plan::default();
    let dl = Dialect::Oracle;
    // DDL without storage, tablespaces or the schema name; `;` and `/` ends;
    // foreign keys separately (after the data).
    d.query(
        "BEGIN
           DBMS_METADATA.SET_TRANSFORM_PARAM(DBMS_METADATA.SESSION_TRANSFORM, 'DEFAULT');
           DBMS_METADATA.SET_TRANSFORM_PARAM(DBMS_METADATA.SESSION_TRANSFORM, 'SEGMENT_ATTRIBUTES', FALSE);
           DBMS_METADATA.SET_TRANSFORM_PARAM(DBMS_METADATA.SESSION_TRANSFORM, 'STORAGE', FALSE);
           DBMS_METADATA.SET_TRANSFORM_PARAM(DBMS_METADATA.SESSION_TRANSFORM, 'TABLESPACE', FALSE);
           DBMS_METADATA.SET_TRANSFORM_PARAM(DBMS_METADATA.SESSION_TRANSFORM, 'REF_CONSTRAINTS', FALSE);
           DBMS_METADATA.SET_TRANSFORM_PARAM(DBMS_METADATA.SESSION_TRANSFORM, 'SQLTERMINATOR', FALSE);
           BEGIN DBMS_METADATA.SET_TRANSFORM_PARAM(DBMS_METADATA.SESSION_TRANSFORM, 'EMIT_SCHEMA', FALSE); EXCEPTION WHEN OTHERS THEN NULL; END;
         END;",
        1,
    )?;
    let r = (|| -> Result<(), String> {
        let ddl = |d: &mut dyn Driver, ty: &str, name: &str| -> Result<String, String> {
            let r = rows(d, &format!("SELECT DBMS_METADATA.GET_DDL({}, {}) FROM dual", quote_str(ty, dl), quote_str(name, dl)))?;
            Ok(r.first().map(|r| cell(r, 0)).unwrap_or_default().trim().to_string())
        };
        let dependent = |d: &mut dyn Driver, ty: &str, name: &str| -> Vec<String> {
            // ORA-31608: none of them.
            rows(d, &format!("SELECT DBMS_METADATA.GET_DEPENDENT_DDL({}, {}) FROM dual", quote_str(ty, dl), quote_str(name, dl)))
                .ok()
                .and_then(|r| r.first().map(|r| cell(r, 0)))
                .map(|t| split_oracle_ddl(&t))
                .unwrap_or_default()
        };
        let names = |d: &mut dyn Driver, sql: &str| -> Result<Vec<String>, String> { Ok(rows(d, sql)?.iter().map(|r| cell(r, 0)).collect()) };
        let types = names(d, "SELECT object_name FROM user_objects WHERE object_type = 'TYPE' AND generated = 'N' ORDER BY object_id")?;
        let seqs = names(d, "SELECT sequence_name FROM user_sequences WHERE sequence_name NOT LIKE 'ISEQ$$%' ORDER BY sequence_name")?;
        let tables = names(
            d,
            "SELECT t.table_name FROM user_tables t JOIN user_objects o ON o.object_name = t.table_name AND o.object_type = 'TABLE'
              WHERE t.nested = 'NO' AND t.secondary = 'N' AND (t.iot_type IS NULL OR t.iot_type = 'IOT') AND t.dropped = 'NO'
                AND t.table_name NOT IN (SELECT mview_name FROM user_mviews) AND t.table_name NOT LIKE 'BIN$%' ORDER BY o.object_id",
        )?;
        let identity: Vec<(String, String, String)> = rows(d, "SELECT table_name, column_name, generation_type FROM user_tab_identity_cols")?.iter().map(|r| (cell(r, 0), cell(r, 1), cell(r, 2))).collect();
        let virtual_cols: Vec<(String, String)> = rows(d, "SELECT table_name, column_name FROM user_tab_cols WHERE virtual_column = 'YES' AND hidden_column = 'NO'")?.iter().map(|r| (cell(r, 0), cell(r, 1))).collect();
        let indexes = names(
            d,
            "SELECT i.index_name FROM user_indexes i JOIN user_objects o ON o.object_name = i.index_name AND o.object_type = 'INDEX'
              WHERE i.index_type NOT IN ('LOB', 'IOT - TOP', 'DOMAIN') AND i.generated = 'N' AND i.table_name NOT LIKE 'BIN$%'
                AND i.table_name NOT IN (SELECT mview_name FROM user_mviews)
                AND NOT EXISTS (SELECT 1 FROM user_constraints c WHERE c.index_name = i.index_name) ORDER BY o.object_id",
        )?;
        let code: Vec<(String, String)> = rows(
            d,
            "SELECT object_type, object_name FROM user_objects WHERE object_type IN ('FUNCTION', 'PROCEDURE', 'PACKAGE', 'VIEW', 'MATERIALIZED VIEW', 'SYNONYM') AND generated = 'N' ORDER BY object_id",
        )?
        .iter()
        .map(|r| (cell(r, 0), cell(r, 1)))
        .collect();
        let triggers = names(d, "SELECT trigger_name FROM user_triggers WHERE base_object_type IN ('TABLE', 'VIEW') AND table_name NOT LIKE 'BIN$%' ORDER BY trigger_name")?;

        for t in &types {
            match ddl(d, "TYPE", t) {
                Ok(x) => {
                    p.types.extend(split_oracle_ddl(&x).into_iter().map(|s| stmt(Kind::Oracle, &s, true)));
                    p.objects.push(Obj { kind: "TYPE".into(), name: t.clone() });
                }
                Err(e) => p.skipped.push((t.clone(), e)),
            }
        }
        for s in &seqs {
            match ddl(d, "SEQUENCE", s) {
                Ok(x) => {
                    p.types.push(stmt(Kind::Oracle, &x, false));
                    p.objects.push(Obj { kind: "SEQUENCE".into(), name: s.clone() });
                }
                Err(e) => p.skipped.push((s.clone(), e)),
            }
        }
        for t in &tables {
            let x = match ddl(d, "TABLE", t) {
                Ok(x) => x,
                Err(e) => {
                    p.skipped.push((t.clone(), e));
                    continue;
                }
            };
            // GENERATED ALWAYS identities take the backed-up values while loading,
            // and are made ALWAYS again after (continuing after the highest value).
            let x = x.replace("GENERATED ALWAYS AS IDENTITY", "GENERATED BY DEFAULT AS IDENTITY");
            for (_, col, how_gen) in identity.iter().filter(|(tt, _, _)| tt == t) {
                let how = if how_gen == "ALWAYS" { "ALWAYS" } else { "BY DEFAULT" };
                p.last.push(stmt(Kind::Oracle, &format!("ALTER TABLE {} MODIFY ({} GENERATED {how} AS IDENTITY (START WITH LIMIT VALUE))", ident(t, dl), ident(col, dl)), false));
            }
            let skip: Vec<String> = virtual_cols.iter().filter(|(tt, _)| tt == t).map(|(_, c)| c.clone()).collect();
            let cols = writable(d, t, &skip)?;
            p.tables.push(Table { name: t.clone(), ddl: stmt(Kind::Oracle, &x, false), cols, identity: false });
            p.objects.push(Obj { kind: "TABLE".into(), name: t.clone() });
            for fk in dependent(d, "REF_CONSTRAINT", t) {
                p.after_data.push(stmt(Kind::Oracle, &fk, false));
            }
            for c in dependent(d, "COMMENT", t) {
                p.after_data.push(stmt(Kind::Oracle, &c, false));
            }
        }
        for i in &indexes {
            match ddl(d, "INDEX", i) {
                Ok(x) => {
                    p.after_data.push(stmt(Kind::Oracle, &x, false));
                    p.objects.push(Obj { kind: "INDEX".into(), name: i.clone() });
                }
                Err(e) => p.skipped.push((i.clone(), e)),
            }
        }
        for (ty, name) in &code {
            let meta = match ty.as_str() {
                "MATERIALIZED VIEW" => "MATERIALIZED_VIEW",
                x => x,
            };
            match ddl(d, meta, name) {
                Ok(x) => {
                    let block = matches!(ty.as_str(), "FUNCTION" | "PROCEDURE" | "PACKAGE");
                    for s in split_oracle_ddl(&x) {
                        p.code.push(stmt(Kind::Oracle, &s, block));
                    }
                    p.objects.push(Obj { kind: ty.clone(), name: name.clone() });
                }
                Err(e) => p.skipped.push((name.clone(), e)),
            }
        }
        for t in &triggers {
            match ddl(d, "TRIGGER", t) {
                Ok(x) => {
                    // The trigger, then `ALTER TRIGGER … ENABLE`.
                    let parts = split_oracle_ddl(&x);
                    for (n, s) in parts.iter().enumerate() {
                        p.triggers.push(stmt(Kind::Oracle, s, n == 0));
                    }
                    p.objects.push(Obj { kind: "TRIGGER".into(), name: t.clone() });
                }
                Err(e) => p.skipped.push((t.clone(), e)),
            }
        }
        p.tail.push(stmt(Kind::Oracle, "BEGIN DBMS_UTILITY.COMPILE_SCHEMA(schema => USER, compile_all => FALSE); END;", true));
        // Drops: code and views, tables (with their constraints), sequences, types.
        for (ty, name) in code.iter().rev() {
            p.drops.push(format!("DROP {ty} {}", ident(name, dl)));
        }
        for t in tables.iter().rev() {
            p.drops.push(format!("DROP TABLE {} CASCADE CONSTRAINTS PURGE", ident(t, dl)));
        }
        for s in &seqs {
            p.drops.push(format!("DROP SEQUENCE {}", ident(s, dl)));
        }
        for t in types.iter().rev() {
            p.drops.push(format!("DROP TYPE {} FORCE", ident(t, dl)));
        }
        Ok(())
    })();
    let _ = d.query("BEGIN DBMS_METADATA.SET_TRANSFORM_PARAM(DBMS_METADATA.SESSION_TRANSFORM, 'DEFAULT'); END;", 1);
    r?;
    Ok(p)
}

/// DBMS_METADATA's text: statements without terminators, one after the other
/// (a type's spec then its body, a trigger then `ALTER TRIGGER … ENABLE`,
/// several foreign keys / comments).
fn split_oracle_ddl(text: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    let mut cur = String::new();
    for line in text.lines() {
        let t = line.trim_start().to_ascii_uppercase();
        let starts = t.starts_with("CREATE ") || t.starts_with("ALTER ") || t.starts_with("COMMENT ON ") || t.starts_with("GRANT ");
        if starts && !cur.trim().is_empty() {
            out.push(std::mem::take(&mut cur));
        }
        cur.push_str(line);
        cur.push('\n');
    }
    if !cur.trim().is_empty() {
        out.push(cur);
    }
    out.into_iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect()
}

// -------------------------------------------------------------- PostgreSQL

fn plan_postgres(d: &mut dyn Driver) -> Result<Plan, String> {
    let mut p = Plan::default();
    let dl = Dialect::Postgres;
    let schema = rows(d, "SELECT current_schema()")?.first().map(|r| cell(r, 0)).ok_or("no current schema")?;
    let ns = format!("{}::regnamespace", quote_str(&ident(&schema, dl), dl));
    // `public.t` → `t` (restorable into another schema).
    let prefix = format!("{}.", ident(&schema, dl));
    let local = |s: &str| s.replace(&prefix, "");
    p.head.push(stmt(Kind::Postgres, "SET check_function_bodies = false", false));
    // Enum types.
    for r in rows(d, &format!("SELECT t.typname, string_agg(quote_literal(e.enumlabel), ', ' ORDER BY e.enumsortorder) FROM pg_type t JOIN pg_enum e ON e.enumtypid = t.oid WHERE t.typnamespace = {ns} GROUP BY t.typname, t.oid ORDER BY t.oid"))? {
        let name = cell(&r, 0);
        p.types.push(stmt(Kind::Postgres, &format!("CREATE TYPE {} AS ENUM ({})", ident(&name, dl), cell(&r, 1)), false));
        p.objects.push(Obj { kind: "TYPE".into(), name });
    }
    // Sequences (not those of identity columns).
    let seqs = rows(
        d,
        &format!(
            "SELECT s.sequencename, s.data_type, s.start_value, s.min_value, s.max_value, s.increment_by, s.cycle, s.last_value, s.cache_size
               FROM pg_sequences s WHERE s.schemaname = {}
                AND NOT EXISTS (SELECT 1 FROM pg_depend dp JOIN pg_class c ON c.oid = dp.objid WHERE c.relname = s.sequencename AND c.relnamespace = {ns} AND dp.deptype = 'i')
              ORDER BY s.sequencename",
            quote_str(&schema, dl)
        ),
    )?;
    for r in &seqs {
        let name = cell(r, 0);
        let cycle = if truthy(&cell(r, 6)) { " CYCLE" } else { "" };
        p.types.push(stmt(
            Kind::Postgres,
            &format!("CREATE SEQUENCE {} AS {} INCREMENT BY {} MINVALUE {} MAXVALUE {} START WITH {} CACHE {}{cycle}", ident(&name, dl), cell(r, 1), cell(r, 5), cell(r, 3), cell(r, 4), cell(r, 2), cell(r, 8)),
            false,
        ));
        if !cell(r, 7).is_empty() {
            p.last.push(stmt(Kind::Postgres, &format!("SELECT setval({}, {}, true)", quote_str(&ident(&name, dl), dl), cell(r, 7)), false));
        }
        p.objects.push(Obj { kind: "SEQUENCE".into(), name });
    }
    // Tables: columns (types, defaults, identity, generated), NOT NULL.
    let tables = rows(d, &format!("SELECT c.oid, c.relname FROM pg_class c WHERE c.relnamespace = {ns} AND c.relkind = 'r' AND NOT c.relispartition ORDER BY c.oid"))?;
    for t in &tables {
        let (oid, name) = (cell(t, 0), cell(t, 1));
        let cols = rows(
            d,
            &format!(
                "SELECT a.attname, format_type(a.atttypid, a.atttypmod), a.attnotnull, pg_get_expr(df.adbin, df.adrelid), a.attidentity, a.attgenerated
                   FROM pg_attribute a LEFT JOIN pg_attrdef df ON df.adrelid = a.attrelid AND df.adnum = a.attnum
                  WHERE a.attrelid = {oid} AND a.attnum > 0 AND NOT a.attisdropped ORDER BY a.attnum"
            ),
        )?;
        let mut parts = vec![];
        let mut skip = vec![];
        for c in &cols {
            let (col, ty, notnull, def, idn, generated) = (cell(c, 0), cell(c, 1), cell(c, 2), cell(c, 3), cell(c, 4), cell(c, 5));
            let mut s = format!("  {} {}", ident(&col, dl), local(&ty));
            if generated == "s" {
                s.push_str(&format!(" GENERATED ALWAYS AS ({def}) STORED"));
                skip.push(col.clone());
            } else if idn == "a" || idn == "d" {
                // Loaded with the backed-up values; ALWAYS again afterwards.
                s.push_str(" GENERATED BY DEFAULT AS IDENTITY");
                if idn == "a" {
                    p.last.push(stmt(Kind::Postgres, &format!("ALTER TABLE {} ALTER COLUMN {} SET GENERATED ALWAYS", ident(&name, dl), ident(&col, dl)), false));
                }
                p.last.push(stmt(
                    Kind::Postgres,
                    &format!(
                        "SELECT setval(pg_get_serial_sequence({}, {}), coalesce(max({c}), 1), max({c}) IS NOT NULL) FROM {}",
                        quote_str(&ident(&name, dl), dl),
                        quote_str(&col, dl),
                        ident(&name, dl),
                        c = ident(&col, dl)
                    ),
                    false,
                ));
            } else if !def.is_empty() {
                s.push_str(&format!(" DEFAULT {}", local(&def)));
            }
            if truthy(&notnull) {
                s.push_str(" NOT NULL");
            }
            parts.push(s);
        }
        let ddl = format!("CREATE TABLE {} (\n{}\n)", ident(&name, dl), parts.join(",\n"));
        let cols = writable(d, &name, &skip)?;
        p.tables.push(Table { name: name.clone(), ddl: stmt(Kind::Postgres, &ddl, false), cols, identity: false });
        p.objects.push(Obj { kind: "TABLE".into(), name });
    }
    // Sequences owned by columns (serial).
    for r in rows(
        d,
        &format!(
            "SELECT s.relname, t.relname, a.attname FROM pg_depend dp JOIN pg_class s ON s.oid = dp.objid AND s.relkind = 'S'
               JOIN pg_class t ON t.oid = dp.refobjid JOIN pg_attribute a ON a.attrelid = t.oid AND a.attnum = dp.refobjsubid
              WHERE dp.deptype = 'a' AND s.relnamespace = {ns}"
        ),
    )? {
        p.after_data.push(stmt(Kind::Postgres, &format!("ALTER SEQUENCE {} OWNED BY {}.{}", ident(&cell(&r, 0), dl), ident(&cell(&r, 1), dl), ident(&cell(&r, 2), dl)), false));
    }
    // Keys and checks, then foreign keys; then the other indexes.
    for r in rows(
        d,
        &format!(
            "SELECT t.relname, c.conname, pg_get_constraintdef(c.oid), c.contype FROM pg_constraint c JOIN pg_class t ON t.oid = c.conrelid
              WHERE c.connamespace = {ns} AND c.contype IN ('p', 'u', 'c', 'x', 'f') AND t.relkind = 'r'
              ORDER BY c.contype = 'f', t.oid, c.conname"
        ),
    )? {
        p.after_data.push(stmt(Kind::Postgres, &format!("ALTER TABLE {} ADD CONSTRAINT {} {}", ident(&cell(&r, 0), dl), ident(&cell(&r, 1), dl), local(&cell(&r, 2))), false));
    }
    for r in rows(
        d,
        &format!(
            "SELECT ic.relname, pg_get_indexdef(i.indexrelid) FROM pg_index i JOIN pg_class ic ON ic.oid = i.indexrelid JOIN pg_class t ON t.oid = i.indrelid
              WHERE t.relnamespace = {ns} AND t.relkind IN ('r', 'm')
                AND NOT EXISTS (SELECT 1 FROM pg_constraint c WHERE c.conindid = i.indexrelid AND c.contype IN ('p', 'u', 'x'))
              ORDER BY ic.oid"
        ),
    )? {
        p.objects.push(Obj { kind: "INDEX".into(), name: cell(&r, 0) });
        // Indexes of materialized views come after them.
        let target = &mut p.after_data;
        target.push(stmt(Kind::Postgres, &local(&cell(&r, 1)), false));
    }
    // Functions and procedures (not those of extensions).
    let funcs = rows(
        d,
        &format!(
            "SELECT p.proname, pg_get_function_identity_arguments(p.oid), p.prokind, pg_get_functiondef(p.oid) FROM pg_proc p
              WHERE p.pronamespace = {ns} AND p.prokind IN ('f', 'p')
                AND NOT EXISTS (SELECT 1 FROM pg_depend dp WHERE dp.objid = p.oid AND dp.deptype = 'e') ORDER BY p.oid"
        ),
    )?;
    for r in &funcs {
        let kind = if cell(r, 2) == "p" { "PROCEDURE" } else { "FUNCTION" };
        p.code.push(stmt(Kind::Postgres, &local(&cell(r, 3)), false));
        p.objects.push(Obj { kind: kind.into(), name: format!("{}({})", cell(r, 0), cell(r, 1)) });
    }
    // Views and materialized views, those used first.
    let views = rows(d, &format!("SELECT c.relname, c.relkind, pg_get_viewdef(c.oid, true) FROM pg_class c WHERE c.relnamespace = {ns} AND c.relkind IN ('v', 'm') ORDER BY c.oid"))?;
    let edges: Vec<(String, String)> = rows(
        d,
        &format!(
            "SELECT DISTINCT v.relname, u.relname FROM pg_depend dp JOIN pg_rewrite rw ON rw.oid = dp.objid JOIN pg_class v ON v.oid = rw.ev_class
               JOIN pg_class u ON u.oid = dp.refobjid WHERE v.relnamespace = {ns} AND u.oid <> v.oid AND u.relkind IN ('v', 'm')"
        ),
    )?
    .iter()
    .map(|r| (cell(r, 0), cell(r, 1)))
    .collect();
    let names: Vec<String> = views.iter().map(|r| cell(r, 0)).collect();
    let by: HashMap<String, (String, String)> = views.iter().map(|r| (cell(r, 0), (cell(r, 1), cell(r, 2)))).collect();
    for v in transfer::parents_first(&names, &edges) {
        let (k, def) = by.get(&v).cloned().unwrap_or_default();
        let def = local(def.trim().trim_end_matches(';'));
        if k == "m" {
            p.code.push(stmt(Kind::Postgres, &format!("CREATE MATERIALIZED VIEW {} AS\n{def}\nWITH DATA", ident(&v, dl)), false));
            p.objects.push(Obj { kind: "MATERIALIZED VIEW".into(), name: v });
        } else {
            p.code.push(stmt(Kind::Postgres, &format!("CREATE VIEW {} AS\n{def}", ident(&v, dl)), false));
            p.objects.push(Obj { kind: "VIEW".into(), name: v });
        }
    }
    for r in rows(d, &format!("SELECT t.tgname, pg_get_triggerdef(t.oid) FROM pg_trigger t JOIN pg_class c ON c.oid = t.tgrelid WHERE NOT t.tgisinternal AND c.relnamespace = {ns} ORDER BY t.oid"))? {
        p.triggers.push(stmt(Kind::Postgres, &local(&cell(&r, 1)), false));
        p.objects.push(Obj { kind: "TRIGGER".into(), name: cell(&r, 0) });
    }
    // Drops: views, functions, tables, sequences, types (CASCADE takes the rest).
    for r in views.iter().rev() {
        let what = if cell(r, 1) == "m" { "MATERIALIZED VIEW" } else { "VIEW" };
        p.drops.push(format!("DROP {what} IF EXISTS {} CASCADE", ident(&cell(r, 0), dl)));
    }
    for r in funcs.iter().rev() {
        let what = if cell(r, 2) == "p" { "PROCEDURE" } else { "FUNCTION" };
        p.drops.push(format!("DROP {what} IF EXISTS {}({}) CASCADE", ident(&cell(r, 0), dl), cell(r, 1)));
    }
    for t in tables.iter().rev() {
        p.drops.push(format!("DROP TABLE IF EXISTS {} CASCADE", ident(&cell(t, 1), dl)));
    }
    for r in &seqs {
        p.drops.push(format!("DROP SEQUENCE IF EXISTS {} CASCADE", ident(&cell(r, 0), dl)));
    }
    for o in p.objects.iter().filter(|o| o.kind == "TYPE") {
        p.drops.push(format!("DROP TYPE IF EXISTS {} CASCADE", ident(&o.name, dl)));
    }
    Ok(p)
}

// ------------------------------------------------------------------- MySQL

/// `CREATE ALGORITHM=UNDEFINED DEFINER=`root`@`%` SQL SECURITY DEFINER VIEW …`
/// → `CREATE ALGORITHM=UNDEFINED SQL SECURITY DEFINER VIEW …`; `db`.`t` → `t`.
fn mysql_portable(s: &str, db: &str) -> String {
    let mut out = s.to_string();
    if let Some(i) = out.find("DEFINER=") {
        let rest = &out[i..];
        // DEFINER=`user`@`host` (backquoted parts may hold anything but a backquote).
        let mut end = "DEFINER=".len();
        let mut ticks = 0;
        for (k, c) in rest["DEFINER=".len()..].char_indices() {
            if c == '`' {
                ticks += 1;
            }
            if ticks == 4 {
                end = "DEFINER=".len() + k + 1;
                break;
            }
        }
        out = format!("{}{}", &out[..i], rest[end..].trim_start());
    }
    out.replace(&format!("`{db}`."), "")
}

fn plan_mysql(d: &mut dyn Driver) -> Result<Plan, String> {
    let mut p = Plan::default();
    let dl = Dialect::MySql;
    let db = rows(d, "SELECT DATABASE()")?.first().map(|r| cell(r, 0)).ok_or("no database selected")?;
    p.head.push(stmt(Kind::MySql, "SET FOREIGN_KEY_CHECKS = 0", false));
    p.tail.push(stmt(Kind::MySql, "SET FOREIGN_KEY_CHECKS = 1", false));
    let names = |d: &mut dyn Driver, sql: &str| -> Result<Vec<String>, String> { Ok(rows(d, sql)?.iter().map(|r| cell(r, 0)).collect()) };
    let tables = names(d, "SELECT table_name FROM information_schema.tables WHERE table_schema = DATABASE() AND table_type = 'BASE TABLE' ORDER BY table_name")?;
    let generated: Vec<(String, String)> = rows(d, "SELECT table_name, column_name FROM information_schema.columns WHERE table_schema = DATABASE() AND generation_expression <> ''")?.iter().map(|r| (cell(r, 0), cell(r, 1))).collect();
    for t in &tables {
        let r = rows(d, &format!("SHOW CREATE TABLE {}", ident(t, dl)))?;
        let ddl = r.first().map(|r| cell(r, 1)).unwrap_or_default();
        let skip: Vec<String> = generated.iter().filter(|(tt, _)| tt == t).map(|(_, c)| c.clone()).collect();
        let cols = writable(d, t, &skip)?;
        p.tables.push(Table { name: t.clone(), ddl: stmt(Kind::MySql, &mysql_portable(&ddl, &db), false), cols, identity: false });
        p.objects.push(Obj { kind: "TABLE".into(), name: t.clone() });
    }
    let routines: Vec<(String, String)> = rows(d, "SELECT routine_type, routine_name FROM information_schema.routines WHERE routine_schema = DATABASE() ORDER BY created")?.iter().map(|r| (cell(r, 0), cell(r, 1))).collect();
    for (ty, name) in &routines {
        match rows(d, &format!("SHOW CREATE {ty} {}", ident(name, dl))) {
            Ok(r) => {
                p.code.push(stmt(Kind::MySql, &mysql_portable(&r.first().map(|r| cell(r, 2)).unwrap_or_default(), &db), true));
                p.objects.push(Obj { kind: ty.clone(), name: name.clone() });
            }
            Err(e) => p.skipped.push((name.clone(), e)),
        }
    }
    let views = names(d, "SELECT table_name FROM information_schema.views WHERE table_schema = DATABASE()")?;
    let edges: Vec<(String, String)> = rows(d, "SELECT view_name, table_name FROM information_schema.view_table_usage WHERE view_schema = DATABASE() AND table_schema = DATABASE()")
        .unwrap_or_default()
        .iter()
        .map(|r| (cell(r, 0), cell(r, 1)))
        .collect();
    for v in transfer::parents_first(&views, &edges) {
        match rows(d, &format!("SHOW CREATE VIEW {}", ident(&v, dl))) {
            Ok(r) => {
                p.code.push(stmt(Kind::MySql, &mysql_portable(&r.first().map(|r| cell(r, 1)).unwrap_or_default(), &db), false));
                p.objects.push(Obj { kind: "VIEW".into(), name: v });
            }
            Err(e) => p.skipped.push((v, e)),
        }
    }
    for t in names(d, "SELECT trigger_name FROM information_schema.triggers WHERE trigger_schema = DATABASE() ORDER BY created")? {
        match rows(d, &format!("SHOW CREATE TRIGGER {}", ident(&t, dl))) {
            Ok(r) => {
                p.triggers.push(stmt(Kind::MySql, &mysql_portable(&r.first().map(|r| cell(r, 2)).unwrap_or_default(), &db), true));
                p.objects.push(Obj { kind: "TRIGGER".into(), name: t });
            }
            Err(e) => p.skipped.push((t, e)),
        }
    }
    // Events (the scheduler's jobs of this database).
    let events = names(d, "SELECT event_name FROM information_schema.events WHERE event_schema = DATABASE() ORDER BY created").unwrap_or_default();
    for e in &events {
        match rows(d, &format!("SHOW CREATE EVENT {}", ident(e, dl))) {
            Ok(r) => {
                p.triggers.push(stmt(Kind::MySql, &mysql_portable(&r.first().map(|r| cell(r, 3)).unwrap_or_default(), &db), true));
                p.objects.push(Obj { kind: "EVENT".into(), name: e.clone() });
            }
            Err(e2) => p.skipped.push((e.clone(), e2)),
        }
    }
    p.drops.push("SET FOREIGN_KEY_CHECKS = 0".into());
    for e in events.iter().rev() {
        p.drops.push(format!("DROP EVENT IF EXISTS {}", ident(e, dl)));
    }
    for v in views.iter().rev() {
        p.drops.push(format!("DROP VIEW IF EXISTS {}", ident(v, dl)));
    }
    for (ty, name) in routines.iter().rev() {
        p.drops.push(format!("DROP {ty} IF EXISTS {}", ident(name, dl)));
    }
    for t in tables.iter().rev() {
        p.drops.push(format!("DROP TABLE IF EXISTS {}", ident(t, dl)));
    }
    p.drops.push("SET FOREIGN_KEY_CHECKS = 1".into());
    Ok(p)
}

// -------------------------------------------------------------- SQL Server

fn mssql_type(name: &str, max_len: i64, precision: i64, scale: i64) -> String {
    let n = name.to_ascii_lowercase();
    match n.as_str() {
        "varchar" | "char" | "varbinary" | "binary" => format!("{n}({})", if max_len < 0 { "max".into() } else { max_len.to_string() }),
        "nvarchar" | "nchar" => format!("{n}({})", if max_len < 0 { "max".into() } else { (max_len / 2).to_string() }),
        "decimal" | "numeric" => format!("{n}({precision},{scale})"),
        "datetime2" | "time" | "datetimeoffset" => format!("{n}({scale})"),
        _ => n,
    }
}

fn plan_mssql(d: &mut dyn Driver) -> Result<Plan, String> {
    let mut p = Plan::default();
    let dl = Dialect::SqlServer;
    let num = |s: String| s.parse::<i64>().unwrap_or(0);
    // Sequences: started where they are.
    let seqs = rows(
        d,
        "SELECT s.name, TYPE_NAME(s.user_type_id), CAST(s.start_value AS nvarchar(40)), CAST(s.increment AS nvarchar(40)), CAST(s.minimum_value AS nvarchar(40)),
                CAST(s.maximum_value AS nvarchar(40)), s.is_cycling, CAST(s.last_used_value AS nvarchar(40))
           FROM sys.sequences s WHERE s.schema_id = SCHEMA_ID() ORDER BY s.object_id",
    )?;
    for r in &seqs {
        let name = cell(r, 0);
        let start = match cell(r, 7).parse::<i128>() {
            Ok(last) => (last + cell(r, 3).parse::<i128>().unwrap_or(1)).to_string(),
            Err(_) => cell(r, 2),
        };
        let cycle = if truthy(&cell(r, 6)) { " CYCLE" } else { " NO CYCLE" };
        p.types.push(stmt(Kind::SqlServer, &format!("CREATE SEQUENCE {} AS {} START WITH {start} INCREMENT BY {} MINVALUE {} MAXVALUE {}{cycle}", ident(&name, dl), cell(r, 1), cell(r, 3), cell(r, 4), cell(r, 5)), false));
        p.objects.push(Obj { kind: "SEQUENCE".into(), name });
    }
    let tables = rows(d, "SELECT t.object_id, t.name FROM sys.tables t WHERE t.schema_id = SCHEMA_ID() AND t.is_ms_shipped = 0 ORDER BY t.object_id")?;
    for t in &tables {
        let (oid, name) = (cell(t, 0), cell(t, 1));
        let cols = rows(
            d,
            &format!(
                "SELECT c.name, ty.name, c.max_length, c.precision, c.scale, c.is_nullable, c.is_identity,
                        CAST(ic.seed_value AS nvarchar(40)), CAST(ic.increment_value AS nvarchar(40)), cc.definition, cc.is_persisted, dc.definition
                   FROM sys.columns c JOIN sys.types ty ON ty.user_type_id = c.user_type_id
                   LEFT JOIN sys.identity_columns ic ON ic.object_id = c.object_id AND ic.column_id = c.column_id
                   LEFT JOIN sys.computed_columns cc ON cc.object_id = c.object_id AND cc.column_id = c.column_id
                   LEFT JOIN sys.default_constraints dc ON dc.parent_object_id = c.object_id AND dc.parent_column_id = c.column_id
                  WHERE c.object_id = {oid} ORDER BY c.column_id"
            ),
        )?;
        let mut parts = vec![];
        let mut skip = vec![];
        let mut identity = false;
        for c in &cols {
            let col = cell(c, 0);
            let ty = cell(c, 1);
            if !cell(c, 9).is_empty() {
                parts.push(format!("  {} AS {}{}", ident(&col, dl), cell(c, 9), if truthy(&cell(c, 10)) { " PERSISTED" } else { "" }));
                skip.push(col);
                continue;
            }
            if ty.eq_ignore_ascii_case("timestamp") || ty.eq_ignore_ascii_case("rowversion") {
                skip.push(col.clone());
            }
            let mut s = format!("  {} {}", ident(&col, dl), mssql_type(&ty, num(cell(c, 2)), num(cell(c, 3)), num(cell(c, 4))));
            if truthy(&cell(c, 6)) {
                s.push_str(&format!(" IDENTITY({},{})", cell(c, 7), cell(c, 8)));
                identity = true;
            }
            if !cell(c, 11).is_empty() {
                s.push_str(&format!(" DEFAULT {}", cell(c, 11)));
            }
            s.push_str(if truthy(&cell(c, 5)) { " NULL" } else { " NOT NULL" });
            parts.push(s);
        }
        let ddl = format!("CREATE TABLE {} (\n{}\n)", ident(&name, dl), parts.join(",\n"));
        let cols = writable(d, &name, &skip)?;
        p.tables.push(Table { name: name.clone(), ddl: stmt(Kind::SqlServer, &ddl, false), cols, identity });
        p.objects.push(Obj { kind: "TABLE".into(), name });
    }
    let key_cols = |d: &mut dyn Driver, obj: &str, index: &str, included: bool| -> Result<String, String> {
        let r = rows(
            d,
            &format!(
                "SELECT COL_NAME(ic.object_id, ic.column_id), ic.is_descending_key FROM sys.index_columns ic
                  WHERE ic.object_id = {obj} AND ic.index_id = {index} AND ic.is_included_column = {} ORDER BY ic.key_ordinal, ic.index_column_id",
                if included { 1 } else { 0 }
            ),
        )?;
        Ok(r.iter().map(|c| format!("{}{}", ident(&cell(c, 0), dl), if truthy(&cell(c, 1)) { " DESC" } else { "" })).collect::<Vec<_>>().join(", "))
    };
    // Primary keys and unique constraints, checks, foreign keys, indexes.
    for r in rows(
        d,
        "SELECT kc.name, kc.type, t.name, i.type_desc, t.object_id, i.index_id FROM sys.key_constraints kc JOIN sys.tables t ON t.object_id = kc.parent_object_id
           JOIN sys.indexes i ON i.object_id = kc.parent_object_id AND i.index_id = kc.unique_index_id WHERE t.schema_id = SCHEMA_ID() ORDER BY kc.type DESC, t.object_id",
    )? {
        let what = if cell(&r, 1).trim() == "PK" { "PRIMARY KEY" } else { "UNIQUE" };
        let cols = key_cols(d, &cell(&r, 4), &cell(&r, 5), false)?;
        p.after_data.push(stmt(Kind::SqlServer, &format!("ALTER TABLE {} ADD CONSTRAINT {} {what} {} ({cols})", ident(&cell(&r, 2), dl), ident(&cell(&r, 0), dl), cell(&r, 3)), false));
    }
    for r in rows(d, "SELECT cc.name, t.name, cc.definition FROM sys.check_constraints cc JOIN sys.tables t ON t.object_id = cc.parent_object_id WHERE t.schema_id = SCHEMA_ID() ORDER BY cc.object_id")? {
        p.after_data.push(stmt(Kind::SqlServer, &format!("ALTER TABLE {} ADD CONSTRAINT {} CHECK {}", ident(&cell(&r, 1), dl), ident(&cell(&r, 0), dl), cell(&r, 2)), false));
    }
    let fks = rows(
        d,
        "SELECT fk.name, OBJECT_NAME(fk.parent_object_id), OBJECT_NAME(fk.referenced_object_id), fk.object_id, fk.delete_referential_action_desc, fk.update_referential_action_desc
           FROM sys.foreign_keys fk WHERE fk.schema_id = SCHEMA_ID() ORDER BY fk.object_id",
    )?;
    for r in &fks {
        let cols = rows(d, &format!("SELECT COL_NAME(parent_object_id, parent_column_id), COL_NAME(referenced_object_id, referenced_column_id) FROM sys.foreign_key_columns WHERE constraint_object_id = {} ORDER BY constraint_column_id", cell(r, 3)))?;
        let a = cols.iter().map(|c| ident(&cell(c, 0), dl)).collect::<Vec<_>>().join(", ");
        let b = cols.iter().map(|c| ident(&cell(c, 1), dl)).collect::<Vec<_>>().join(", ");
        let act = |s: String, on: &str| if s == "NO_ACTION" || s.is_empty() { String::new() } else { format!(" ON {on} {}", s.replace('_', " ")) };
        p.after_data.push(stmt(
            Kind::SqlServer,
            &format!("ALTER TABLE {} ADD CONSTRAINT {} FOREIGN KEY ({a}) REFERENCES {} ({b}){}{}", ident(&cell(r, 1), dl), ident(&cell(r, 0), dl), ident(&cell(r, 2), dl), act(cell(r, 4), "DELETE"), act(cell(r, 5), "UPDATE")),
            false,
        ));
    }
    for r in rows(
        d,
        "SELECT i.name, t.name, i.is_unique, i.type_desc, i.filter_definition, t.object_id, i.index_id FROM sys.indexes i JOIN sys.tables t ON t.object_id = i.object_id
          WHERE t.schema_id = SCHEMA_ID() AND i.is_primary_key = 0 AND i.is_unique_constraint = 0 AND i.type IN (1, 2) AND i.is_hypothetical = 0 ORDER BY t.object_id, i.index_id",
    )? {
        let cols = key_cols(d, &cell(&r, 5), &cell(&r, 6), false)?;
        let inc = key_cols(d, &cell(&r, 5), &cell(&r, 6), true)?;
        let unique = if truthy(&cell(&r, 2)) { "UNIQUE " } else { "" };
        let mut s = format!("CREATE {unique}{} INDEX {} ON {} ({cols})", cell(&r, 3), ident(&cell(&r, 0), dl), ident(&cell(&r, 1), dl));
        if !inc.is_empty() {
            s.push_str(&format!(" INCLUDE ({inc})"));
        }
        if !cell(&r, 4).is_empty() {
            s.push_str(&format!(" WHERE {}", cell(&r, 4)));
        }
        p.after_data.push(stmt(Kind::SqlServer, &s, false));
        p.objects.push(Obj { kind: "INDEX".into(), name: cell(&r, 0) });
    }
    // Views, functions, procedures (those used first), then triggers.
    let modules = rows(
        d,
        "SELECT o.name, RTRIM(o.type), m.definition FROM sys.sql_modules m JOIN sys.objects o ON o.object_id = m.object_id
          WHERE o.schema_id = SCHEMA_ID() AND o.is_ms_shipped = 0 AND o.type IN ('V', 'P', 'FN', 'IF', 'TF', 'TR') ORDER BY o.object_id",
    )?;
    let edges: Vec<(String, String)> = rows(
        d,
        "SELECT OBJECT_NAME(dp.referencing_id), OBJECT_NAME(dp.referenced_id) FROM sys.sql_expression_dependencies dp
           JOIN sys.objects o ON o.object_id = dp.referencing_id WHERE o.schema_id = SCHEMA_ID() AND dp.referenced_id IS NOT NULL",
    )?
    .iter()
    .map(|r| (cell(r, 0), cell(r, 1)))
    .collect();
    let kind_of = |t: &str| match t {
        "V" => "VIEW",
        "P" => "PROCEDURE",
        "TR" => "TRIGGER",
        _ => "FUNCTION",
    };
    let code_names: Vec<String> = modules.iter().filter(|m| cell(m, 1) != "TR").map(|m| cell(m, 0)).collect();
    let by: HashMap<String, (String, String)> = modules.iter().map(|m| (cell(m, 0), (cell(m, 1), cell(m, 2)))).collect();
    for n in transfer::parents_first(&code_names, &edges) {
        let (t, def) = by.get(&n).cloned().unwrap_or_default();
        p.code.push(stmt(Kind::SqlServer, &def, true));
        p.objects.push(Obj { kind: kind_of(&t).into(), name: n });
    }
    for m in modules.iter().filter(|m| cell(m, 1) == "TR") {
        p.triggers.push(stmt(Kind::SqlServer, &cell(m, 2), true));
        p.objects.push(Obj { kind: "TRIGGER".into(), name: cell(m, 0) });
    }
    // Drops: the foreign keys pointing at these tables, code, tables, sequences.
    let table_names: Vec<String> = tables.iter().map(|t| cell(t, 1)).collect();
    if !table_names.is_empty() {
        let list = table_names.iter().map(|t| format!("OBJECT_ID({})", quote_str(&ident(t, dl), dl))).collect::<Vec<_>>().join(", ");
        p.drops.push(format!(
            "DECLARE @s nvarchar(max) = N''; SELECT @s = @s + N'ALTER TABLE ' + QUOTENAME(OBJECT_SCHEMA_NAME(parent_object_id)) + N'.' + QUOTENAME(OBJECT_NAME(parent_object_id)) + N' DROP CONSTRAINT ' + QUOTENAME(name) + N'; ' FROM sys.foreign_keys WHERE referenced_object_id IN ({list}); EXEC sp_executesql @s"
        ));
    }
    for m in modules.iter().rev() {
        p.drops.push(format!("DROP {} IF EXISTS {}", kind_of(&cell(m, 1)), ident(&cell(m, 0), dl)));
    }
    for t in table_names.iter().rev() {
        p.drops.push(format!("DROP TABLE IF EXISTS {}", ident(t, dl)));
    }
    for r in &seqs {
        p.drops.push(format!("DROP SEQUENCE IF EXISTS {}", ident(&cell(r, 0), dl)));
    }
    Ok(p)
}

// ------------------------------------------------------------------ SQLite

fn plan_sqlite(d: &mut dyn Driver) -> Result<Plan, String> {
    let mut p = Plan::default();
    let dl = Dialect::Sqlite;
    p.head.push(stmt(Kind::Sqlite, "PRAGMA foreign_keys = OFF", false));
    let all = rows(d, "SELECT type, name, tbl_name, sql FROM sqlite_master WHERE name NOT LIKE 'sqlite_%' AND sql IS NOT NULL ORDER BY rowid")?;
    for r in all.iter().filter(|r| cell(r, 0) == "table") {
        let name = cell(r, 1);
        let hidden: Vec<String> = rows(d, &format!("SELECT name FROM pragma_table_xinfo({}) WHERE hidden IN (2, 3)", quote_str(&name, dl))).unwrap_or_default().iter().map(|c| cell(c, 0)).collect();
        let cols = writable(d, &name, &hidden)?;
        p.tables.push(Table { name: name.clone(), ddl: stmt(Kind::Sqlite, &cell(r, 3), false), cols, identity: false });
        p.objects.push(Obj { kind: "TABLE".into(), name });
    }
    for (ty, phase) in [("index", 0), ("view", 1), ("trigger", 2)] {
        for r in all.iter().filter(|r| cell(r, 0) == ty) {
            let s = stmt(Kind::Sqlite, &cell(r, 3), false);
            match phase {
                0 => p.after_data.push(s),
                1 => p.code.push(s),
                _ => p.triggers.push(s),
            }
            p.objects.push(Obj { kind: ty.to_ascii_uppercase(), name: cell(r, 1) });
        }
    }
    p.drops.push("PRAGMA foreign_keys = OFF".into());
    for r in all.iter().rev() {
        let ty = cell(r, 0).to_ascii_uppercase();
        if ty != "INDEX" {
            p.drops.push(format!("DROP {ty} IF EXISTS {}", ident(&cell(r, 1), dl)));
        }
    }
    Ok(p)
}

// ---------------------------------------------------------------- backup

/// Back up the connection's schema into `path`. `progress(table, rows)`.
pub fn backup(d: &mut dyn Driver, kind: Kind, path: &Path, data: bool, progress: &dyn Fn(&str, u64)) -> Result<Backup, String> {
    let dl = super::dialect(kind);
    let p = plan(d, kind)?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    let tmp = path.with_extension("part");
    let f = std::fs::File::create(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
    let mut w = BufWriter::new(f);
    let mut out = Backup { path: path.to_path_buf(), objects: p.objects.clone(), skipped: p.skipped.clone(), ..Default::default() };
    let r = (|| -> Result<(), String> {
        let put = |w: &mut BufWriter<std::fs::File>, s: &str| w.write_all(s.as_bytes()).map_err(|e| e.to_string());
        put(&mut w, &format!("-- kernway studio backup v2 ({})\n", kind.label()))?;
        put(&mut w, &format!("-- {} object(s); restore with Restore… (it drops the objects below first)\n", p.objects.len()))?;
        for o in &p.objects {
            put(&mut w, &format!("-- @object {} {}\n", o.kind, o.name))?;
        }
        for s in &p.drops {
            put(&mut w, &format!("-- @drop {}\n", s.replace('\n', " ")))?;
        }
        for (name, why) in &p.skipped {
            put(&mut w, &format!("-- skipped {name}: {}\n", why.replace('\n', " ")))?;
        }
        put(&mut w, "\n")?;
        let section = |w: &mut BufWriter<std::fs::File>, title: &str, v: &[String]| -> Result<(), String> {
            if v.is_empty() {
                return Ok(());
            }
            w.write_all(format!("-- ---- {title}\n").as_bytes()).map_err(|e| e.to_string())?;
            for s in v {
                w.write_all(format!("{s}\n").as_bytes()).map_err(|e| e.to_string())?;
            }
            Ok(())
        };
        section(&mut w, "settings", &p.head)?;
        section(&mut w, "types and sequences", &p.types)?;
        section(&mut w, "tables", &p.tables.iter().map(|t| t.ddl.clone()).collect::<Vec<_>>())?;
        if data {
            put(&mut w, "-- ---- data\n")?;
            for t in &p.tables {
                let names: Vec<String> = t.cols.iter().map(|c| c.name.clone()).collect();
                let types: Vec<String> = t.cols.iter().map(|c| c.type_name.clone()).collect();
                let select = format!("SELECT {} FROM {}", names.iter().map(|c| ident(c, dl)).collect::<Vec<_>>().join(", "), ident(&t.name, dl));
                put(&mut w, &format!("-- {}\n", t.name))?;
                if t.identity {
                    put(&mut w, &stmt(kind, &format!("SET IDENTITY_INSERT {} ON", ident(&t.name, dl)), false))?;
                }
                let mut n = 0u64;
                {
                    let mut tw = Writer::new(&mut w, Format::SqlInsert, &t.name, dl);
                    tw.begin(&names, &types)?;
                    d.query_each(&select, 1000, &mut |rows| {
                        tw.rows(&rows)?;
                        // SQL Server: a batch per thousand rows.
                        if kind == Kind::SqlServer {
                            tw.raw("GO\n")?;
                        }
                        n += rows.len() as u64;
                        progress(&t.name, n);
                        Ok(())
                    })?;
                    tw.end_quiet()?;
                }
                if t.identity {
                    put(&mut w, &stmt(kind, &format!("SET IDENTITY_INSERT {} OFF", ident(&t.name, dl)), false))?;
                }
                out.tables.push((t.name.clone(), n));
            }
        }
        section(&mut w, "keys, constraints and indexes", &p.after_data)?;
        section(&mut w, "functions, procedures, packages and views", &p.code)?;
        section(&mut w, "triggers", &p.triggers)?;
        section(&mut w, "sequence and identity positions", &p.last)?;
        section(&mut w, "end", &p.tail)?;
        w.flush().map_err(|e| e.to_string())
    })();
    drop(w);
    match r {
        Ok(()) => {
            std::fs::rename(&tmp, path).map_err(|e| format!("{}: {e}", path.display()))?;
            Ok(out)
        }
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            Err(e)
        }
    }
}

/// The objects and drop statements of a backup script (its header).
pub fn manifest(text: &str) -> (Vec<Obj>, Vec<String>) {
    let mut objs = vec![];
    let mut drops = vec![];
    for l in text.lines().take_while(|l| l.starts_with("--") || l.trim().is_empty()) {
        if let Some(r) = l.strip_prefix("-- @object ") {
            // KIND may be two words (MATERIALIZED VIEW).
            let (kind, name) = if let Some(n) = r.strip_prefix("MATERIALIZED VIEW ") { ("MATERIALIZED VIEW", n) } else { r.split_once(' ').unwrap_or((r, "")) };
            objs.push(Obj { kind: kind.to_string(), name: name.to_string() });
        } else if let Some(s) = l.strip_prefix("-- @drop ") {
            drops.push(s.to_string());
        }
    }
    (objs, drops)
}

/// Restore a backup script: drop first (`mode`), then run it. Transactional
/// databases roll everything back on an error.
pub fn restore(d: &mut dyn Driver, kind: Kind, path: &Path, mode: RestoreMode, progress: &dyn Fn(u64)) -> Result<Restored, String> {
    let dl = super::dialect(kind);
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let (objs, backup_drops) = manifest(&text);
    let drops = match mode {
        RestoreMode::Replace => backup_drops,
        RestoreMode::Empty => schema_drops(d, kind)?,
        RestoreMode::Keep => vec![],
    };
    let mut out = Restored::default();
    let mut counts: Vec<(String, usize)> = vec![];
    for o in &objs {
        match counts.iter_mut().find(|(k, _)| *k == o.kind) {
            Some(c) => c.1 += 1,
            None => counts.push((o.kind.clone(), 1)),
        }
    }
    out.objects = counts;
    for s in &drops {
        // What is not there is fine.
        if d.query(s, 1).is_ok() {
            out.dropped += 1;
        }
    }
    let tx = matches!(kind, Kind::Postgres | Kind::SqlServer | Kind::Sqlite) && d.set_auto_commit(false).is_ok();
    let r = (|| -> Result<(), String> {
        for s in super::split_script(&text, dl) {
            // Header comments alone are not statements.
            if s.text.lines().all(|l| l.trim().is_empty() || l.trim_start().starts_with("--")) {
                continue;
            }
            // No row limit: drivers that pass it to the server would cut
            // `CREATE MATERIALIZED VIEW … AS SELECT` / `CREATE TABLE … AS` short.
            d.query(&s.text, usize::MAX).map_err(|e| format!("line {}: {e}\n{}", s.line, s.text.chars().take(300).collect::<String>()))?;
            out.statements += 1;
            if out.statements % 200 == 0 {
                progress(out.statements);
            }
        }
        Ok(())
    })();
    if tx {
        match &r {
            Ok(()) => d.commit()?,
            Err(_) => {
                let _ = d.rollback();
            }
        }
        let _ = d.set_auto_commit(true);
    }
    r.map(|_| out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statements_end_the_way_each_database_reads_them() {
        assert_eq!(stmt(Kind::Oracle, "CREATE TABLE t (a NUMBER);", false), "CREATE TABLE t (a NUMBER);\n");
        assert_eq!(stmt(Kind::Oracle, "CREATE PACKAGE p AS\n  x NUMBER;\nEND p;\n/", true), "CREATE PACKAGE p AS\n  x NUMBER;\nEND p;\n/\n");
        assert_eq!(stmt(Kind::Oracle, "CREATE TRIGGER t BEFORE INSERT ON x BEGIN NULL; END", true), "CREATE TRIGGER t BEFORE INSERT ON x BEGIN NULL; END;\n/\n");
        assert_eq!(stmt(Kind::SqlServer, "CREATE VIEW v AS SELECT 1 a", true), "CREATE VIEW v AS SELECT 1 a\nGO\n");
        assert_eq!(stmt(Kind::MySql, "CREATE PROCEDURE p() BEGIN SELECT 1; END", true), "DELIMITER ;;\nCREATE PROCEDURE p() BEGIN SELECT 1; END ;;\nDELIMITER ;\n");
    }

    #[test]
    fn oracle_metadata_text_is_split_into_statements() {
        let t = "\n  CREATE OR REPLACE EDITIONABLE TRIGGER \"T\" BEFORE INSERT ON \"X\" FOR EACH ROW\nBEGIN\n  :new.a := 1;\nEND;\nALTER TRIGGER \"T\" ENABLE";
        let v = split_oracle_ddl(t);
        assert_eq!(v.len(), 2, "{v:?}");
        assert!(v[0].ends_with("END;") && v[1] == "ALTER TRIGGER \"T\" ENABLE");
    }

    #[test]
    fn mysql_definers_and_schema_names_are_dropped() {
        let v = "CREATE ALGORITHM=UNDEFINED DEFINER=`root`@`%` SQL SECURITY DEFINER VIEW `v` AS select `shop`.`t`.`a` AS `a` from `shop`.`t`";
        assert_eq!(mysql_portable(v, "shop"), "CREATE ALGORITHM=UNDEFINED SQL SECURITY DEFINER VIEW `v` AS select `t`.`a` AS `a` from `t`");
    }

    #[test]
    fn the_header_lists_objects_and_drops() {
        let t = "-- kernway studio backup v2 (Oracle)\n-- @object TABLE ORDERS\n-- @object MATERIALIZED VIEW MV_X\n-- @drop DROP TABLE \"ORDERS\" CASCADE CONSTRAINTS PURGE\n\nCREATE TABLE …";
        let (o, d) = manifest(t);
        assert_eq!(o, [Obj { kind: "TABLE".into(), name: "ORDERS".into() }, Obj { kind: "MATERIALIZED VIEW".into(), name: "MV_X".into() }]);
        assert_eq!(d, ["DROP TABLE \"ORDERS\" CASCADE CONSTRAINTS PURGE"]);
    }
}
