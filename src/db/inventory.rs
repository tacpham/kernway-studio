//! What a database holds, to prove a backup / restore lost nothing.
//!
//! An inventory lists every object of the catalog by kind (much more than
//! tables: constraints, indexes, sequences, routines, packages, triggers,
//! scheduler jobs, queues, events, extensions, policies, users, grants…) and,
//! for every table, its row count and a checksum of its content.
//!
//! The checksum is computed here, from the rows as the driver reads them: an
//! order-independent sum of a 64-bit hash of each row's values (with their
//! NULLs). The same data gives the same checksum whatever the physical order,
//! the database's own checksum functions are not needed (they differ by
//! version and skip some types), and LOBs are hashed whole.
//!
//! After a restore, the inventory of the target is compared with the one taken
//! at backup time: every missing or extra object, every table whose rows
//! differ, is reported.

use super::{Driver, Kind};
use super::transfer::ident;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct TableSum {
    pub rows: u64,
    /// Hex of the order-independent content hash.
    pub checksum: String,
}

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Inventory {
    /// Kind → names (`TABLE` → {"CUSTOMER", …}, `CONSTRAINT` → {"ORDERS.FK_X", …}).
    pub objects: BTreeMap<String, BTreeSet<String>>,
    /// Table (qualified where the database has several schemas) → content.
    pub tables: BTreeMap<String, TableSum>,
}

fn rows(d: &mut dyn Driver, sql: &str) -> Result<Vec<Vec<Option<String>>>, String> {
    Ok(d.query(sql, 10_000_000)?.rows)
}

fn cell(r: &[Option<String>], i: usize) -> String {
    r.get(i).cloned().flatten().unwrap_or_default()
}

/// (kind, name) pairs → the map.
fn add(inv: &mut Inventory, pairs: Vec<Vec<Option<String>>>) {
    for r in pairs {
        let (k, n) = (cell(&r, 0), cell(&r, 1));
        if !k.is_empty() && !n.is_empty() {
            inv.objects.entry(k.trim().to_uppercase()).or_default().insert(n);
        }
    }
}

/// FNV-1a over a row's cells (a NULL differs from an empty string).
fn row_hash(r: &[Option<String>]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    let mut eat = |b: u8| {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    };
    for c in r {
        match c {
            None => eat(0xff),
            Some(s) => {
                for b in s.as_bytes() {
                    eat(*b);
                }
                eat(0x1f);
            }
        }
        eat(0x1e);
    }
    h
}

/// A table's rows and content checksum, read through the driver.
pub fn table_sum(d: &mut dyn Driver, select: &str) -> Result<TableSum, String> {
    let (mut n, mut sum, mut x) = (0u64, 0u64, 0u64);
    d.query_each(select, 2000, &mut |batch| {
        for r in &batch {
            let h = row_hash(r);
            sum = sum.wrapping_add(h);
            x ^= h.rotate_left(17);
            n += 1;
        }
        Ok(())
    })?;
    Ok(TableSum { rows: n, checksum: format!("{sum:016x}{x:016x}") })
}

/// The inventory of the connection's database (`data`: with row checksums).
pub fn take(d: &mut dyn Driver, kind: Kind, data: bool, progress: &dyn Fn(&str)) -> Result<Inventory, String> {
    let mut inv = Inventory::default();
    // (display name, SELECT) of every table to checksum.
    let tables: Vec<(String, String)> = match kind {
        Kind::Oracle => {
            add(&mut inv, rows(d, "SELECT object_type, object_name FROM user_objects WHERE generated = 'N' AND object_name NOT LIKE 'BIN$%' AND object_type NOT IN ('LOB', 'LOB PARTITION', 'TABLE PARTITION', 'INDEX PARTITION')")?);
            // Named constraints by table; system-named ones counted by kind per table.
            add(&mut inv, rows(d, "SELECT 'CONSTRAINT', table_name || '.' || CASE WHEN generated = 'GENERATED NAME' THEN constraint_type || '#' || ROW_NUMBER() OVER (PARTITION BY table_name, constraint_type, generated ORDER BY search_condition_vc) ELSE constraint_name END FROM user_constraints WHERE table_name NOT LIKE 'BIN$%'")?);
            add(&mut inv, rows(d, "SELECT 'SCHEDULER JOB', job_name FROM user_scheduler_jobs")?);
            add(&mut inv, rows(d, "SELECT 'GRANT', grantee || ':' || privilege || ':' || table_name FROM user_tab_privs_made")?);
            add(&mut inv, rows(d, "SELECT 'COMMENT', table_name || NVL2(column_name, '.' || column_name, '') FROM (SELECT table_name, NULL column_name FROM user_tab_comments WHERE comments IS NOT NULL UNION ALL SELECT table_name, column_name FROM user_col_comments WHERE comments IS NOT NULL) WHERE table_name NOT LIKE 'BIN$%'")?);
            add(&mut inv, rows(d, "SELECT 'POLICY', object_name || '.' || policy_name FROM user_policies").unwrap_or_default());
            add(&mut inv, rows(d, "SELECT 'SEQUENCE POSITION', sequence_name || '>=' || last_number FROM user_sequences WHERE sequence_name NOT LIKE 'ISEQ$$%'").unwrap_or_default());
            let t = rows(d, "SELECT table_name FROM user_tables WHERE nested = 'NO' AND secondary = 'N' AND (iot_type IS NULL OR iot_type = 'IOT') AND dropped = 'NO' AND temporary = 'N' AND table_name NOT IN (SELECT mview_name FROM user_mviews) ORDER BY table_name")?;
            t.iter().map(|r| cell(r, 0)).map(|n| (n.clone(), format!("SELECT * FROM {}", ident(&n, super::dialect(kind))))).collect()
        }
        Kind::Postgres => {
            let ns = "n.nspname NOT IN ('pg_catalog', 'information_schema', 'pg_toast') AND n.nspname NOT LIKE 'pg_temp%' AND n.nspname NOT LIKE 'pg_toast_temp%'";
            add(&mut inv, rows(d, &format!("SELECT 'SCHEMA', n.nspname FROM pg_namespace n WHERE {ns}"))?);
            add(&mut inv, rows(d, "SELECT 'EXTENSION', extname || ' ' || extversion FROM pg_extension")?);
            add(
                &mut inv,
                rows(
                    d,
                    &format!(
                        "SELECT CASE c.relkind WHEN 'r' THEN 'TABLE' WHEN 'p' THEN 'PARTITIONED TABLE' WHEN 'v' THEN 'VIEW' WHEN 'm' THEN 'MATERIALIZED VIEW'
                                WHEN 'S' THEN 'SEQUENCE' WHEN 'i' THEN 'INDEX' WHEN 'I' THEN 'INDEX' WHEN 'f' THEN 'FOREIGN TABLE' WHEN 'c' THEN 'TYPE' END,
                                n.nspname || '.' || c.relname
                           FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
                          WHERE {ns} AND c.relkind IN ('r', 'p', 'v', 'm', 'S', 'i', 'I', 'f', 'c')
                            AND NOT EXISTS (SELECT 1 FROM pg_depend dp WHERE dp.objid = c.oid AND dp.deptype = 'e')"
                    ),
                )?,
            );
            add(&mut inv, rows(d, &format!("SELECT CASE p.prokind WHEN 'p' THEN 'PROCEDURE' WHEN 'a' THEN 'AGGREGATE' WHEN 'w' THEN 'WINDOW FUNCTION' ELSE 'FUNCTION' END, n.nspname || '.' || p.proname || '(' || pg_get_function_identity_arguments(p.oid) || ')' FROM pg_proc p JOIN pg_namespace n ON n.oid = p.pronamespace WHERE {ns} AND NOT EXISTS (SELECT 1 FROM pg_depend dp WHERE dp.objid = p.oid AND dp.deptype = 'e')"))?);
            add(&mut inv, rows(d, &format!("SELECT CASE t.typtype WHEN 'e' THEN 'ENUM' WHEN 'd' THEN 'DOMAIN' WHEN 'r' THEN 'RANGE TYPE' WHEN 'm' THEN 'MULTIRANGE TYPE' END, n.nspname || '.' || t.typname FROM pg_type t JOIN pg_namespace n ON n.oid = t.typnamespace WHERE {ns} AND t.typtype IN ('e', 'd', 'r', 'm') AND NOT EXISTS (SELECT 1 FROM pg_depend dp WHERE dp.objid = t.oid AND dp.deptype = 'e')"))?);
            add(&mut inv, rows(d, &format!("SELECT 'CONSTRAINT', n.nspname || '.' || coalesce(c.relname, t.typname) || '.' || k.conname || ':' || k.contype::text FROM pg_constraint k JOIN pg_namespace n ON n.oid = k.connamespace LEFT JOIN pg_class c ON c.oid = k.conrelid LEFT JOIN pg_type t ON t.oid = k.contypid WHERE {ns}"))?);
            add(&mut inv, rows(d, &format!("SELECT 'TRIGGER', n.nspname || '.' || c.relname || '.' || t.tgname FROM pg_trigger t JOIN pg_class c ON c.oid = t.tgrelid JOIN pg_namespace n ON n.oid = c.relnamespace WHERE NOT t.tgisinternal AND {ns}"))?);
            add(&mut inv, rows(d, &format!("SELECT 'POLICY', n.nspname || '.' || c.relname || '.' || p.polname FROM pg_policy p JOIN pg_class c ON c.oid = p.polrelid JOIN pg_namespace n ON n.oid = c.relnamespace WHERE {ns}"))?);
            add(&mut inv, rows(d, &format!("SELECT 'RULE', n.nspname || '.' || c.relname || '.' || r.rulename FROM pg_rewrite r JOIN pg_class c ON c.oid = r.ev_class JOIN pg_namespace n ON n.oid = c.relnamespace WHERE r.rulename <> '_RETURN' AND {ns}"))?);
            add(&mut inv, rows(d, "SELECT 'EVENT TRIGGER', evtname FROM pg_event_trigger")?);
            add(&mut inv, rows(d, "SELECT 'PUBLICATION', pubname FROM pg_publication")?);
            add(&mut inv, rows(d, &format!("SELECT 'COMMENT', d.classoid::regclass::text || ':' || coalesce(c.relname, p.proname, d.objoid::text) || ':' || d.objsubid FROM pg_description d LEFT JOIN pg_class c ON d.classoid = 'pg_class'::regclass AND c.oid = d.objoid LEFT JOIN pg_proc p ON d.classoid = 'pg_proc'::regclass AND p.oid = d.objoid LEFT JOIN pg_namespace n ON n.oid = coalesce(c.relnamespace, p.pronamespace) WHERE {ns}"))?);
            add(&mut inv, rows(d, &format!("SELECT 'GRANT', n.nspname || '.' || c.relname || ':' || array_to_string(c.relacl, ',') FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace WHERE {ns} AND c.relacl IS NOT NULL"))?);
            add(&mut inv, rows(d, "SELECT 'LARGE OBJECT', oid::text FROM pg_largeobject_metadata")?);
            add(&mut inv, rows(d, &format!("SELECT 'SEQUENCE POSITION', schemaname || '.' || sequencename || '=' || coalesce(last_value::text, 'unused') FROM pg_sequences s JOIN pg_namespace n ON n.nspname = s.schemaname WHERE {ns}"))?);
            let t = rows(d, &format!("SELECT n.nspname, c.relname FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace WHERE {ns} AND c.relkind IN ('r', 'm') ORDER BY 1, 2"))?;
            let dl = super::dialect(kind);
            t.iter().map(|r| (format!("{}.{}", cell(r, 0), cell(r, 1)), format!("SELECT * FROM ONLY {}.{}", ident(&cell(r, 0), dl), ident(&cell(r, 1), dl)))).collect()
        }
        Kind::MySql => {
            // MySQL 8 caches information_schema.tables' AUTO_INCREMENT (and
            // row counts) for up to a day: read them fresh, or a backup and
            // its restore disagree about counters nobody changed.
            let _ = d.query("SET SESSION information_schema_stats_expiry = 0", 1);
            add(&mut inv, rows(d, "SELECT CASE table_type WHEN 'VIEW' THEN 'VIEW' ELSE 'TABLE' END, table_name FROM information_schema.tables WHERE table_schema = DATABASE()")?);
            add(&mut inv, rows(d, "SELECT routine_type, routine_name FROM information_schema.routines WHERE routine_schema = DATABASE()")?);
            add(&mut inv, rows(d, "SELECT 'TRIGGER', trigger_name FROM information_schema.triggers WHERE trigger_schema = DATABASE()")?);
            add(&mut inv, rows(d, "SELECT 'EVENT', event_name FROM information_schema.events WHERE event_schema = DATABASE()")?);
            add(&mut inv, rows(d, "SELECT 'INDEX', DISTINCT_NAME FROM (SELECT DISTINCT CONCAT(table_name, '.', index_name) AS DISTINCT_NAME FROM information_schema.statistics WHERE table_schema = DATABASE()) x")?);
            add(&mut inv, rows(d, "SELECT 'CONSTRAINT', CONCAT(table_name, '.', constraint_name, ':', constraint_type) FROM information_schema.table_constraints WHERE table_schema = DATABASE()")?);
            add(&mut inv, rows(d, "SELECT 'AUTO_INCREMENT', CONCAT(table_name, '>=', auto_increment) FROM information_schema.tables WHERE table_schema = DATABASE() AND auto_increment IS NOT NULL").unwrap_or_default());
            add(&mut inv, rows(d, "SELECT 'GRANT', CONCAT(grantee, ':', privilege_type) FROM information_schema.schema_privileges WHERE table_schema = DATABASE()").unwrap_or_default());
            let t = rows(d, "SELECT table_name FROM information_schema.tables WHERE table_schema = DATABASE() AND table_type = 'BASE TABLE' ORDER BY 1")?;
            let dl = super::dialect(kind);
            t.iter().map(|r| (cell(r, 0), format!("SELECT * FROM {}", ident(&cell(r, 0), dl)))).collect()
        }
        Kind::SqlServer => {
            add(&mut inv, rows(d, "SELECT o.type_desc, SCHEMA_NAME(o.schema_id) + '.' + COALESCE(OBJECT_NAME(o.parent_object_id) + '.', '') + o.name FROM sys.objects o WHERE o.is_ms_shipped = 0 AND o.type NOT IN ('IT', 'S')")?);
            add(&mut inv, rows(d, "SELECT 'INDEX', SCHEMA_NAME(t.schema_id) + '.' + t.name + '.' + i.name FROM sys.indexes i JOIN sys.objects t ON t.object_id = i.object_id WHERE t.is_ms_shipped = 0 AND i.name IS NOT NULL AND t.type IN ('U', 'V')")?);
            add(&mut inv, rows(d, "SELECT 'SCHEMA', name FROM sys.schemas WHERE schema_id BETWEEN 5 AND 16383")?);
            add(&mut inv, rows(d, "SELECT 'USER', name FROM sys.database_principals WHERE type IN ('S', 'U', 'G', 'E', 'X') AND principal_id > 4")?);
            add(&mut inv, rows(d, "SELECT 'ROLE', name FROM sys.database_principals WHERE type = 'R' AND is_fixed_role = 0 AND principal_id > 0 AND name <> 'public'")?);
            add(&mut inv, rows(d, "SELECT 'GRANT', USER_NAME(grantee_principal_id) + ':' + permission_name + ':' + state_desc + ':' + COALESCE(OBJECT_NAME(major_id), class_desc) FROM sys.database_permissions WHERE grantee_principal_id > 4")?);
            add(&mut inv, rows(d, "SELECT 'FULLTEXT INDEX', OBJECT_NAME(object_id) FROM sys.fulltext_indexes").unwrap_or_default());
            add(&mut inv, rows(d, "SELECT 'SEQUENCE POSITION', name + '=' + COALESCE(CAST(current_value AS nvarchar(40)), '') FROM sys.sequences")?);
            add(&mut inv, rows(d, "SELECT 'IDENTITY', OBJECT_NAME(object_id) + '.' + name + '>=' + COALESCE(CAST(last_value AS nvarchar(40)), 'unused') FROM sys.identity_columns WHERE OBJECTPROPERTY(object_id, 'IsMSShipped') = 0")?);
            let t = rows(d, "SELECT SCHEMA_NAME(schema_id), name FROM sys.tables WHERE is_ms_shipped = 0 ORDER BY 1, 2")?;
            let dl = super::dialect(kind);
            t.iter().map(|r| (format!("{}.{}", cell(r, 0), cell(r, 1)), format!("SELECT * FROM {}.{}", ident(&cell(r, 0), dl), ident(&cell(r, 1), dl)))).collect()
        }
        Kind::Sqlite => {
            add(&mut inv, rows(d, "SELECT upper(type), name FROM sqlite_master WHERE name NOT LIKE 'sqlite_%'")?);
            let t = rows(d, "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY 1")?;
            let dl = super::dialect(kind);
            t.iter().map(|r| (cell(r, 0), format!("SELECT * FROM {}", ident(&cell(r, 0), dl)))).collect()
        }
        _ => return Err("an inventory needs a SQL database".into()),
    };
    if data {
        for (name, select) in tables {
            progress(&name);
            inv.tables.insert(name, table_sum(d, &select)?);
        }
    }
    Ok(inv)
}

/// What differs from `want` (the inventory at backup time) in `got`.
pub fn compare(want: &Inventory, got: &Inventory) -> Vec<String> {
    let mut out = vec![];
    let kinds: BTreeSet<&String> = want.objects.keys().chain(got.objects.keys()).collect();
    let empty = BTreeSet::new();
    for k in kinds {
        let (a, b) = (want.objects.get(k).unwrap_or(&empty), got.objects.get(k).unwrap_or(&empty));
        let missing: Vec<&String> = a.difference(b).collect();
        let extra: Vec<&String> = b.difference(a).collect();
        let show = |v: &[&String]| v.iter().take(12).map(|s| s.as_str()).collect::<Vec<_>>().join(", ") + if v.len() > 12 { ", …" } else { "" };
        if !missing.is_empty() {
            out.push(format!("{k}: {} missing — {}", missing.len(), show(&missing)));
        }
        if !extra.is_empty() {
            out.push(format!("{k}: {} not in the backup — {}", extra.len(), show(&extra)));
        }
    }
    for (t, s) in &want.tables {
        match got.tables.get(t) {
            None => out.push(format!("table {t}: no rows read (missing)")),
            Some(g) if g.rows != s.rows => out.push(format!("table {t}: {} rows instead of {}", g.rows, s.rows)),
            Some(g) if g.checksum != s.checksum => out.push(format!("table {t}: same row count ({}), different content", s.rows)),
            _ => {}
        }
    }
    out
}

/// A one-line summary: "312 objects (12 kinds), 18 tables, 1 204 334 rows".
pub fn summary(inv: &Inventory) -> String {
    let n: usize = inv.objects.values().map(BTreeSet::len).sum();
    let rows: u64 = inv.tables.values().map(|t| t.rows).sum();
    format!("{n} objects ({} kinds), {} tables, {rows} rows", inv.objects.len(), inv.tables.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn row_hash_tells_null_from_empty_and_order_does_not_matter() {
        let a = vec![Some("1".to_string()), None];
        let b = vec![Some("1".to_string()), Some(String::new())];
        assert_ne!(row_hash(&a), row_hash(&b));
        let c = vec![Some("1x".to_string()), Some(String::new())];
        let e = vec![Some("1".to_string()), Some("x".to_string())];
        assert_ne!(row_hash(&c), row_hash(&e), "cell boundaries count");
        let sum = |rows: &[Vec<Option<String>>]| rows.iter().map(|r| row_hash(r)).fold(0u64, |s, h| s.wrapping_add(h));
        assert_eq!(sum(&[a.clone(), b.clone()]), sum(&[b, a]));
    }

    #[test]
    fn differences_are_told() {
        let mut a = Inventory::default();
        a.objects.entry("TABLE".into()).or_default().extend(["A".to_string(), "B".to_string()]);
        a.objects.entry("EVENT".into()).or_default().insert("NIGHTLY".into());
        a.tables.insert("A".into(), TableSum { rows: 3, checksum: "x".into() });
        a.tables.insert("B".into(), TableSum { rows: 2, checksum: "y".into() });
        let mut b = a.clone();
        assert!(compare(&a, &b).is_empty());
        b.objects.remove("EVENT");
        b.objects.get_mut("TABLE").unwrap().insert("C".into());
        b.tables.insert("A".into(), TableSum { rows: 3, checksum: "z".into() });
        b.tables.insert("B".into(), TableSum { rows: 1, checksum: "y".into() });
        assert_eq!(compare(&a, &b), ["EVENT: 1 missing — NIGHTLY", "TABLE: 1 not in the backup — C", "table A: same row count (3), different content", "table B: 1 rows instead of 2"]);
    }
}
