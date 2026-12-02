//! One adapter for every driver on the framework's shared SQL layer
//! (`kernway_orm_sql::SqlConn`): SQLite (`kernway-orm-sqlite`, its own binding
//! to a vendored SQLite) and PostgreSQL (`kernway-orm-postgres`, protocol v3).
//! The shared part — statements streamed row by row, transactions — is here;
//! each database adds only its catalog queries (tables, columns, keys, DDL,
//! plans) through [`Catalog`].

use super::{ColumnInfo, ConnConfig, Driver, ForeignKey, IndexInfo, Plan, ResultSet, TableDetails, TableInfo, block_on};
use kernway_orm_sql::{SqlConn, Value};

/// What differs per database: catalog SQL and how to read it.
pub trait Catalog {
    fn tables_sql(&self) -> &'static str;
    /// Columns of a table: rows (name, type, nullable "YES"/"NO" or 1/0, pk position or 0).
    fn columns_sql(&self, table: &str) -> String;
    /// Foreign keys of the schema: rows (name, table, column, ref table, ref column).
    fn fks_sql(&self) -> String;
    fn indexes_sql(&self, table: &str) -> Option<String> {
        let _ = table;
        None
    }
    /// A query returning the table's DDL in its first column, when the database keeps it.
    fn ddl_sql(&self, table: &str) -> Option<String> {
        let _ = table;
        None
    }
    /// The plan of a statement: `None` = not available as a prefix.
    fn explain_prefix(&self) -> Option<&'static str> {
        Some("EXPLAIN ")
    }
    /// A plan asked by switching the session to plan-only mode around the
    /// statement (SQL Server: `SET SHOWPLAN_ALL ON` … `OFF`): (on, off).
    fn explain_mode(&self) -> Option<(&'static str, &'static str)> {
        None
    }
    /// A query's columns without its rows.
    fn zero_rows(&self, sql: &str) -> String {
        format!("SELECT * FROM ({sql}) kw_cols LIMIT 0")
    }
    /// A query listing a statement's result columns (one row each, the name
    /// in a `name` column), when wrapping it in `zero_rows` is not allowed.
    fn describe_sql(&self, sql: &str) -> Option<String> {
        let _ = sql;
        None
    }
    fn auto_commit_default(&self) -> bool {
        true
    }
}

pub struct SqlLayer<C: SqlConn, K: Catalog> {
    pub conn: C,
    cat: K,
    autocommit: bool,
    in_tx: bool,
}

fn text(v: &Value) -> Option<String> {
    v.to_text()
}

/// A `'…'` literal for catalog queries.
pub fn lit(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

/// The early stop of a query that has its `max_rows`.
const ENOUGH: &str = "\u{0}enough rows";

impl<C: SqlConn, K: Catalog> SqlLayer<C, K> {
    pub fn new(conn: C, cat: K) -> Self {
        let autocommit = cat.auto_commit_default();
        Self { conn, cat, autocommit, in_tx: false }
    }

    fn rows(&mut self, sql: &str, max: usize) -> Result<Vec<Vec<Option<String>>>, String> {
        Ok(self.query(sql, max)?.rows)
    }

    /// Manual commit: the first change of a transaction starts it.
    fn ensure_tx(&mut self, sql: &str) -> Result<(), String> {
        if !self.autocommit && !self.in_tx && super::is_write(sql) && !super::is_ddl(sql) {
            block_on(self.conn.begin())?.map_err(|e| e.to_string())?;
            self.in_tx = true;
        }
        Ok(())
    }
}

impl<C: SqlConn, K: Catalog> Driver for SqlLayer<C, K> {
    fn query(&mut self, sql: &str, max_rows: usize) -> Result<ResultSet, String> {
        let sql = sql.trim().trim_end_matches(';').trim();
        self.ensure_tx(sql)?;
        let mut rows: Vec<Vec<Option<String>>> = vec![];
        let mut truncated = false;
        let r = block_on(self.conn.query_each(sql, &[], |row| {
            if rows.len() >= max_rows {
                truncated = true;
                return Err(kernway_orm_core::OrmError::Query(ENOUGH.into()));
            }
            rows.push(row.iter().map(text).collect());
            Ok(())
        }))?;
        let outcome = match r {
            Ok(o) => o,
            // Stopped on purpose: the columns are not known here — ask again for none.
            Err(e) if e.to_string().contains(ENOUGH) => kernway_orm_sql::Outcome { columns: self.columns_of(sql)?, affected_rows: 0, last_insert_id: None, column_info: vec![] },
            Err(e) => return Err(e.to_string()),
        };
        if outcome.columns.is_empty() {
            return Ok(ResultSet { affected: Some(outcome.affected_rows), ..Default::default() });
        }
        let col_types = outcome.column_info.iter().map(|c| c.type_name.to_ascii_lowercase()).collect();
        Ok(ResultSet { columns: outcome.columns, col_types, rows, truncated, ..Default::default() })
    }

    fn query_each(&mut self, sql: &str, batch: usize, f: &mut dyn FnMut(Vec<Vec<Option<String>>>) -> Result<(), String>) -> Result<(), String> {
        let sql = sql.trim().trim_end_matches(';').trim();
        let mut buf: Vec<Vec<Option<String>>> = vec![];
        let mut failed: Option<String> = None;
        let r = block_on(self.conn.query_each(sql, &[], |row| {
            buf.push(row.iter().map(text).collect());
            if buf.len() >= batch.max(1)
                && let Err(e) = f(std::mem::take(&mut buf))
            {
                failed = Some(e.clone());
                return Err(kernway_orm_core::OrmError::Query(e));
            }
            Ok(())
        }))?;
        if let Some(e) = failed {
            return Err(e);
        }
        r.map_err(|e| e.to_string())?;
        if !buf.is_empty() {
            f(buf)?;
        }
        Ok(())
    }

    fn tables(&mut self) -> Result<Vec<TableInfo>, String> {
        let sql = self.cat.tables_sql();
        Ok(self
            .rows(sql, 100_000)?
            .into_iter()
            .map(|r| TableInfo { schema: r[0].clone().unwrap_or_default(), name: r[1].clone().unwrap_or_default(), kind: if r[2].as_deref().is_some_and(|k| k.to_ascii_lowercase().contains("view")) { "view" } else { "table" }.into() })
            .collect())
    }

    fn columns(&mut self, t: &TableInfo) -> Result<Vec<ColumnInfo>, String> {
        let sql = self.cat.columns_sql(&t.name);
        Ok(self
            .rows(&sql, 10_000)?
            .into_iter()
            .map(|r| ColumnInfo {
                name: r[0].clone().unwrap_or_default(),
                type_name: r[1].clone().unwrap_or_default(),
                nullable: matches!(r[2].as_deref().map(|s| s.to_ascii_uppercase()).as_deref(), Some("YES" | "1" | "TRUE" | "T" | "Y")),
            })
            .collect())
    }

    fn set_auto_commit(&mut self, on: bool) -> Result<(), String> {
        if on && self.in_tx {
            self.commit()?;
        }
        self.autocommit = on;
        Ok(())
    }

    fn commit(&mut self) -> Result<(), String> {
        if self.in_tx {
            self.in_tx = false;
            block_on(self.conn.commit())?.map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    fn rollback(&mut self) -> Result<(), String> {
        if self.in_tx {
            self.in_tx = false;
            block_on(self.conn.rollback())?.map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    fn explain(&mut self, sql: &str) -> Result<Plan, String> {
        let sql = sql.trim().trim_end_matches(';');
        if let Some((on, off)) = self.cat.explain_mode() {
            // Plan-only mode: the statement is compiled, not run. Always
            // switched back, even when the statement is wrong.
            self.query(on, 1)?;
            let r = self.query(sql, 10_000);
            let back = self.query(off, 1);
            let rs = r?;
            back?;
            let at = rs.columns.iter().position(|c| c.eq_ignore_ascii_case("StmtText")).unwrap_or(0);
            let lines: Vec<String> = rs.rows.iter().filter_map(|r| r.get(at).cloned().flatten()).collect();
            let mut hints = vec![];
            if lines.iter().any(|l| l.contains("Table Scan") || l.contains("Clustered Index Scan")) {
                hints.push("a full scan of a table: an index on the filtered columns would avoid it".into());
            }
            return Ok(Plan { text: lines.join("\n"), steps: rs, hints });
        }
        let prefix = self.cat.explain_prefix().ok_or("EXPLAIN is not available for this database type yet")?;
        let rs = self.query(&format!("{prefix}{sql}"), 10_000)?;
        let text = rs.rows.iter().map(|r| r.iter().flatten().cloned().collect::<Vec<_>>().join("  ")).collect::<Vec<_>>().join("\n");
        Ok(Plan { text, ..Default::default() })
    }

    fn table_details(&mut self, table: &str) -> Result<TableDetails, String> {
        let raw = self.rows(&self.cat.columns_sql(table), 10_000)?;
        let columns = raw
            .iter()
            .map(|r| ColumnInfo { name: r[0].clone().unwrap_or_default(), type_name: r[1].clone().unwrap_or_default(), nullable: matches!(r[2].as_deref().map(|s| s.to_ascii_uppercase()).as_deref(), Some("YES" | "1" | "TRUE" | "T" | "Y")) })
            .collect();
        let mut pk: Vec<(i64, String)> = raw.iter().filter_map(|r| Some((r.get(3)?.as_deref()?.parse::<i64>().ok().filter(|p| *p > 0)?, r[0].clone()?))).collect();
        pk.sort();
        let all = self.schema_fks()?;
        let fks = all.iter().filter(|f| f.table.eq_ignore_ascii_case(table)).cloned().collect();
        let referenced_by = all.iter().filter(|f| f.ref_table.eq_ignore_ascii_case(table)).cloned().collect();
        let indexes = match self.cat.indexes_sql(table) {
            Some(sql) => group_indexes(self.rows(&sql, 10_000)?),
            None => vec![],
        };
        Ok(TableDetails { name: table.to_string(), columns, pk: pk.into_iter().map(|p| p.1).collect(), fks, referenced_by, indexes })
    }

    fn schema_fks(&mut self) -> Result<Vec<ForeignKey>, String> {
        let rows = self.rows(&self.cat.fks_sql(), 100_000)?;
        let mut out: Vec<ForeignKey> = vec![];
        for r in rows {
            let g = |i: usize| r.get(i).cloned().flatten().unwrap_or_default();
            let (name, table) = (g(0), g(1));
            match out.iter_mut().find(|f| f.name == name && f.table == table) {
                Some(f) => {
                    f.columns.push(g(2));
                    f.ref_columns.push(g(4));
                }
                None => out.push(ForeignKey { name, table, columns: vec![g(2)], ref_table: g(3), ref_columns: vec![g(4)] }),
            }
        }
        Ok(out)
    }

    fn ddl(&mut self, name: &str, _kind: &str) -> Result<String, String> {
        let sql = self.cat.ddl_sql(name).ok_or_else(|| format!("{name}: no stored DDL"))?;
        self.rows(&sql, 1)?.first().and_then(|r| r.first().cloned().flatten()).ok_or_else(|| format!("{name}: no DDL"))
    }
}

impl<C: SqlConn, K: Catalog> SqlLayer<C, K> {
    /// Column names of a query without reading rows (`LIMIT 0`).
    fn columns_of(&mut self, sql: &str) -> Result<Vec<String>, String> {
        if let Some(d) = self.cat.describe_sql(sql) {
            let rs = self.query(&d, 10_000)?;
            let at = rs.columns.iter().position(|c| c == "name").ok_or("no column names from the server")?;
            let hidden = rs.columns.iter().position(|c| c == "is_hidden");
            return Ok(rs.rows.iter().filter(|r| hidden.is_none_or(|h| r[h].as_deref() != Some("1") && r[h].as_deref() != Some("true"))).filter_map(|r| r[at].clone()).collect());
        }
        let o = block_on(self.conn.query_each(&self.cat.zero_rows(sql), &[], |_| Ok(())))?.map_err(|e| e.to_string())?;
        Ok(o.columns)
    }
}

/// Rows (index, column, unique 1/0) → indexes.
fn group_indexes(rows: Vec<Vec<Option<String>>>) -> Vec<IndexInfo> {
    let mut out: Vec<IndexInfo> = vec![];
    for r in rows {
        let g = |i: usize| r.get(i).cloned().flatten().unwrap_or_default();
        let unique = matches!(g(2).to_ascii_lowercase().as_str(), "1" | "true" | "t" | "unique");
        match out.iter_mut().find(|x| x.name == g(0)) {
            Some(x) => x.columns.push(g(1)),
            None => out.push(IndexInfo { name: g(0), columns: vec![g(1)], unique }),
        }
    }
    out
}

// ---------------------------------------------------------------- SQLite

pub struct SqliteCatalog;

impl Catalog for SqliteCatalog {
    fn tables_sql(&self) -> &'static str {
        "SELECT 'main', name, type FROM sqlite_schema WHERE type IN ('table', 'view') AND name NOT LIKE 'sqlite_%' ORDER BY name"
    }
    fn columns_sql(&self, table: &str) -> String {
        // table_info: cid, name, type, notnull, dflt_value, pk
        format!("SELECT name, type, CASE WHEN \"notnull\" = 1 OR pk > 0 THEN 'NO' ELSE 'YES' END, pk FROM pragma_table_info({})", lit(table))
    }
    fn fks_sql(&self) -> String {
        "SELECT 'fk_' || m.name || '_' || f.id, m.name, f.\"from\", f.\"table\", COALESCE(f.\"to\", '') \
         FROM sqlite_schema m JOIN pragma_foreign_key_list(m.name) f WHERE m.type = 'table' ORDER BY m.name, f.id, f.seq"
            .into()
    }
    fn indexes_sql(&self, table: &str) -> Option<String> {
        Some(format!("SELECT l.name, i.name, l.\"unique\" FROM pragma_index_list({t}) l JOIN pragma_index_info(l.name) i ORDER BY l.name, i.seqno", t = lit(table)))
    }
    fn ddl_sql(&self, table: &str) -> Option<String> {
        Some(format!("SELECT sql FROM sqlite_schema WHERE name = {}", lit(table)))
    }
    fn explain_prefix(&self) -> Option<&'static str> {
        Some("EXPLAIN QUERY PLAN ")
    }
}

pub type Sqlite = SqlLayer<kernway_orm_sqlite::SqliteConn, SqliteCatalog>;

/// Open a SQLite file (`database` = its path; created if missing unless read-only).
pub fn connect_sqlite(cfg: &ConnConfig) -> Result<Sqlite, String> {
    let path = cfg.database.trim();
    if path.is_empty() {
        return Err("choose the SQLite database file".into());
    }
    let path = shellexpand(path);
    let mut c = kernway_orm_sqlite::SqliteConfig::file(&path).pragma("foreign_keys", "on");
    if cfg.read_only {
        c = c.read_only();
    }
    let conn = block_on(kernway_orm_sqlite::SqliteConn::open(&c))?.map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(SqlLayer::new(conn, SqliteCatalog))
}

/// `~/x.db` → the home folder.
fn shellexpand(p: &str) -> std::path::PathBuf {
    match p.strip_prefix("~/") {
        Some(rest) => std::env::var_os("HOME").map(std::path::PathBuf::from).unwrap_or_default().join(rest),
        None => std::path::PathBuf::from(p),
    }
}

// ---------------------------------------------------------------- PostgreSQL

pub struct PgCatalog;

impl Catalog for PgCatalog {
    fn tables_sql(&self) -> &'static str {
        "SELECT table_schema, table_name, table_type FROM information_schema.tables \
         WHERE table_schema NOT IN ('pg_catalog', 'information_schema') AND table_schema = ANY (current_schemas(false)) ORDER BY table_name"
    }
    fn columns_sql(&self, table: &str) -> String {
        format!(
            "SELECT c.column_name, CASE WHEN c.character_maximum_length IS NOT NULL THEN c.data_type || '(' || c.character_maximum_length || ')' \
                    WHEN c.data_type = 'numeric' AND c.numeric_precision IS NOT NULL THEN 'numeric(' || c.numeric_precision || ',' || c.numeric_scale || ')' \
                    ELSE c.data_type END, c.is_nullable, COALESCE(k.ordinal_position, 0) \
             FROM information_schema.columns c \
             LEFT JOIN information_schema.table_constraints t ON t.table_schema = c.table_schema AND t.table_name = c.table_name AND t.constraint_type = 'PRIMARY KEY' \
             LEFT JOIN information_schema.key_column_usage k ON k.constraint_name = t.constraint_name AND k.table_schema = t.table_schema AND k.column_name = c.column_name \
             WHERE c.table_name = {} AND c.table_schema = ANY (current_schemas(false)) ORDER BY c.ordinal_position",
            lit(table)
        )
    }
    fn fks_sql(&self) -> String {
        "SELECT con.conname, cl.relname, a.attname, rcl.relname, ra.attname \
         FROM pg_constraint con \
         JOIN pg_class cl ON cl.oid = con.conrelid JOIN pg_class rcl ON rcl.oid = con.confrelid \
         JOIN pg_namespace n ON n.oid = cl.relnamespace \
         JOIN LATERAL unnest(con.conkey, con.confkey) WITH ORDINALITY AS u(k, rk, ord) ON true \
         JOIN pg_attribute a ON a.attrelid = con.conrelid AND a.attnum = u.k \
         JOIN pg_attribute ra ON ra.attrelid = con.confrelid AND ra.attnum = u.rk \
         WHERE con.contype = 'f' AND n.nspname = ANY (current_schemas(false)) ORDER BY cl.relname, con.conname, u.ord"
            .into()
    }
    fn indexes_sql(&self, table: &str) -> Option<String> {
        Some(format!(
            "SELECT i.relname, a.attname, CASE WHEN x.indisunique THEN 1 ELSE 0 END FROM pg_index x \
             JOIN pg_class t ON t.oid = x.indrelid JOIN pg_class i ON i.oid = x.indexrelid \
             JOIN LATERAL unnest(x.indkey) WITH ORDINALITY AS u(k, ord) ON true \
             JOIN pg_attribute a ON a.attrelid = t.oid AND a.attnum = u.k \
             WHERE t.relname = {} ORDER BY i.relname, u.ord",
            lit(table)
        ))
    }
}

pub type Postgres = SqlLayer<kernway_orm_postgres::Conn, PgCatalog>;

pub fn connect_postgres(cfg: &ConnConfig) -> Result<Postgres, String> {
    let db = if cfg.database.trim().is_empty() { cfg.user.trim() } else { cfg.database.trim() };
    // The URL only fills the defaults; user and password are set as given (no escaping).
    let mut pc = kernway_orm_postgres::PgConfig::from_url(&format!("postgres://user@{}:{}/{}", cfg.host.trim(), cfg.port, db)).map_err(|e| e.to_string())?;
    pc.user = cfg.user.clone();
    let pw = cfg.resolved_password();
    pc.password = (!pw.is_empty()).then_some(pw);
    pc.application_name = Some("kernway studio".into());
    let conn = block_on(kernway_orm_postgres::Conn::connect(&pc))?.map_err(|e| e.to_string())?;
    Ok(SqlLayer::new(conn, PgCatalog))
}

// ---------------------------------------------------------------- SQL Server

pub struct MssqlCatalog;

impl Catalog for MssqlCatalog {
    fn tables_sql(&self) -> &'static str {
        "SELECT TABLE_SCHEMA, TABLE_NAME, TABLE_TYPE FROM INFORMATION_SCHEMA.TABLES ORDER BY TABLE_NAME"
    }
    fn columns_sql(&self, table: &str) -> String {
        format!(
            "SELECT c.COLUMN_NAME, \
                    c.DATA_TYPE + CASE WHEN c.CHARACTER_MAXIMUM_LENGTH = -1 THEN '(max)' \
                                       WHEN c.CHARACTER_MAXIMUM_LENGTH IS NOT NULL THEN '(' + CAST(c.CHARACTER_MAXIMUM_LENGTH AS varchar(10)) + ')' \
                                       WHEN c.DATA_TYPE IN ('decimal', 'numeric') THEN '(' + CAST(c.NUMERIC_PRECISION AS varchar(5)) + ',' + CAST(c.NUMERIC_SCALE AS varchar(5)) + ')' \
                                       WHEN c.DATA_TYPE IN ('datetime2', 'time', 'datetimeoffset') THEN '(' + CAST(c.DATETIME_PRECISION AS varchar(5)) + ')' \
                                       ELSE '' END, \
                    c.IS_NULLABLE, COALESCE(k.ORDINAL_POSITION, 0) \
             FROM INFORMATION_SCHEMA.COLUMNS c \
             LEFT JOIN INFORMATION_SCHEMA.TABLE_CONSTRAINTS t ON t.TABLE_SCHEMA = c.TABLE_SCHEMA AND t.TABLE_NAME = c.TABLE_NAME AND t.CONSTRAINT_TYPE = 'PRIMARY KEY' \
             LEFT JOIN INFORMATION_SCHEMA.KEY_COLUMN_USAGE k ON k.CONSTRAINT_NAME = t.CONSTRAINT_NAME AND k.TABLE_SCHEMA = t.TABLE_SCHEMA AND k.COLUMN_NAME = c.COLUMN_NAME \
             WHERE c.TABLE_NAME = {} ORDER BY c.ORDINAL_POSITION",
            lit(table)
        )
    }
    fn fks_sql(&self) -> String {
        "SELECT fk.name, tp.name, cp.name, tr.name, cr.name FROM sys.foreign_keys fk \
         JOIN sys.foreign_key_columns fkc ON fkc.constraint_object_id = fk.object_id \
         JOIN sys.tables tp ON tp.object_id = fkc.parent_object_id JOIN sys.columns cp ON cp.object_id = fkc.parent_object_id AND cp.column_id = fkc.parent_column_id \
         JOIN sys.tables tr ON tr.object_id = fkc.referenced_object_id JOIN sys.columns cr ON cr.object_id = fkc.referenced_object_id AND cr.column_id = fkc.referenced_column_id \
         ORDER BY tp.name, fk.name, fkc.constraint_column_id"
            .into()
    }
    fn indexes_sql(&self, table: &str) -> Option<String> {
        Some(format!(
            "SELECT i.name, c.name, CAST(i.is_unique AS int) FROM sys.indexes i \
             JOIN sys.index_columns ic ON ic.object_id = i.object_id AND ic.index_id = i.index_id \
             JOIN sys.columns c ON c.object_id = ic.object_id AND c.column_id = ic.column_id \
             WHERE i.object_id = OBJECT_ID({}) AND i.name IS NOT NULL ORDER BY i.name, ic.key_ordinal",
            lit(table)
        ))
    }
    fn explain_prefix(&self) -> Option<&'static str> {
        None
    }
    fn explain_mode(&self) -> Option<(&'static str, &'static str)> {
        Some(("SET SHOWPLAN_ALL ON", "SET SHOWPLAN_ALL OFF"))
    }
    fn zero_rows(&self, sql: &str) -> String {
        format!("SELECT TOP 0 * FROM ({sql}) kw_cols")
    }
    /// A derived table may not hold ORDER BY (error 1033), CTEs, …: the server
    /// describes the statement instead.
    fn describe_sql(&self, sql: &str) -> Option<String> {
        Some(format!("EXEC sp_describe_first_result_set @tsql = N'{}'", sql.replace('\'', "''")))
    }
}

pub type Mssql = SqlLayer<kernway_orm_mssql::Conn, MssqlCatalog>;

pub fn connect_mssql(cfg: &ConnConfig) -> Result<Mssql, String> {
    let c = kernway_orm_mssql::MssqlConfig {
        host: cfg.host.trim().to_string(),
        port: if cfg.port == 0 { 1433 } else { cfg.port },
        user: cfg.user.clone(),
        password: cfg.resolved_password(),
        database: (!cfg.database.trim().is_empty()).then(|| cfg.database.trim().to_string()),
        trust_server_certificate: cfg.trust_cert,
        application_name: "kernway studio".into(),
        ..Default::default()
    };
    let conn = block_on(kernway_orm_mssql::Conn::connect(&c))?.map_err(|e| e.to_string())?;
    Ok(SqlLayer::new(conn, MssqlCatalog))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// SQLite needs no server: the whole adapter, on a temporary file.
    #[test]
    fn sqlite_tables_columns_keys_transactions() {
        let p = std::env::temp_dir().join(format!("kw-sqlite-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&p);
        let cfg = ConnConfig { name: "t".into(), kind: super::super::Kind::Sqlite, database: p.display().to_string(), auto_commit: true, ..Default::default() };
        let mut d = connect_sqlite(&cfg).unwrap();
        d.query("CREATE TABLE customers (id INTEGER PRIMARY KEY, name TEXT NOT NULL)", 1).unwrap();
        d.query("CREATE TABLE orders (id INTEGER PRIMARY KEY, customer_id INTEGER REFERENCES customers(id), total NUMERIC(12,2))", 1).unwrap();
        d.query("CREATE INDEX ix_orders_customer ON orders (customer_id)", 1).unwrap();
        let r = d.query("INSERT INTO customers VALUES (1, 'Ánh'), (2, 'Bình')", 1).unwrap();
        assert_eq!(r.affected, Some(2));
        let rs = d.query("SELECT id, name FROM customers ORDER BY id", 1).unwrap();
        assert_eq!(rs.columns, ["id", "name"]);
        assert!(rs.truncated && rs.rows == vec![vec![Some("1".into()), Some("Ánh".into())]], "max_rows: {rs:?}");
        let t = d.tables().unwrap();
        assert_eq!(t.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["customers", "orders"]);
        let det = d.table_details("orders").unwrap();
        assert_eq!(det.pk, ["id"]);
        assert_eq!(det.fks.len(), 1);
        assert_eq!((det.fks[0].ref_table.as_str(), det.fks[0].columns[0].as_str()), ("customers", "customer_id"));
        assert_eq!(det.indexes.len(), 1);
        assert!(det.columns.iter().any(|c| c.name == "total" && c.type_name == "NUMERIC(12,2)" && c.nullable));
        assert!(d.ddl("orders", "table").unwrap().starts_with("CREATE TABLE orders"));
        assert!(d.explain("SELECT * FROM orders WHERE customer_id = 1").unwrap().text.to_ascii_uppercase().contains("SEARCH"));
        // Manual commit: rolled back.
        d.set_auto_commit(false).unwrap();
        d.query("DELETE FROM customers WHERE id = 2", 1).unwrap();
        d.rollback().unwrap();
        assert_eq!(d.query("SELECT COUNT(*) FROM customers", 10).unwrap().rows[0][0].as_deref(), Some("2"));
        drop(d);
        let _ = std::fs::remove_file(p);
    }
}
