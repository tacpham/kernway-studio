//! Oracle through kernway framework's self-written thin driver
//! (`kernway-orm-oracle`: TNS / TTC over TCP or TCPS — no Oracle Client).
//!
//! Shared by the SQL console / editor ([`Driver`]) and the PL/SQL simulator
//! (`sqlsim::db`): [`connect`] opens a [`Conn`], [`text`] / [`to_v`] convert
//! values.

use super::{ColumnInfo, ConnConfig, Driver, ResultSet, TableInfo, block_on};
use kernway_orm_oracle::{Bind, Conn, OracleConfig, Value};

/// Open a connection from a saved config (service name in `database`).
pub fn connect(cfg: &ConnConfig) -> Result<Conn, String> {
    // Defaults for every option, then the form's fields (set directly: no URL
    // escaping of passwords).
    let mut oc = OracleConfig::from_url("oracle://user@localhost:1521/service").map_err(|e| e.to_string())?;
    oc.host = cfg.host.trim().to_string();
    oc.port = cfg.port;
    oc.service_name = cfg.database.trim().to_string();
    oc.user = cfg.user.trim().to_string();
    oc.password = cfg.resolved_password();
    block_on(Conn::connect(&oc))?.map_err(|e| e.to_string())
}

/// A value as the console shows it (`None` = NULL).
pub fn text(v: &Value) -> Option<String> {
    match v {
        Value::Null => None,
        Value::Date(d) => Some(format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}", d.year, d.month, d.day, d.hour, d.minute, d.second)),
        Value::Timestamp(d) => Some(format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:06}", d.year, d.month, d.day, d.hour, d.minute, d.second, d.nanos / 1000)),
        other => other.to_text().or_else(|| Some(format!("{other:?}"))),
    }
}

/// Run one statement; `max_rows` rows at most (the rest is not fetched).
/// What [`run`] returns: column names, rows, "more rows existed", rows affected.
pub type Ran = (Vec<String>, Vec<Vec<Value>>, bool, u64);

/// A PL/SQL unit keeps its final `;` (`END;`); a SQL statement must not have one.
pub fn run(conn: &mut Conn, sql: &str, binds: &[Bind], max_rows: usize) -> Result<Ran, String> {
    run_tx(conn, sql, binds, max_rows, true)
}

/// [`run`], committing after a change only when `autocommit`.
pub fn run_tx(conn: &mut Conn, sql: &str, binds: &[Bind], max_rows: usize, autocommit: bool) -> Result<Ran, String> {
    let sql = if is_plsql(sql) { sql.trim() } else { sql.trim().trim_end_matches(';').trim() };
    let first = sql.split_whitespace().next().unwrap_or("").to_ascii_uppercase();
    if first == "SELECT" || first == "WITH" {
        let mut rows = Vec::new();
        let (cols, cur) = block_on(conn.open_cursor(sql, binds, &mut rows))?.map_err(|e| e.to_string())?;
        let mut more = false;
        if let Some(mut cur) = cur {
            while rows.len() <= max_rows {
                let want = (max_rows + 1 - rows.len()).min(500) as u32;
                let done = block_on(conn.fetch_open(&mut cur, want, &mut rows))?.map_err(|e| e.to_string())?;
                if done {
                    break;
                }
            }
            if rows.len() > max_rows {
                more = true;
            }
            conn.close_open(cur);
        }
        if rows.len() > max_rows {
            more = true;
            rows.truncate(max_rows);
        }
        return Ok((cols.into_iter().map(|c| c.name).collect(), rows, more, 0));
    }
    // PL/SQL blocks / CREATE … need the full text, including a trailing `;` of `END;`.
    let ex = if autocommit { block_on(conn.execute_autocommit(sql, binds))? } else { block_on(conn.execute(sql, binds))? }.map_err(|e| e.to_string())?;
    if let Some((code, msg)) = &ex.warning {
        return Err(format!("ORA-{code:05}: {msg}"));
    }
    Ok((ex.columns.into_iter().map(|c| c.name).collect(), ex.rows, false, ex.row_count))
}

pub struct Oracle {
    conn: Conn,
    autocommit: bool,
}

impl Oracle {
    pub fn connect(cfg: &ConnConfig) -> Result<Self, String> {
        Ok(Self { conn: connect(cfg)?, autocommit: true })
    }

    fn rows(&mut self, sql: &str, binds: &[Bind], max: usize) -> Result<Vec<Vec<Option<String>>>, String> {
        let (_, rows, _, _) = run(&mut self.conn, sql, binds, max)?;
        Ok(rows.iter().map(|r| r.iter().map(text).collect()).collect())
    }

    fn errors_of(&mut self, name: &str, types: &[&str]) -> Result<Vec<super::CompileError>, String> {
        let mut out = vec![];
        for ty in types {
            for r in self.rows("SELECT line, position, text FROM user_errors WHERE name = :1 AND type = :2 AND attribute = 'ERROR' ORDER BY sequence", &[Bind::from(name), Bind::from(*ty)], 500)? {
                out.push(super::CompileError {
                    part: ty.to_string(),
                    line: r[0].as_deref().and_then(|v| v.parse().ok()).unwrap_or(0),
                    col: r[1].as_deref().and_then(|v| v.parse().ok()).unwrap_or(0),
                    text: r[2].clone().unwrap_or_default().trim().to_string(),
                });
            }
        }
        Ok(out)
    }
}

impl Oracle {
    /// The errors of the unit a `CREATE …` statement just compiled.
    fn compile_errors(&mut self, sql: &str) -> Option<String> {
        use crate::sqlsim::ast::UnitKind;
        let units = crate::sqlsim::parse::parse(sql, crate::sqlsim::lex::Dialect::Oracle).ok()?;
        let u = units.first()?;
        let ty = match u.kind {
            UnitKind::PackageBody => "PACKAGE BODY",
            UnitKind::PackageSpec => "PACKAGE",
            UnitKind::Procedure => "PROCEDURE",
            UnitKind::Function => "FUNCTION",
            UnitKind::Trigger => "TRIGGER",
            _ => return None,
        };
        let (_, rows, _, _) = run(
            &mut self.conn,
            "SELECT line, position, text FROM user_errors WHERE name = :1 AND type = :2 AND attribute = 'ERROR' ORDER BY sequence",
            &[Bind::from(u.name.as_str()), Bind::from(ty)],
            100,
        )
        .ok()?;
        // Lines are relative to the unit; the statement starts at `u.line` of the file text sent.
        let mut out = format!("{ty} {} compiled with errors:", u.name);
        for r in &rows {
            let line = r.first().and_then(|v| v.as_i64()).unwrap_or(0);
            out.push_str(&format!("\n  line {line}, col {}: {}", r.get(1).and_then(text).unwrap_or_default(), r.get(2).and_then(text).unwrap_or_default().trim()));
        }
        Some(out)
    }
}

impl Driver for Oracle {
    fn query_each(&mut self, sql: &str, batch: usize, f: &mut dyn FnMut(Vec<Vec<Option<String>>>) -> Result<(), String>) -> Result<(), String> {
        // A cursor fetched batch by batch: the table never sits in memory.
        let sql = sql.trim().trim_end_matches(';');
        let mut rows = Vec::new();
        let (_, cur) = block_on(self.conn.open_cursor(sql, &[], &mut rows))?.map_err(|e| e.to_string())?;
        let mut send = |rows: &mut Vec<Vec<Value>>| -> Result<(), String> {
            if rows.is_empty() {
                return Ok(());
            }
            let chunk: Vec<Vec<Option<String>>> = rows.drain(..).map(|r| r.iter().map(text).collect()).collect();
            f(chunk)
        };
        if let Some(mut cur) = cur {
            loop {
                let done = block_on(self.conn.fetch_open(&mut cur, batch.max(1) as u32, &mut rows))?.map_err(|e| e.to_string());
                let done = match done {
                    Ok(d) => d,
                    Err(e) => {
                        self.conn.close_open(cur);
                        return Err(e);
                    }
                };
                if let Err(e) = send(&mut rows) {
                    self.conn.close_open(cur);
                    return Err(e);
                }
                if done {
                    break;
                }
            }
            self.conn.close_open(cur);
        }
        send(&mut rows)
    }

    fn insert_rows(&mut self, table: &str, cols: &[super::ColumnInfo], rows: &[Vec<Option<String>>], d: crate::sqlsim::lex::Dialect) -> Result<(), String> {
        use super::export::ColKind;
        use super::transfer::{ident, kind_of_type};
        // INSERT ALL with binds (no 4000-character limit of literals, no quoting).
        let names = cols.iter().map(|c| ident(&c.name, d)).collect::<Vec<_>>().join(", ");
        let per = (60_000 / cols.len().max(1)).clamp(1, 200);
        for chunk in rows.chunks(per) {
            let mut sql = String::from("INSERT ALL");
            let mut binds: Vec<Bind> = Vec::with_capacity(chunk.len() * cols.len());
            for r in chunk {
                let ph: Vec<String> = (0..cols.len()).map(|k| format!(":{}", binds.len() + k + 1)).collect();
                sql.push_str(&format!(" INTO {} ({names}) VALUES ({})", ident(table, d), ph.join(", ")));
                for (v, c) in r.iter().zip(cols) {
                    binds.push(match v {
                        None => Bind::In(Value::Null),
                        // Booleans as 1 / 0 (BOOLEAN and NUMBER(1) columns alike).
                        Some(x) if kind_of_type(&c.type_name) == ColKind::Bool => Bind::from(match x.to_ascii_lowercase().as_str() {
                            "t" | "true" | "1" | "y" | "yes" => "1",
                            "f" | "false" | "0" | "n" | "no" => "0",
                            other => other,
                        }),
                        Some(x) => Bind::from(x.as_str()),
                    });
                }
            }
            sql.push_str(" SELECT 1 FROM DUAL");
            run_tx(&mut self.conn, &sql, &binds, 1, self.autocommit)?;
        }
        Ok(())
    }

    fn prepare_import(&mut self) -> Result<(), String> {
        // Text values in ISO formats convert implicitly into DATE / TIMESTAMP / NUMBER.
        for s in [
            "ALTER SESSION SET NLS_DATE_FORMAT = 'YYYY-MM-DD HH24:MI:SS'",
            "ALTER SESSION SET NLS_TIMESTAMP_FORMAT = 'YYYY-MM-DD HH24:MI:SS.FF'",
            "ALTER SESSION SET NLS_TIMESTAMP_TZ_FORMAT = 'YYYY-MM-DD HH24:MI:SS.FF TZH:TZM'",
            "ALTER SESSION SET NLS_NUMERIC_CHARACTERS = '.,'",
        ] {
            run_tx(&mut self.conn, s, &[], 1, false)?;
        }
        Ok(())
    }

    fn ddl(&mut self, name: &str, kind: &str) -> Result<String, String> {
        // Portable DDL: no schema prefix, storage, tablespace or segment clauses.
        run_tx(
            &mut self.conn,
            "BEGIN \
               DBMS_METADATA.SET_TRANSFORM_PARAM(DBMS_METADATA.SESSION_TRANSFORM, 'SEGMENT_ATTRIBUTES', FALSE); \
               DBMS_METADATA.SET_TRANSFORM_PARAM(DBMS_METADATA.SESSION_TRANSFORM, 'STORAGE', FALSE); \
               DBMS_METADATA.SET_TRANSFORM_PARAM(DBMS_METADATA.SESSION_TRANSFORM, 'TABLESPACE', FALSE); \
               DBMS_METADATA.SET_TRANSFORM_PARAM(DBMS_METADATA.SESSION_TRANSFORM, 'EMIT_SCHEMA', FALSE); \
             END;",
            &[],
            1,
            false,
        )?;
        let ty = kind.to_ascii_uppercase().replace(' ', "_");
        let rows = self.rows("SELECT DBMS_METADATA.GET_DDL(:1, :2) FROM DUAL", &[Bind::from(ty.as_str()), Bind::from(name)], 1)?;
        rows.first().and_then(|r| r.first().cloned().flatten()).map(|s| s.trim().to_string()).ok_or_else(|| format!("{name}: no DDL"))
    }

    fn query(&mut self, sql: &str, max_rows: usize) -> Result<ResultSet, String> {
        let plsql = is_plsql(sql);
        let text_sql = if plsql { sql.trim().to_string() } else { sql.trim().trim_end_matches(';').to_string() };
        let (columns, rows, truncated, affected) = match run_tx(&mut self.conn, &text_sql, &[], max_rows, self.autocommit) {
            // "created with compilation errors": list them, with their lines.
            Err(e) if e.starts_with("ORA-24344") => return Err(self.compile_errors(&text_sql).unwrap_or(e)),
            other => other?,
        };
        if columns.is_empty() {
            return Ok(ResultSet { affected: Some(affected), ..Default::default() });
        }
        Ok(ResultSet { columns, rows: rows.iter().map(|r| r.iter().map(text).collect()).collect(), truncated, ..Default::default() })
    }

    fn objects(&mut self) -> Result<Vec<super::ObjectInfo>, String> {
        let rows = self.rows(
            "SELECT o.object_name, LOWER(o.object_type), \
                    CASE WHEN o.status = 'INVALID' OR (o.object_type = 'PACKAGE' AND EXISTS ( \
                      SELECT 1 FROM user_objects b WHERE b.object_name = o.object_name AND b.object_type = 'PACKAGE BODY' AND b.status = 'INVALID')) \
                    THEN 'INVALID' ELSE 'VALID' END \
               FROM user_objects o \
             WHERE object_type IN ('TABLE', 'VIEW', 'MATERIALIZED VIEW', 'PACKAGE', 'PROCEDURE', 'FUNCTION', 'TRIGGER', 'SEQUENCE', 'SYNONYM', 'TYPE') \
               AND object_name NOT LIKE 'BIN$%' AND object_name NOT LIKE 'ISEQ$$%' AND object_name NOT LIKE 'SYS\\_%' ESCAPE '\\' \
             ORDER BY object_type, object_name",
            &[],
            500_000,
        )?;
        Ok(rows
            .into_iter()
            .map(|r| super::ObjectInfo { name: r[0].clone().unwrap_or_default(), kind: r[1].clone().unwrap_or_default(), valid: r[2].as_deref() != Some("INVALID") })
            .collect())
    }

    fn set_auto_commit(&mut self, on: bool) -> Result<(), String> {
        self.autocommit = on;
        Ok(())
    }

    fn commit(&mut self) -> Result<(), String> {
        block_on(self.conn.commit())?.map_err(|e| e.to_string())
    }

    fn rollback(&mut self) -> Result<(), String> {
        block_on(self.conn.rollback())?.map_err(|e| e.to_string())
    }

    fn explain(&mut self, sql: &str) -> Result<super::Plan, String> {
        let sql = sql.trim().trim_end_matches(';');
        let id = format!("KW{}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() % 1_000_000_000).unwrap_or(0));
        // EXPLAIN PLAN parses and optimises without running (DML included).
        run_tx(&mut self.conn, &format!("EXPLAIN PLAN SET STATEMENT_ID = '{id}' FOR {sql}"), &[], 1, false)?;
        let plan_text: String = self
            .rows("SELECT plan_table_output FROM TABLE(DBMS_XPLAN.DISPLAY(NULL, :1, 'TYPICAL'))", &[Bind::from(id.as_str())], 10_000)?
            .into_iter()
            .map(|r| r[0].clone().unwrap_or_default() + "\n")
            .collect();
        let (columns, rows, _, _) = run(
            &mut self.conn,
            "SELECT id, LPAD(' ', 2 * depth) || operation || NVL2(options, ' ' || options, '') AS operation, object_name, cardinality AS \"ROWS\", bytes, cost, \
                    access_predicates, filter_predicates \
               FROM plan_table WHERE statement_id = :1 ORDER BY id",
            &[Bind::from(id.as_str())],
            10_000,
        )?;
        let steps = ResultSet { columns, rows: rows.iter().map(|r| r.iter().map(text).collect()).collect(), ..Default::default() };
        let _ = run_tx(&mut self.conn, "DELETE FROM plan_table WHERE statement_id = :1", &[Bind::from(id.as_str())], 1, false);
        if self.autocommit {
            let _ = block_on(self.conn.commit());
        }
        let mut hints = vec![];
        for r in &steps.rows {
            let op = r.get(1).cloned().flatten().unwrap_or_default();
            let obj = r.get(2).cloned().flatten().unwrap_or_default();
            if op.contains("TABLE ACCESS FULL") {
                hints.push(format!("Full scan of {obj}: an index on the filtered columns may help (check the predicates)."));
            }
            if op.contains("CARTESIAN") {
                hints.push("Cartesian join: a join condition may be missing.".into());
            }
        }
        if plan_text.contains("dynamic statistics used") || plan_text.contains("dynamic sampling used") {
            hints.push("Statistics are missing for some tables (dynamic sampling was used): DBMS_STATS.GATHER_TABLE_STATS.".into());
        }
        Ok(super::Plan { text: plan_text, steps, hints })
    }

    fn stats(&mut self) -> Result<Vec<(String, f64)>, String> {
        let rows = self.rows(
            "SELECT n.name, s.value FROM v$mystat s JOIN v$statname n ON n.statistic# = s.statistic# \
              WHERE n.name IN ('session logical reads', 'consistent gets', 'db block gets', 'physical reads', 'redo size', \
                               'sorts (memory)', 'sorts (disk)', 'rows processed', 'CPU used by this session', 'parse count (hard)', 'execute count')",
            &[],
            100,
        );
        // No privilege on V$MYSTAT: no counters (timing only).
        let Ok(rows) = rows else { return Ok(vec![]) };
        Ok(rows.into_iter().filter_map(|r| Some((r[0].clone()?, r[1].as_deref()?.parse().ok()?))).collect())
    }

    fn compile(&mut self, name: &str, kind: &str) -> Result<Vec<super::CompileError>, String> {
        let k = kind.to_ascii_uppercase();
        let (stmts, types): (Vec<String>, Vec<&str>) = match k.as_str() {
            "PACKAGE" => (vec![format!("ALTER PACKAGE \"{name}\" COMPILE PACKAGE"), format!("ALTER PACKAGE \"{name}\" COMPILE BODY")], vec!["PACKAGE", "PACKAGE BODY"]),
            "PACKAGE BODY" => (vec![format!("ALTER PACKAGE \"{name}\" COMPILE BODY")], vec!["PACKAGE BODY"]),
            "PROCEDURE" | "FUNCTION" | "TRIGGER" | "VIEW" | "TYPE" => (vec![format!("ALTER {k} \"{name}\" COMPILE")], vec![match k.as_str() {
                "PROCEDURE" => "PROCEDURE",
                "FUNCTION" => "FUNCTION",
                "TRIGGER" => "TRIGGER",
                "TYPE" => "TYPE",
                _ => "VIEW",
            }]),
            _ => return Err(format!("cannot compile a {kind}")),
        };
        for st in &stmts {
            match run_tx(&mut self.conn, st, &[], 1, true) {
                Ok(_) => {}
                // Compiled with errors: listed below.
                Err(e) if e.starts_with("ORA-24344") || e.contains("ORA-24344") => {}
                Err(e) => return Err(e),
            }
        }
        self.errors_of(name, &types)
    }

    fn table_details(&mut self, table: &str) -> Result<super::TableDetails, String> {
        let t = table.trim_matches('"').to_ascii_uppercase();
        let b = [Bind::from(t.as_str())];
        let schema = self.rows("SELECT USER FROM dual", &[], 1)?[0][0].clone().unwrap_or_default();
        let columns = self.columns(&TableInfo { schema, name: t.clone(), kind: "table".into() })?;
        let pk = self
            .rows("SELECT cc.column_name FROM user_constraints c JOIN user_cons_columns cc ON cc.constraint_name = c.constraint_name WHERE c.table_name = :1 AND c.constraint_type = 'P' ORDER BY cc.position", &b, 100)?
            .into_iter()
            .filter_map(|r| r[0].clone())
            .collect();
        let fk_sql = |filter: &str| {
            format!(
                "SELECT c.constraint_name, c.table_name, cc.column_name, r.table_name, rc.column_name \
                   FROM user_constraints c \
                   JOIN user_cons_columns cc ON cc.constraint_name = c.constraint_name \
                   JOIN user_constraints r ON r.constraint_name = c.r_constraint_name \
                   JOIN user_cons_columns rc ON rc.constraint_name = r.constraint_name AND rc.position = cc.position \
                  WHERE c.constraint_type = 'R' {filter} ORDER BY c.table_name, c.constraint_name, cc.position"
            )
        };
        let fks = group_fks(self.rows(&fk_sql("AND c.table_name = :1"), &b, 10_000)?);
        let referenced_by = group_fks(self.rows(&fk_sql("AND r.table_name = :1"), &b, 10_000)?);
        let mut indexes: Vec<super::IndexInfo> = vec![];
        for r in self.rows("SELECT i.index_name, i.uniqueness, c.column_name FROM user_indexes i JOIN user_ind_columns c ON c.index_name = i.index_name WHERE i.table_name = :1 ORDER BY i.index_name, c.column_position", &b, 10_000)? {
            let name = r[0].clone().unwrap_or_default();
            match indexes.iter_mut().find(|x| x.name == name) {
                Some(x) => x.columns.push(r[2].clone().unwrap_or_default()),
                None => indexes.push(super::IndexInfo { name, unique: r[1].as_deref() == Some("UNIQUE"), columns: vec![r[2].clone().unwrap_or_default()] }),
            }
        }
        Ok(super::TableDetails { name: t, columns, pk, fks, referenced_by, indexes })
    }

    fn schema_fks(&mut self) -> Result<Vec<super::ForeignKey>, String> {
        let rows = self.rows(
            "SELECT c.constraint_name, c.table_name, cc.column_name, r.table_name, rc.column_name \
               FROM user_constraints c \
               JOIN user_cons_columns cc ON cc.constraint_name = c.constraint_name \
               JOIN user_constraints r ON r.constraint_name = c.r_constraint_name \
               JOIN user_cons_columns rc ON rc.constraint_name = r.constraint_name AND rc.position = cc.position \
              WHERE c.constraint_type = 'R' ORDER BY c.table_name, c.constraint_name, cc.position",
            &[],
            100_000,
        )?;
        Ok(group_fks(rows))
    }

    fn dependencies(&mut self, name: &str, _kind: &str) -> Result<super::Deps, String> {
        let n = name.trim_matches('"').to_ascii_uppercase();
        let b = [Bind::from(n.as_str())];
        let refs = |rows: Vec<Vec<Option<String>>>| {
            let mut v: Vec<super::ObjRef> = rows.into_iter().map(|r| super::ObjRef { name: r[0].clone().unwrap_or_default(), kind: r[1].clone().unwrap_or_default().to_ascii_lowercase() }).collect();
            v.sort();
            v.dedup();
            v
        };
        let uses = refs(self.rows(
            "SELECT DISTINCT referenced_name, referenced_type FROM user_dependencies WHERE name = :1 AND referenced_owner = USER AND referenced_name <> name ORDER BY 2, 1",
            &b,
            10_000,
        )?);
        let used_by = refs(self.rows("SELECT DISTINCT name, type FROM user_dependencies WHERE referenced_name = :1 AND referenced_owner = USER AND name <> referenced_name ORDER BY 2, 1", &b, 10_000)?);
        Ok(super::Deps { uses, used_by })
    }

    fn find_in_source(&mut self, word: &str) -> Result<Vec<super::SourceHit>, String> {
        let w = word.trim().to_ascii_uppercase();
        if w.is_empty() {
            return Ok(vec![]);
        }
        let like = format!("%{}%", w.replace('%', "").replace('_', "\\_"));
        let mut out: Vec<super::SourceHit> = self
            .rows("SELECT name, LOWER(type), line, text FROM user_source WHERE UPPER(text) LIKE :1 ESCAPE '\\' ORDER BY name, type, line", &[Bind::from(like.as_str())], 5_000)?
            .into_iter()
            .map(|r| super::SourceHit {
                name: r[0].clone().unwrap_or_default(),
                kind: r[1].clone().unwrap_or_default(),
                line: r[2].as_deref().and_then(|v| v.parse().ok()).unwrap_or(0),
                text: r[3].clone().unwrap_or_default().trim_end().to_string(),
            })
            .collect();
        // Whole words only (LIKE matched substrings).
        out.retain(|h| contains_word(&h.text.to_ascii_uppercase(), &w));
        Ok(out)
    }

    fn tables(&mut self) -> Result<Vec<TableInfo>, String> {
        let rs = self.query("SELECT USER, object_name, object_type FROM user_objects WHERE object_type IN ('TABLE', 'VIEW') ORDER BY object_name", 100_000)?;
        Ok(rs
            .rows
            .into_iter()
            .map(|r| TableInfo { schema: r[0].clone().unwrap_or_default(), name: r[1].clone().unwrap_or_default(), kind: r[2].clone().unwrap_or_default().to_ascii_lowercase() })
            .collect())
    }

    fn columns(&mut self, t: &TableInfo) -> Result<Vec<ColumnInfo>, String> {
        let (cols, rows, _, _) = run(
            &mut self.conn,
            "SELECT column_name, data_type || CASE WHEN data_type IN ('VARCHAR2','CHAR','NVARCHAR2','RAW') THEN '(' || data_length || ')' \
             WHEN data_type = 'NUMBER' AND data_precision IS NOT NULL THEN '(' || data_precision || ',' || data_scale || ')' END, nullable \
             FROM all_tab_columns WHERE owner = NVL(:1, SYS_CONTEXT('USERENV', 'CURRENT_SCHEMA')) AND table_name = :2 ORDER BY column_id",
            &[Bind::from(t.schema.as_str()), Bind::from(t.name.as_str())],
            10_000,
        )?;
        let _ = cols;
        Ok(rows.iter().map(|r| ColumnInfo { name: r.first().and_then(text).unwrap_or_default(), type_name: r.get(1).and_then(text).unwrap_or_default(), nullable: r.get(2).and_then(text).as_deref() == Some("Y") }).collect())
    }

    fn routines(&mut self) -> Result<Vec<super::RoutineInfo>, String> {
        let rs = self.query(
            "SELECT object_name, object_type, status FROM user_objects WHERE object_type IN ('PACKAGE', 'PROCEDURE', 'FUNCTION', 'TRIGGER') ORDER BY object_type, object_name",
            100_000,
        )?;
        Ok(rs
            .rows
            .into_iter()
            .map(|r| super::RoutineInfo { name: r[0].clone().unwrap_or_default(), kind: r[1].clone().unwrap_or_default().to_ascii_lowercase(), valid: r[2].as_deref() != Some("INVALID") })
            .collect())
    }

    fn routine_source(&mut self, name: &str, kind: &str) -> Result<String, String> {
        let up = kind.to_ascii_uppercase();
        let types: Vec<&str> = match up.as_str() {
            "PACKAGE" => vec!["PACKAGE", "PACKAGE BODY"],
            "PACKAGE SPEC" => vec!["PACKAGE"],
            _ => vec![up.as_str()],
        };
        if up == "VIEW" {
            let rows = self.rows("SELECT text FROM user_views WHERE view_name = :1", &[Bind::from(name)], 1)?;
            let t = rows.first().and_then(|r| r[0].clone()).ok_or_else(|| format!("no view {name}"))?;
            return Ok(format!("CREATE OR REPLACE VIEW {name} AS\n{}\n/\n", t.trim_end()));
        }
        let mut out = String::new();
        for ty in &types {
            let (_, rows, _, _) = run(&mut self.conn, "SELECT text FROM user_source WHERE name = :1 AND type = :2 ORDER BY line", &[Bind::from(name), Bind::from(*ty)], 1_000_000)?;
            if rows.is_empty() {
                continue;
            }
            out.push_str("CREATE OR REPLACE ");
            for r in &rows {
                out.push_str(&r.first().and_then(text).unwrap_or_default());
            }
            if !out.ends_with('\n') {
                out.push('\n');
            }
            out.push_str("/\n\n");
        }
        if out.is_empty() {
            return Err(format!("no source for {name} (or no privilege to read it)"));
        }
        Ok(out)
    }
}

/// A PL/SQL unit (keeps its trailing `;`): anonymous block or CREATE of code.
pub fn is_plsql(sql: &str) -> bool {
    let words: Vec<String> = sql.split_whitespace().take(6).map(|w| w.to_ascii_uppercase()).collect();
    let w = |i: usize| words.get(i).map(String::as_str).unwrap_or("");
    if matches!(w(0), "BEGIN" | "DECLARE") {
        return true;
    }
    if w(0) == "CREATE" {
        let rest: Vec<&str> = words.iter().skip(1).map(String::as_str).filter(|x| !matches!(*x, "OR" | "REPLACE" | "EDITIONABLE" | "NONEDITIONABLE")).collect();
        return matches!(rest.first().copied(), Some("PACKAGE" | "PROCEDURE" | "FUNCTION" | "TRIGGER" | "TYPE"));
    }
    false
}

/// Rows (constraint, table, column, ref table, ref column) → foreign keys.
fn group_fks(rows: Vec<Vec<Option<String>>>) -> Vec<super::ForeignKey> {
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

/// `word` occurs in `text` as a whole identifier (upper-case both).
pub fn contains_word(text: &str, word: &str) -> bool {
    let id = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '$' | '#');
    let mut from = 0;
    while let Some(i) = text[from..].find(word) {
        let a = from + i;
        let b = a + word.len();
        let before = text[..a].chars().next_back().is_none_or(|c| !id(c) || c == '.');
        let after = text[b..].chars().next().is_none_or(|c| !id(c));
        if before && after {
            return true;
        }
        from = b;
    }
    false
}

#[cfg(test)]
mod tests {
    #[test]
    fn plsql_detection() {
        assert!(super::is_plsql("BEGIN null; END;"));
        assert!(super::is_plsql("create or replace package body p as end;"));
        assert!(!super::is_plsql("CREATE TABLE t (a number)"));
        assert!(!super::is_plsql("SELECT 1 FROM dual"));
    }
}
