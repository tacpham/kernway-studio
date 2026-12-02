//! MySQL / MariaDB through kernway framework's own wire-protocol driver
//! (`kernway-orm-mysql`, no external client library, no tokio).
//!
//! The driver is async on kernway's `rt-core` runtime; [`super::Session`]
//! keeps it on one thread and drives each call with [`super::block_on`].
//!
//! The config is built from `from_url` + the five basic fields rather than a
//! struct literal: newer framework versions add fields (TLS, socket, compress…)
//! and a literal would stop compiling. Older framework versions only speak
//! `mysql_native_password`; the error hint below covers that case.

use super::{ColumnInfo, ConnConfig, Driver, ResultSet, TableInfo, block_on};
use kernway_orm_mysql::{Conn, MysqlConfig, QueryResult};

pub struct MySql {
    conn: Conn,
}

/// Open a connection from a saved config.
pub fn connect(cfg: &ConnConfig) -> Result<Conn, String> {
    // Defaults for every option, then the fields the form provides (set
    // directly, so passwords with '@', ':' or '/' need no URL escaping).
    let mut mc = MysqlConfig::from_url("mysql://localhost").map_err(|e| e.to_string())?;
    mc.host = cfg.host.clone();
    mc.port = cfg.port;
    mc.user = cfg.user.clone();
    mc.password = cfg.resolved_password();
    mc.database = (!cfg.database.trim().is_empty()).then(|| cfg.database.trim().to_string());
    block_on(Conn::connect(&mc))?.map_err(|e| {
        let m = e.to_string();
        if m.contains("caching_sha2") {
            format!("{m}\nFix: update the kernway framework (newer drivers speak caching_sha2_password), or ALTER USER '{}'@'%' IDENTIFIED WITH mysql_native_password BY '…';", cfg.user)
        } else {
            m
        }
    })
}

impl MySql {
    pub fn connect(cfg: &ConnConfig) -> Result<Self, String> {
        Ok(Self { conn: connect(cfg)? })
    }

    fn run(&mut self, sql: &str) -> Result<QueryResult, String> {
        block_on(self.conn.query(sql))?.map_err(|e| e.to_string())
    }

    /// Every result of a statement that returns several — a `CALL` gives one
    /// result set per `SELECT` of the procedure, then its OK — as text.
    pub fn query_all(&mut self, sql: &str) -> Result<Vec<ResultSet>, String> {
        let results = block_on(self.conn.query_multi(sql))?.map_err(|e| e.to_string())?;
        Ok(results
            .into_iter()
            .map(|r| match r {
                QueryResult::Ok { affected_rows, .. } => ResultSet { affected: Some(affected_rows), ..Default::default() },
                QueryResult::Rows { columns, rows, .. } => ResultSet { columns, rows: rows.iter().map(|r| r.iter().map(|v| v.to_text()).collect()).collect(), ..Default::default() },
            })
            .collect())
    }
}

impl MySql {
    /// (name, kind, text) of every routine, view and trigger of the database.
    fn stored_code(&mut self) -> Result<Vec<(String, String, String)>, String> {
        let rs = self.query(
            "SELECT routine_name, LOWER(routine_type), routine_definition FROM information_schema.routines WHERE routine_schema = DATABASE() \
             UNION ALL SELECT table_name, 'view', view_definition FROM information_schema.views WHERE table_schema = DATABASE() \
             UNION ALL SELECT trigger_name, 'trigger', action_statement FROM information_schema.triggers WHERE trigger_schema = DATABASE()",
            100_000,
        )?;
        Ok(rs.rows.into_iter().map(|r| (r[0].clone().unwrap_or_default(), r[1].clone().unwrap_or_default(), r[2].clone().unwrap_or_default())).collect())
    }
}

fn group(rows: Vec<Vec<Option<String>>>) -> Vec<super::ForeignKey> {
    let mut out: Vec<super::ForeignKey> = vec![];
    for r in rows {
        let g = |i: usize| r.get(i).cloned().flatten().unwrap_or_default();
        let (name, table) = (g(0), g(1));
        match out.iter_mut().find(|f| f.name == name && f.table == table) {
            Some(f) => {
                f.columns.push(g(2));
                f.ref_columns.push(g(4));
            }
            None => out.push(super::ForeignKey { name, table, columns: vec![g(2)], ref_table: g(3), ref_columns: vec![g(4)] }),
        }
    }
    out
}

/// Upper-case identifiers of a text (with `schema.` prefixes split off).
fn words_of(text: &str) -> std::collections::HashSet<String> {
    text.split(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '$'))).filter(|w| !w.is_empty()).map(|w| w.to_ascii_uppercase()).collect()
}

impl Driver for MySql {
    fn query(&mut self, sql: &str, max_rows: usize) -> Result<ResultSet, String> {
        Ok(match self.run(sql)? {
            QueryResult::Ok { affected_rows, .. } => ResultSet { affected: Some(affected_rows), ..Default::default() },
            QueryResult::Rows { columns, column_info, mut rows } => {
                let truncated = rows.len() > max_rows;
                rows.truncate(max_rows);
                // Cells as text (binary as `0x…`, exact); types for exports.
                let rows = rows.iter().map(|r| r.iter().map(|v| v.to_text()).collect()).collect();
                let col_types = column_info.iter().map(|c| c.type_name.to_ascii_lowercase()).collect();
                ResultSet { columns, col_types, rows, truncated, ..Default::default() }
            }
        })
    }

    fn tables(&mut self) -> Result<Vec<TableInfo>, String> {
        let rs = self.query(
            "SELECT table_schema, table_name, table_type FROM information_schema.tables \
             WHERE table_schema = DATABASE() ORDER BY table_name",
            100_000,
        )?;
        Ok(rs
            .rows
            .into_iter()
            .map(|r| TableInfo {
                schema: r[0].clone().unwrap_or_default(),
                name: r[1].clone().unwrap_or_default(),
                kind: if r[2].as_deref().is_some_and(|t| t.contains("VIEW")) { "view" } else { "table" }.into(),
            })
            .collect())
    }

    fn objects(&mut self) -> Result<Vec<super::ObjectInfo>, String> {
        let rs = self.query(
            "SELECT table_name, IF(table_type = 'VIEW', 'view', 'table') FROM information_schema.tables WHERE table_schema = DATABASE() \
             UNION ALL SELECT routine_name, LOWER(routine_type) FROM information_schema.routines WHERE routine_schema = DATABASE() \
             UNION ALL SELECT trigger_name, 'trigger' FROM information_schema.triggers WHERE trigger_schema = DATABASE() ORDER BY 2, 1",
            500_000,
        )?;
        Ok(rs.rows.into_iter().map(|r| super::ObjectInfo { name: r[0].clone().unwrap_or_default(), kind: r[1].clone().unwrap_or_default(), valid: true }).collect())
    }

    fn ddl(&mut self, name: &str, kind: &str) -> Result<String, String> {
        let what = if kind.eq_ignore_ascii_case("view") { "VIEW" } else { "TABLE" };
        let rs = self.query(&format!("SHOW CREATE {what} `{}`", name.replace('`', "``")), 1)?;
        rs.rows.first().and_then(|r| r.get(1).cloned().flatten()).ok_or_else(|| format!("{name}: no DDL"))
    }

    fn set_auto_commit(&mut self, on: bool) -> Result<(), String> {
        self.query(if on { "SET autocommit = 1" } else { "SET autocommit = 0" }, 1).map(|_| ())
    }

    fn explain(&mut self, sql: &str) -> Result<super::Plan, String> {
        let sql = sql.trim().trim_end_matches(';');
        let tree = self.query(&format!("EXPLAIN FORMAT=TREE {sql}"), 1)?;
        let text = tree.rows.first().and_then(|r| r.first().cloned().flatten()).unwrap_or_default();
        let steps = self.query(&format!("EXPLAIN {sql}"), 1000)?;
        let mut hints = vec![];
        let col = |n: &str| steps.columns.iter().position(|c| c.eq_ignore_ascii_case(n));
        if let (Some(ty), Some(t)) = (col("type"), col("table")) {
            for r in &steps.rows {
                if r.get(ty).cloned().flatten().as_deref() == Some("ALL") {
                    hints.push(format!("Full scan of {}: an index on the filtered columns may help.", r.get(t).cloned().flatten().unwrap_or_default()));
                }
            }
        }
        if let Some(e) = col("Extra") {
            for r in &steps.rows {
                let x = r.get(e).cloned().flatten().unwrap_or_default();
                if x.contains("Using filesort") {
                    hints.push("Using filesort: an index matching ORDER BY avoids the sort.".into());
                }
                if x.contains("Using temporary") {
                    hints.push("Using temporary: GROUP BY / DISTINCT builds a temporary table.".into());
                }
            }
        }
        Ok(super::Plan { text, steps, hints })
    }

    fn stats(&mut self) -> Result<Vec<(String, f64)>, String> {
        let rs = self.query(
            "SHOW SESSION STATUS WHERE Variable_name IN ('Handler_read_first', 'Handler_read_key', 'Handler_read_next', 'Handler_read_rnd', 'Handler_read_rnd_next', \
             'Created_tmp_tables', 'Created_tmp_disk_tables', 'Sort_rows', 'Sort_merge_passes', 'Select_scan', 'Select_full_join', 'Innodb_rows_read', 'Innodb_buffer_pool_read_requests', 'Innodb_buffer_pool_reads')",
            100,
        )?;
        Ok(rs.rows.into_iter().filter_map(|r| Some((r[0].clone()?, r[1].as_deref()?.parse().ok()?))).collect())
    }

    fn table_details(&mut self, table: &str) -> Result<super::TableDetails, String> {
        let t = table.trim_matches('`').replace('\'', "''");
        let schema = self.query("SELECT DATABASE()", 1)?.rows[0][0].clone().unwrap_or_default();
        let columns = self.columns(&TableInfo { schema, name: t.clone(), kind: "table".into() })?;
        let pk = self
            .query(&format!("SELECT column_name FROM information_schema.key_column_usage WHERE table_schema = DATABASE() AND table_name = '{t}' AND constraint_name = 'PRIMARY' ORDER BY ordinal_position"), 100)?
            .rows
            .into_iter()
            .filter_map(|r| r[0].clone())
            .collect();
        let fk_sql = |filter: String| {
            format!(
                "SELECT constraint_name, table_name, column_name, referenced_table_name, referenced_column_name FROM information_schema.key_column_usage \
                  WHERE table_schema = DATABASE() AND referenced_table_name IS NOT NULL {filter} ORDER BY table_name, constraint_name, ordinal_position"
            )
        };
        let fks = group(self.query(&fk_sql(format!("AND table_name = '{t}'")), 10_000)?.rows);
        let referenced_by = group(self.query(&fk_sql(format!("AND referenced_table_name = '{t}'")), 10_000)?.rows);
        let mut indexes: Vec<super::IndexInfo> = vec![];
        for r in self.query(&format!("SELECT index_name, non_unique, column_name FROM information_schema.statistics WHERE table_schema = DATABASE() AND table_name = '{t}' ORDER BY index_name, seq_in_index"), 10_000)?.rows {
            let name = r[0].clone().unwrap_or_default();
            match indexes.iter_mut().find(|x| x.name == name) {
                Some(x) => x.columns.push(r[2].clone().unwrap_or_default()),
                None => indexes.push(super::IndexInfo { name, unique: r[1].as_deref() == Some("0"), columns: vec![r[2].clone().unwrap_or_default()] }),
            }
        }
        Ok(super::TableDetails { name: table.to_string(), columns, pk, fks, referenced_by, indexes })
    }

    fn schema_fks(&mut self) -> Result<Vec<super::ForeignKey>, String> {
        let rs = self.query(
            "SELECT constraint_name, table_name, column_name, referenced_table_name, referenced_column_name FROM information_schema.key_column_usage \
              WHERE table_schema = DATABASE() AND referenced_table_name IS NOT NULL ORDER BY table_name, constraint_name, ordinal_position",
            100_000,
        )?;
        Ok(group(rs.rows))
    }

    /// MySQL keeps no dependency catalog: the stored code (routines, views,
    /// triggers) is read and analysed with kernway's SQL parser.
    fn dependencies(&mut self, name: &str, _kind: &str) -> Result<super::Deps, String> {
        let code = self.stored_code()?;
        let objects: Vec<super::ObjectInfo> = self.objects()?;
        let kind_of = |n: &str| objects.iter().find(|o| o.name.eq_ignore_ascii_case(n)).map(|o| o.kind.clone()).unwrap_or_else(|| "table".into());
        let mut deps = super::Deps::default();
        let up = name.to_ascii_uppercase();
        for (obj, kind, text) in &code {
            let words = words_of(text);
            if obj.eq_ignore_ascii_case(name) {
                for o in &objects {
                    if !o.name.eq_ignore_ascii_case(name) && words.contains(&o.name.to_ascii_uppercase()) {
                        deps.uses.push(super::ObjRef { name: o.name.clone(), kind: o.kind.clone() });
                    }
                }
            } else if words.contains(&up) {
                deps.used_by.push(super::ObjRef { name: obj.clone(), kind: kind.clone() });
            }
        }
        let _ = kind_of;
        deps.uses.sort();
        deps.uses.dedup();
        deps.used_by.sort();
        deps.used_by.dedup();
        Ok(deps)
    }

    fn find_in_source(&mut self, word: &str) -> Result<Vec<super::SourceHit>, String> {
        let w = word.trim().to_ascii_uppercase();
        let mut out = vec![];
        for (obj, kind, text) in self.stored_code()? {
            for (i, l) in text.lines().enumerate() {
                if super::oracle::contains_word(&l.to_ascii_uppercase(), &w) {
                    out.push(super::SourceHit { name: obj.clone(), kind: kind.clone(), line: i as u32 + 1, text: l.trim_end().to_string() });
                }
            }
        }
        Ok(out)
    }

    fn routines(&mut self) -> Result<Vec<super::RoutineInfo>, String> {
        let rs = self.query(
            "SELECT routine_name, LOWER(routine_type) FROM information_schema.routines WHERE routine_schema = DATABASE() \
             UNION ALL SELECT trigger_name, 'trigger' FROM information_schema.triggers WHERE trigger_schema = DATABASE() ORDER BY 2, 1",
            100_000,
        )?;
        Ok(rs.rows.into_iter().map(|r| super::RoutineInfo { name: r[0].clone().unwrap_or_default(), kind: r[1].clone().unwrap_or_default(), valid: true }).collect())
    }

    fn routine_source(&mut self, name: &str, kind: &str) -> Result<String, String> {
        let ty = match kind {
            "function" => "FUNCTION",
            "trigger" => "TRIGGER",
            _ => "PROCEDURE",
        };
        let rs = self.query(&format!("SHOW CREATE {ty} `{}`", name.replace('`', "``")), 1)?;
        let col = rs.columns.iter().position(|c| c.starts_with("Create ") || c == "SQL Original Statement").unwrap_or(2);
        let text = rs.rows.first().and_then(|r| r.get(col).cloned().flatten()).ok_or_else(|| format!("no source for {name}"))?;
        Ok(format!("DELIMITER $$\n{text}$$\nDELIMITER ;\n"))
    }

    fn columns(&mut self, t: &TableInfo) -> Result<Vec<ColumnInfo>, String> {
        let esc = |s: &str| s.replace('\'', "''").replace('\\', "\\\\");
        // No schema: the current database.
        let schema = if t.schema.is_empty() { "DATABASE()".to_string() } else { format!("'{}'", esc(&t.schema)) };
        let rs = self.query(
            &format!(
                "SELECT column_name, column_type, is_nullable FROM information_schema.columns \
                 WHERE table_schema = {schema} AND table_name = '{}' ORDER BY ordinal_position",
                esc(&t.name)
            ),
            10_000,
        )?;
        Ok(rs
            .rows
            .into_iter()
            .map(|r| ColumnInfo { name: r[0].clone().unwrap_or_default(), type_name: r[1].clone().unwrap_or_default(), nullable: r[2].as_deref() == Some("YES") })
            .collect())
    }
}
