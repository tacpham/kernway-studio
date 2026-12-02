//! Databases: connections, a SQL console and a schema browser.
//!
//! # Two ways to configure a connection (one model)
//!
//! A [`ConnConfig`] is edited in a form (pick the database type; the form shows
//! the fields that type needs) **or** written by hand in
//! `.kernway/connections.json` (shared, commit it — no passwords) with the
//! passwords in the git-ignored `.kernway/connections.private.json`. A password
//! may also be `${env:NAME}` (read from the environment).
//!
//! # Drivers
//!
//! Every database type implements [`Driver`] — run SQL, list tables, list
//! columns. Drivers are created and used on a session thread ([`Session`]),
//! so they need not be `Send` (the native ones run on kernway framework's
//! per-thread `rt-core` executor).
//!
//! | Type | Driver |
//! |---|---|
//! | MySQL / MariaDB | kernway framework's own wire-protocol driver (`kernway-orm-mysql`) |
//! | PostgreSQL | kernway framework's own protocol-v3 client (`kernway-postgres`, SCRAM-SHA-256) |
//! | Oracle | kernway framework's own thin driver (`kernway-orm-oracle`, TNS/TTC, no Instant Client) |
//! | SQL Server | planned |
//!
//! Scripts are split by [`split_script`], which understands PL/SQL units
//! (`CREATE PACKAGE … END; /`, `BEGIN … END;`) and MySQL `DELIMITER`.

pub mod export;
pub mod transfer;
pub mod xsd;
pub mod backup;
pub mod inventory;
pub mod native;
pub mod codegen;
pub mod mysql;
pub mod oracle;
pub mod sql_layer;
pub mod redis;
pub mod mongo;
pub mod via_ssh;

use serde_json::{Value as J, json};
use std::path::Path;
use std::sync::mpsc;
use std::time::Instant;

/// Database types kernway knows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Kind {
    #[default]
    MySql,
    Postgres,
    Oracle,
    SqlServer,
    /// A database file (no server).
    Sqlite,
    /// Key-value store: commands in the console, keys in the navigator.
    Redis,
    /// Documents: mongosh-style commands, collections in the navigator.
    MongoDb,
}

impl Kind {
    pub const ALL: [Kind; 7] = [Kind::MySql, Kind::Postgres, Kind::Oracle, Kind::SqlServer, Kind::Sqlite, Kind::MongoDb, Kind::Redis];

    pub fn id(self) -> &'static str {
        match self {
            Kind::MySql => "mysql",
            Kind::Postgres => "postgres",
            Kind::Oracle => "oracle",
            Kind::SqlServer => "sqlserver",
            Kind::Sqlite => "sqlite",
            Kind::Redis => "redis",
            Kind::MongoDb => "mongodb",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Kind::MySql => "MySQL / MariaDB",
            Kind::Postgres => "PostgreSQL",
            Kind::Oracle => "Oracle",
            Kind::SqlServer => "SQL Server",
            Kind::Sqlite => "SQLite",
            Kind::Redis => "Redis",
            Kind::MongoDb => "MongoDB",
        }
    }
    pub fn parse(s: &str) -> Option<Kind> {
        Kind::ALL.into_iter().find(|k| k.id().eq_ignore_ascii_case(s) || k.label().eq_ignore_ascii_case(s)).or(match s.to_ascii_lowercase().as_str() {
            "mariadb" => Some(Kind::MySql),
            "postgresql" | "pg" => Some(Kind::Postgres),
            "mssql" => Some(Kind::SqlServer),
            "sqlite3" => Some(Kind::Sqlite),
            "mongo" => Some(Kind::MongoDb),
            _ => None,
        })
    }
    pub fn default_port(self) -> u16 {
        match self {
            Kind::MySql => 3306,
            Kind::Postgres => 5432,
            Kind::Oracle => 1521,
            Kind::SqlServer => 1433,
            Kind::Sqlite => 0,
            Kind::Redis => 6379,
            Kind::MongoDb => 27017,
        }
    }
    /// What the "database" field means for this type.
    pub fn database_label(self) -> &'static str {
        match self {
            Kind::Oracle => "Service name",
            Kind::Sqlite => "File",
            Kind::Redis => "Database (0–15)",
            _ => "Database",
        }
    }
    /// Whether kernway can connect to this type yet.
    pub fn available(self) -> Result<(), &'static str> {
        match self {
            Kind::MySql | Kind::Postgres | Kind::Oracle | Kind::Sqlite | Kind::Redis | Kind::SqlServer | Kind::MongoDb => Ok(()),
        }
    }
    /// A SQL database (tables, DDL, diagrams, entity code, export / import).
    pub fn is_sql(self) -> bool {
        !matches!(self, Kind::Redis | Kind::MongoDb)
    }

}

/// A saved connection.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ConnConfig {
    pub name: String,
    pub kind: Kind,
    pub host: String,
    pub port: u16,
    /// Database (MySQL / PostgreSQL / SQL Server) or service name (Oracle).
    pub database: String,
    pub user: String,
    /// Kept only in the private file (or as `${env:NAME}`).
    pub password: String,
    /// Refuse statements that change data (INSERT/UPDATE/DELETE/DDL…).
    pub read_only: bool,
    /// Navigator folder, e.g. a customer: `ABC` or `ABC/Legacy` ("" = top level).
    pub folder: String,
    /// Environment tag: dev, rdy, test, uat, prod… (colours the connection;
    /// `prod` asks before running anything that writes).
    pub env: String,
    /// Commit after every statement. Off = changes stay in a transaction until
    /// Commit / Rollback (asked after each change).
    pub auto_commit: bool,
    /// TLS without checking the server's certificate (dev servers with a
    /// self-signed one; SQL Server).
    pub trust_cert: bool,
    /// Through this Remote Host (SSH): `host:port` is the database as that
    /// server sees it ("" = directly). See [`via_ssh`].
    pub ssh: String,
    /// That host's login, given by the Remote Hosts module when the
    /// connection opens — in memory only, never saved or shown.
    pub ssh_login: Option<J>,
}

/// Well-known environment tags, in pipeline order.
pub const ENVS: [&str; 6] = ["dev", "rdy", "test", "uat", "staging", "prod"];

/// The colour of an environment tag (RGB).
pub fn env_rgb(env: &str) -> [u8; 3] {
    match env.trim().to_ascii_lowercase().as_str() {
        "prod" | "production" | "live" => [0xD6, 0x45, 0x45],
        "uat" | "staging" | "preprod" => [0xE0, 0x8A, 0x2E],
        "test" | "qa" | "rdy" | "ready" => [0xC9, 0xA2, 0x27],
        "dev" | "local" => [0x3A, 0xA6, 0x6A],
        "" => [0x88, 0x88, 0x88],
        _ => [0x5B, 0x8D, 0xEF],
    }
}

/// Production connections ask before running anything that writes.
pub fn is_prod(env: &str) -> bool {
    matches!(env.trim().to_ascii_lowercase().as_str(), "prod" | "production" | "live")
}

impl ConnConfig {
    pub fn new(kind: Kind) -> Self {
        Self { name: String::new(), kind, host: "localhost".into(), port: kind.default_port(), auto_commit: true, ..Default::default() }
    }

    /// Problems shown in red in the form (field, message).
    pub fn problems(&self) -> Vec<(&'static str, String)> {
        let mut v = vec![];
        if self.name.trim().is_empty() {
            v.push(("name", "a name is required".into()));
        }
        if self.kind == Kind::Sqlite {
            // A file: no server, no login.
            if self.database.trim().is_empty() {
                v.push(("database", "choose the database file".into()));
            }
            return v;
        }
        if self.host.trim().is_empty() {
            v.push(("host", "host is required".into()));
        }
        if self.port == 0 {
            v.push(("port", "port is required".into()));
        }
        // Redis: the user is optional (ACL; none = the default user).
        if self.user.trim().is_empty() && !matches!(self.kind, Kind::Redis | Kind::MongoDb) {
            v.push(("user", "user is required".into()));
        }
        // Redis: a numbered database (SELECT 0–15), checked when it is saved.
        if self.kind == Kind::Redis && !self.database.trim().is_empty() && self.database.trim().parse::<u8>().is_err() {
            v.push(("database", "a Redis database is a number (0–15)".into()));
        }
        if self.kind == Kind::Oracle && self.database.trim().is_empty() {
            v.push(("database", "service name is required (e.g. FREEPDB1, ORCLPDB1)".into()));
        }
        if let Err(e) = self.kind.available() {
            v.push(("kind", e.into()));
        }
        v
    }

    /// The password with `${env:NAME}` resolved.
    pub fn resolved_password(&self) -> String {
        match self.password.strip_prefix("${env:").and_then(|r| r.strip_suffix('}')) {
            Some(var) => std::env::var(var).unwrap_or_default(),
            None => self.password.clone(),
        }
    }

    /// Shared JSON (no password).
    pub fn to_json(&self) -> J {
        let mut j = json!({ "name": self.name, "type": self.kind.id(), "host": self.host, "port": self.port,
                "database": self.database, "user": self.user, "readOnly": self.read_only, "autoCommit": self.auto_commit });
        if !self.folder.is_empty() {
            j["folder"] = json!(self.folder);
        }
        if !self.env.is_empty() {
            j["env"] = json!(self.env);
        }
        if self.trust_cert {
            j["trustServerCertificate"] = json!(true);
        }
        if !self.ssh.is_empty() {
            j["ssh"] = json!(self.ssh);
        }
        j
    }

    /// Everything, password included (only ever stored encrypted).
    pub fn to_secret_json(&self) -> J {
        let mut j = self.to_json();
        j["password"] = json!(self.password);
        j
    }

    pub fn from_json(v: &J) -> Option<Self> {
        let kind = Kind::parse(v["type"].as_str()?)?;
        Some(Self {
            name: v["name"].as_str()?.to_string(),
            kind,
            host: v["host"].as_str().unwrap_or("localhost").to_string(),
            port: v["port"].as_u64().map(|p| p as u16).unwrap_or(kind.default_port()),
            database: v["database"].as_str().unwrap_or("").to_string(),
            user: v["user"].as_str().unwrap_or("").to_string(),
            password: v["password"].as_str().unwrap_or("").to_string(),
            read_only: v["readOnly"].as_bool().unwrap_or(false),
            folder: v["folder"].as_str().unwrap_or("").trim_matches('/').to_string(),
            env: v["env"].as_str().unwrap_or("").to_string(),
            // Default: auto-commit, except production (changes are confirmed).
            auto_commit: v["autoCommit"].as_bool().unwrap_or(!is_prod(v["env"].as_str().unwrap_or(""))),
            trust_cert: v["trustServerCertificate"].as_bool().unwrap_or(false),
            ssh: v["ssh"].as_str().unwrap_or("").to_string(),
            ssh_login: None,
        })
    }
}

pub const CONNECTIONS: &str = "connections.json";
pub const PRIVATE: &str = "connections.private.json";

/// Connections of a project: shared file + private passwords.
pub fn load(project: &crate::workspace::ProjectDir) -> Vec<ConnConfig> {
    let shared = project.read(CONNECTIONS).and_then(|v| v["connections"].as_array().cloned()).unwrap_or_default();
    let private = project.read(PRIVATE).unwrap_or_default();
    shared
        .iter()
        .filter_map(ConnConfig::from_json)
        .map(|mut c| {
            if let Some(p) = private["passwords"][&c.name].as_str() {
                c.password = p.to_string();
            }
            c
        })
        .collect()
}

/// Save connections: shared settings and private passwords separately.
pub fn save(project: &crate::workspace::ProjectDir, conns: &[ConnConfig]) -> std::io::Result<()> {
    project.write(CONNECTIONS, &json!({ "connections": conns.iter().map(ConnConfig::to_json).collect::<Vec<_>>() }))?;
    let passwords: serde_json::Map<String, J> = conns.iter().filter(|c| !c.password.is_empty()).map(|c| (c.name.clone(), json!(c.password))).collect();
    project.write(PRIVATE, &json!({ "passwords": passwords }))
}

// ------------------------------------------------------------------ results and drivers

/// The outcome of one statement.
#[derive(Clone, Debug, Default)]
pub struct ResultSet {
    pub columns: Vec<String>,
    /// Type names per column when the driver knows them (`int4`, `bool`…);
    /// empty otherwise (exports then infer from the values).
    pub col_types: Vec<String>,
    /// Text values; `None` = SQL NULL.
    pub rows: Vec<Vec<Option<String>>>,
    /// For statements without a result set.
    pub affected: Option<u64>,
    /// More rows existed than were fetched.
    pub truncated: bool,
    pub time_ms: u64,
    pub sql: String,
}

impl ResultSet {
    pub fn to_json(&self, max_rows: usize) -> J {
        json!({ "sql": self.sql, "columns": self.columns, "rows": self.rows.iter().take(max_rows).collect::<Vec<_>>(),
                "row_count": self.rows.len(), "truncated": self.truncated || self.rows.len() > max_rows,
                "affected": self.affected, "time_ms": self.time_ms })
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TableInfo {
    pub schema: String,
    pub name: String,
    /// "table" or "view".
    pub kind: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ColumnInfo {
    pub name: String,
    pub type_name: String,
    pub nullable: bool,
}

/// A stored program: package, procedure, function, trigger.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RoutineInfo {
    pub name: String,
    /// "package", "procedure", "function", "trigger".
    pub kind: String,
    /// Compiled without errors.
    pub valid: bool,
}

/// What every database type implements. Created and used on one thread.
pub trait Driver {
    /// Run one statement; at most `max_rows` rows are kept.
    fn query(&mut self, sql: &str, max_rows: usize) -> Result<ResultSet, String>;
    fn tables(&mut self) -> Result<Vec<TableInfo>, String>;
    fn columns(&mut self, table: &TableInfo) -> Result<Vec<ColumnInfo>, String>;
    /// Packages, procedures, functions and triggers of the current schema.
    fn routines(&mut self) -> Result<Vec<RoutineInfo>, String> {
        Ok(vec![])
    }
    /// A routine's source as a runnable script (`CREATE OR REPLACE …`).
    fn routine_source(&mut self, name: &str, _kind: &str) -> Result<String, String> {
        Err(format!("{name}: source is not available for this database type"))
    }
    /// Every object name of the schema (tables, views, packages, procedures,
    /// functions, triggers, sequences) in one go — the navigator and the
    /// completion cache.
    fn objects(&mut self) -> Result<Vec<ObjectInfo>, String> {
        let mut out: Vec<ObjectInfo> = self.tables()?.into_iter().map(|t| ObjectInfo { name: t.name, kind: t.kind, valid: true }).collect();
        out.extend(self.routines()?.into_iter().map(|r| ObjectInfo { name: r.name, kind: r.kind, valid: r.valid }));
        Ok(out)
    }
    /// Turn auto-commit on / off for this session.
    fn set_auto_commit(&mut self, on: bool) -> Result<(), String> {
        if on { Ok(()) } else { Err("manual commit is not supported for this database type yet".into()) }
    }
    fn commit(&mut self) -> Result<(), String> {
        self.query("COMMIT", 1).map(|_| ())
    }
    fn rollback(&mut self) -> Result<(), String> {
        self.query("ROLLBACK", 1).map(|_| ())
    }
    /// The execution plan of a statement, without running it.
    fn explain(&mut self, _sql: &str) -> Result<Plan, String> {
        Err("EXPLAIN is not supported for this database type yet".into())
    }
    /// Server counters read before / after a measured run (name, value);
    /// empty when the database does not expose them to this user.
    fn stats(&mut self) -> Result<Vec<(String, f64)>, String> {
        Ok(vec![])
    }
    /// Recompile a stored unit (package: spec and body); its errors, if any.
    fn compile(&mut self, name: &str, _kind: &str) -> Result<Vec<CompileError>, String> {
        Err(format!("{name}: compiling is not supported for this database type"))
    }
    /// Keys and relations of a table: primary key, foreign keys out and in, indexes.
    fn table_details(&mut self, table: &str) -> Result<TableDetails, String> {
        let t = TableInfo { schema: String::new(), name: table.to_string(), kind: "table".into() };
        Ok(TableDetails { name: table.to_string(), columns: self.columns(&t)?, ..Default::default() })
    }
    /// Every foreign key of the schema (for a whole-schema diagram).
    fn schema_fks(&mut self) -> Result<Vec<ForeignKey>, String> {
        Ok(vec![])
    }
    /// What an object uses, and what uses it (object level).
    fn dependencies(&mut self, _name: &str, _kind: &str) -> Result<Deps, String> {
        Err("dependencies are not available for this database type".into())
    }
    /// Lines of stored code (packages, procedures, views, triggers) mentioning `word`.
    fn find_in_source(&mut self, _word: &str) -> Result<Vec<SourceHit>, String> {
        Ok(vec![])
    }
    /// Run a query and hand its rows over in batches of about `batch`
    /// (exports: a table is never held in memory when the driver streams).
    fn query_each(&mut self, sql: &str, _batch: usize, f: &mut dyn FnMut(Vec<Vec<Option<String>>>) -> Result<(), String>) -> Result<(), String> {
        let rs = self.query(sql, 50_000_000)?;
        f(rs.rows)
    }
    /// Insert rows (text values, typed by `cols`) into `table`.
    fn insert_rows(&mut self, table: &str, cols: &[ColumnInfo], rows: &[Vec<Option<String>>], d: crate::sqlsim::lex::Dialect) -> Result<(), String> {
        if rows.is_empty() {
            return Ok(());
        }
        self.query(&transfer::insert_values_sql(table, cols, rows, d), 1).map(|_| ())
    }
    /// A table's (or other object's) DDL as the database gives it.
    fn ddl(&mut self, name: &str, _kind: &str) -> Result<String, String> {
        Err(format!("{name}: DDL is not available for this database type"))
    }
    /// Session settings for importing text values (date formats…).
    fn prepare_import(&mut self) -> Result<(), String> {
        Ok(())
    }
}

/// A foreign key: `table(columns) → ref_table(ref_columns)`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ForeignKey {
    pub name: String,
    pub table: String,
    pub columns: Vec<String>,
    pub ref_table: String,
    pub ref_columns: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct IndexInfo {
    pub name: String,
    pub columns: Vec<String>,
    pub unique: bool,
}

/// A table with its keys and relations.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TableDetails {
    pub name: String,
    pub columns: Vec<ColumnInfo>,
    pub pk: Vec<String>,
    /// This table → others.
    pub fks: Vec<ForeignKey>,
    /// Others → this table.
    pub referenced_by: Vec<ForeignKey>,
    pub indexes: Vec<IndexInfo>,
}

/// An object reference: name and kind (`table`, `package body`…).
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct ObjRef {
    pub name: String,
    pub kind: String,
}

/// Dependencies of an object.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Deps {
    pub uses: Vec<ObjRef>,
    pub used_by: Vec<ObjRef>,
}

/// A line of stored source.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SourceHit {
    pub name: String,
    pub kind: String,
    /// 1-based, as the database numbers it (`ALL_SOURCE.LINE`).
    pub line: u32,
    pub text: String,
}

/// An object of the schema.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ObjectInfo {
    pub name: String,
    /// "table", "view", "package", "procedure", "function", "trigger", "sequence".
    pub kind: String,
    pub valid: bool,
}

/// An execution plan: the database's own text, and its steps as a table.
#[derive(Clone, Debug, Default)]
pub struct Plan {
    pub text: String,
    /// Steps (operation, object, rows, cost …) when the database gives them as rows.
    pub steps: ResultSet,
    /// Remarks: full scans, missing statistics…
    pub hints: Vec<String>,
}

/// A compile error of a stored unit.
#[derive(Clone, Debug, PartialEq)]
pub struct CompileError {
    /// "PACKAGE", "PACKAGE BODY", …
    pub part: String,
    /// 1-based, relative to the unit (line 1 = `PACKAGE BODY x AS`).
    pub line: u32,
    pub col: u32,
    pub text: String,
}

/// A measured run: the result, timing and server counters.
#[derive(Clone, Debug, Default)]
pub struct Measured {
    pub result: ResultSet,
    pub elapsed_ms: f64,
    /// Counter deltas (name, value), largest first.
    pub stats: Vec<(String, f64)>,
    pub note: Option<String>,
}

/// Statements that end a transaction by themselves (DDL commits implicitly
/// on Oracle and MySQL).
pub fn is_ddl(sql: &str) -> bool {
    let first = strip_comments(sql).split_whitespace().next().unwrap_or("").to_ascii_lowercase();
    matches!(first.as_str(), "create" | "alter" | "drop" | "truncate" | "grant" | "revoke" | "rename" | "comment")
}

/// The simulator's dialect for a connection type.
pub fn dialect(kind: Kind) -> crate::sqlsim::lex::Dialect {
    match kind {
        Kind::MySql => crate::sqlsim::lex::Dialect::MySql,
        Kind::Postgres => crate::sqlsim::lex::Dialect::Postgres,
        Kind::Sqlite => crate::sqlsim::lex::Dialect::Sqlite,
        Kind::SqlServer => crate::sqlsim::lex::Dialect::SqlServer,
        _ => crate::sqlsim::lex::Dialect::Oracle,
    }
}

/// Open a driver for `cfg` (on the calling thread).
/// Connect a driver directly (no session thread).
pub fn open(cfg: &ConnConfig) -> Result<Box<dyn Driver>, String> {
    cfg.kind.available().map_err(String::from)?;
    let cfg = &via_ssh::reachable(cfg)?;
    match cfg.kind {
        Kind::MySql => Ok(Box::new(mysql::MySql::connect(cfg)?)),
        Kind::Postgres => Ok(Box::new(sql_layer::connect_postgres(cfg)?)),
        Kind::Sqlite => Ok(Box::new(sql_layer::connect_sqlite(cfg)?)),
        Kind::Redis => Ok(Box::new(redis::Redis::connect(cfg)?)),
        Kind::SqlServer => Ok(Box::new(sql_layer::connect_mssql(cfg)?)),
        Kind::MongoDb => Ok(Box::new(mongo::Mongo::connect(cfg)?)),
        Kind::Oracle => Ok(Box::new(oracle::Oracle::connect(cfg)?)),
    }
}

/// Statements that change data or schema (for read-only connections).
pub fn is_write(sql: &str) -> bool {
    // MongoDB console lines (no SQL statement starts like these).
    let t = strip_comments(sql);
    let t = t.trim_start();
    if t.starts_with("db.") || t.starts_with('{') {
        return mongo::is_write(t);
    }
    let first = strip_comments(sql).split_whitespace().next().unwrap_or("").to_ascii_lowercase();
    !matches!(first.as_str(), "select" | "with" | "show" | "describe" | "desc" | "explain" | "values" | "table" | "pragma" | "") && !redis::READ_COMMANDS.contains(&first.as_str())
}

/// Remove leading `--` / `/* */` comments.
fn strip_comments(sql: &str) -> &str {
    let mut s = sql.trim_start();
    loop {
        if let Some(r) = s.strip_prefix("--") {
            s = r.split_once('\n').map(|(_, r)| r).unwrap_or("").trim_start();
        } else if let Some(r) = s.strip_prefix("/*") {
            s = r.split_once("*/").map(|(_, r)| r).unwrap_or("").trim_start();
        } else {
            return s;
        }
    }
}

/// Split a script into statements at `;` outside quotes and comments.
pub fn split_statements(script: &str) -> Vec<String> {
    let mut out = vec![];
    let mut cur = String::new();
    let mut chars = script.chars().peekable();
    let mut quote: Option<char> = None;
    while let Some(c) = chars.next() {
        match quote {
            Some(q) => {
                cur.push(c);
                if c == q {
                    quote = None;
                }
            }
            None => match c {
                '\'' | '"' | '`' => {
                    quote = Some(c);
                    cur.push(c);
                }
                '-' if chars.peek() == Some(&'-') => {
                    for d in chars.by_ref() {
                        if d == '\n' {
                            cur.push('\n');
                            break;
                        }
                    }
                }
                ';' => {
                    if !cur.trim().is_empty() {
                        out.push(cur.trim().to_string());
                    }
                    cur.clear();
                }
                _ => cur.push(c),
            },
        }
    }
    if !cur.trim().is_empty() {
        out.push(cur.trim().to_string());
    }
    out
}

/// The statement of `script` that contains character `at` (the caret), like
/// IntelliJ's "execute statement under the caret". Falls back to the last one.
pub fn statement_at(script: &str, at: usize) -> String {
    let mut start = 0usize; // char index where the current statement starts
    let mut quote: Option<char> = None;
    let chars: Vec<char> = script.chars().collect();
    let mut i = 0;
    let mut last = String::new();
    while i < chars.len() {
        let c = chars[i];
        match quote {
            Some(q) => {
                if c == q {
                    quote = None;
                }
            }
            None if c == '\'' || c == '"' || c == '`' => quote = Some(c),
            None if c == '-' && chars.get(i + 1) == Some(&'-') => {
                while i < chars.len() && chars[i] != '\n' {
                    i += 1;
                }
            }
            None if c == ';' => {
                let stmt: String = chars[start..i].iter().collect();
                let stmt = strip_comments(&stmt).trim().to_string();
                if at <= i && !stmt.is_empty() {
                    return stmt;
                }
                if !stmt.is_empty() {
                    last = stmt;
                }
                start = i + 1;
            }
            None => {}
        }
        i += 1;
    }
    let tail: String = chars[start.min(chars.len())..].iter().collect();
    let tail = strip_comments(&tail).trim().to_string();
    if !tail.is_empty() { tail } else { last }
}

// ------------------------------------------------------------------ session

/// A request to a session thread.
pub enum Req {
    Query { id: u64, sql: String, max_rows: usize },
    Tables { id: u64 },
    Columns { id: u64, table: TableInfo },
    Routines { id: u64 },
    Source { id: u64, routine: RoutineInfo },
    Objects { id: u64 },
    Commit { id: u64 },
    Rollback { id: u64 },
    SetAutoCommit { on: bool },
    Explain { id: u64, sql: String },
    Measure { id: u64, sql: String, max_rows: usize },
    Compile { id: u64, name: String, kind: String },
    TableDetails { id: u64, table: String },
    SchemaFks { id: u64 },
    Dependencies { id: u64, name: String, kind: String },
    FindInSource { id: u64, word: String },
    /// Export tables to files (data and / or DDL).
    Export { id: u64, job: transfer::ExportJob },
    /// Import a file into a table.
    Import { id: u64, job: transfer::ImportJob },
    /// Back up the whole database with its own engine into a `.kwbackup` folder.
    Backup { id: u64, dir: std::path::PathBuf, portable: bool },
    /// Restore a `.kwbackup` folder (verified), or run a portable `.sql` script.
    Restore { id: u64, path: std::path::PathBuf, mode: backup::RestoreMode },
}

/// A reply from a session thread.
#[derive(Debug)]
pub enum Reply {
    Connected { ms: u64 },
    Failed(String),
    Result { id: u64, result: Result<ResultSet, String> },
    Tables { id: u64, result: Result<Vec<TableInfo>, String> },
    Columns { id: u64, table: TableInfo, result: Result<Vec<ColumnInfo>, String> },
    Routines { id: u64, result: Result<Vec<RoutineInfo>, String> },
    Source { id: u64, routine: RoutineInfo, result: Result<String, String> },
    Objects { id: u64, result: Result<Vec<ObjectInfo>, String> },
    /// Commit (`commit` = true) or rollback done.
    TxEnded { id: u64, commit: bool, result: Result<(), String> },
    Explained { id: u64, sql: String, result: Result<Plan, String> },
    Measured { id: u64, sql: String, result: Result<Measured, String> },
    Compiled { id: u64, name: String, kind: String, result: Result<Vec<CompileError>, String> },
    TableDetails { id: u64, table: String, result: Result<TableDetails, String> },
    SchemaFks { id: u64, result: Result<Vec<ForeignKey>, String> },
    Dependencies { id: u64, name: String, kind: String, result: Result<Deps, String> },
    Found { id: u64, word: String, result: Result<Vec<SourceHit>, String> },
    /// Export / import progress: rows done so far (`table` for exports).
    Progress { id: u64, table: String, rows: u64 },
    Exported { id: u64, result: Result<transfer::Exported, String> },
    Imported { id: u64, table: String, result: Result<transfer::Imported, String> },
    BackedUp { id: u64, result: Result<native::Manifest, String> },
    /// A `.kwbackup` restore: the differences with the backup (empty: identical).
    Restored { id: u64, result: Result<native::Restored, String> },
    /// A portable script run.
    ScriptRestored { id: u64, result: Result<backup::Restored, String> },
}

/// One open connection: a thread that owns the driver.
pub struct Session {
    pub name: String,
    tx: mpsc::Sender<Req>,
    pub rx: mpsc::Receiver<Reply>,
    read_only: bool,
}

impl Session {
    /// Connect in the background; `Reply::Connected` / `Failed` follows.
    pub fn open(cfg: ConnConfig, notify: impl Fn() + Send + 'static) -> Session {
        let (tx, req_rx) = mpsc::channel::<Req>();
        let (rep_tx, rx) = mpsc::channel::<Reply>();
        let name = cfg.name.clone();
        let read_only = cfg.read_only;
        std::thread::Builder::new()
            .name(format!("db-{name}"))
            .spawn(move || {
                let t0 = Instant::now();
                // Through its SSH host: everything in this session (backups
                // included) uses the tunnel's address.
                let cfg = match via_ssh::reachable(&cfg) {
                    Ok(c) => c,
                    Err(e) => {
                        let _ = rep_tx.send(Reply::Failed(e));
                        notify();
                        return;
                    }
                };
                let mut drv = match open(&cfg).and_then(|mut d| {
                    if !cfg.auto_commit {
                        d.set_auto_commit(false)?;
                    }
                    Ok(d)
                }) {
                    Ok(d) => {
                        let _ = rep_tx.send(Reply::Connected { ms: t0.elapsed().as_millis() as u64 });
                        notify();
                        d
                    }
                    Err(e) => {
                        let _ = rep_tx.send(Reply::Failed(e));
                        notify();
                        return;
                    }
                };
                for r in req_rx {
                    let reply = match r {
                        Req::Query { id, sql, max_rows } => {
                            let t = Instant::now();
                            let result = drv.query(&sql, max_rows).map(|mut rs| {
                                rs.time_ms = t.elapsed().as_millis() as u64;
                                rs.sql = sql.clone();
                                rs
                            });
                            Reply::Result { id, result }
                        }
                        Req::Tables { id } => Reply::Tables { id, result: drv.tables() },
                        Req::Columns { id, table } => {
                            let result = drv.columns(&table);
                            Reply::Columns { id, table, result }
                        }
                        Req::Routines { id } => Reply::Routines { id, result: drv.routines() },
                        Req::Objects { id } => Reply::Objects { id, result: drv.objects() },
                        Req::Commit { id } => Reply::TxEnded { id, commit: true, result: drv.commit() },
                        Req::Rollback { id } => Reply::TxEnded { id, commit: false, result: drv.rollback() },
                        Req::SetAutoCommit { on } => {
                            if let Err(e) = drv.set_auto_commit(on) {
                                Reply::Failed(e)
                            } else {
                                continue;
                            }
                        }
                        Req::Explain { id, sql } => {
                            let result = drv.explain(&sql);
                            Reply::Explained { id, sql, result }
                        }
                        Req::Measure { id, sql, max_rows } => {
                            let before = drv.stats().unwrap_or_default();
                            let t = Instant::now();
                            let r = drv.query(&sql, max_rows);
                            let elapsed_ms = t.elapsed().as_secs_f64() * 1000.0;
                            let after = drv.stats().unwrap_or_default();
                            let result = r.map(|mut rs| {
                                rs.time_ms = elapsed_ms as u64;
                                rs.sql = sql.clone();
                                let mut stats: Vec<(String, f64)> = after
                                    .iter()
                                    .filter_map(|(n, a)| {
                                        let b = before.iter().find(|(m, _)| m == n).map(|(_, v)| *v).unwrap_or(0.0);
                                        let d = a - b;
                                        (d != 0.0).then(|| (n.clone(), d))
                                    })
                                    .collect();
                                stats.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
                                let note = after.is_empty().then(|| "Server counters are not readable by this user (Oracle: GRANT SELECT ON V_$MYSTAT and V_$STATNAME)".to_string());
                                Measured { result: rs, elapsed_ms, stats, note }
                            });
                            Reply::Measured { id, sql, result }
                        }
                        Req::TableDetails { id, table } => {
                            let result = drv.table_details(&table);
                            Reply::TableDetails { id, table, result }
                        }
                        Req::SchemaFks { id } => Reply::SchemaFks { id, result: drv.schema_fks() },
                        Req::Dependencies { id, name, kind } => {
                            let result = drv.dependencies(&name, &kind);
                            Reply::Dependencies { id, name, kind, result }
                        }
                        Req::FindInSource { id, word } => {
                            let result = drv.find_in_source(&word);
                            Reply::Found { id, word, result }
                        }
                        Req::Export { id, job } => {
                            let d = dialect(cfg.kind);
                            let progress = |table: &str, rows: u64| {
                                // Not every batch: about every 5000 rows.
                                if rows % 5000 < 1000 {
                                    let _ = rep_tx.send(Reply::Progress { id, table: table.to_string(), rows });
                                    notify();
                                }
                            };
                            let result = transfer::export(drv.as_mut(), d, &job, &progress);
                            Reply::Exported { id, result }
                        }
                        Req::Import { id, job } => {
                            let d = dialect(cfg.kind);
                            let table = job.table.clone();
                            let progress = |rows: u64| {
                                if rows % 1000 < 200 {
                                    let _ = rep_tx.send(Reply::Progress { id, table: table.clone(), rows });
                                    notify();
                                }
                            };
                            let result = transfer::import(drv.as_mut(), d, &job, &progress);
                            Reply::Imported { id, table: job.table.clone(), result }
                        }
                        Req::Backup { id, dir, portable } => {
                            let progress = |what: &str| {
                                let _ = rep_tx.send(Reply::Progress { id, table: what.to_string(), rows: 0 });
                                notify();
                            };
                            Reply::BackedUp { id, result: native::backup(drv.as_mut(), &cfg, &dir, portable, &progress) }
                        }
                        Req::Restore { id, path, mode } if path.extension().is_some_and(|e| e == "sql") => {
                            let progress = |n: u64| {
                                let _ = rep_tx.send(Reply::Progress { id, table: format!("{n} statements"), rows: n });
                                notify();
                            };
                            Reply::ScriptRestored { id, result: backup::restore(drv.as_mut(), cfg.kind, &path, mode, &progress) }
                        }
                        Req::Restore { id, path, mode } => {
                            let progress = |what: &str| {
                                let _ = rep_tx.send(Reply::Progress { id, table: what.to_string(), rows: 0 });
                                notify();
                            };
                            Reply::Restored { id, result: native::restore(drv.as_mut(), &cfg, &path, mode, &progress) }
                        }
                        Req::Compile { id, name, kind } => {
                            let result = drv.compile(&name, &kind);
                            Reply::Compiled { id, name, kind, result }
                        }
                        Req::Source { id, routine } => {
                            let result = drv.routine_source(&routine.name, &routine.kind);
                            Reply::Source { id, routine, result }
                        }
                    };
                    if rep_tx.send(reply).is_err() {
                        break;
                    }
                    notify();
                }
            })
            .expect("spawn db session");
        Session { name, tx, rx, read_only }
    }

    /// Queue a statement (refused here for writes on a read-only connection).
    pub fn query(&self, id: u64, sql: &str, max_rows: usize) -> Result<(), String> {
        if self.read_only && is_write(sql) {
            return Err("this connection is read-only: only SELECT / WITH / SHOW / EXPLAIN are allowed".into());
        }
        self.tx.send(Req::Query { id, sql: sql.to_string(), max_rows }).map_err(|_| "the connection is closed".to_string())
    }
    pub fn tables(&self, id: u64) {
        let _ = self.tx.send(Req::Tables { id });
    }
    pub fn columns(&self, id: u64, table: TableInfo) {
        let _ = self.tx.send(Req::Columns { id, table });
    }
    pub fn routines(&self, id: u64) {
        let _ = self.tx.send(Req::Routines { id });
    }
    pub fn source(&self, id: u64, routine: RoutineInfo) {
        let _ = self.tx.send(Req::Source { id, routine });
    }
    pub fn read_only(&self) -> bool {
        self.read_only
    }
    /// Import into a table — refused on a read-only connection.
    pub fn import(&self, id: u64, job: transfer::ImportJob) -> Result<(), String> {
        if self.read_only {
            return Err(format!("{} is read-only: importing is not allowed", self.name));
        }
        self.send(Req::Import { id, job });
        Ok(())
    }

    /// Restore a backup — refused on a read-only connection.
    pub fn restore(&self, id: u64, path: std::path::PathBuf, mode: backup::RestoreMode) -> Result<(), String> {
        if self.read_only {
            return Err(format!("{} is read-only: restoring is not allowed", self.name));
        }
        self.send(Req::Restore { id, path, mode });
        Ok(())
    }

    pub fn send(&self, r: Req) {
        let _ = self.tx.send(r);
    }
}

/// One statement of a script, with its 1-based first line and byte range.
#[derive(Clone, Debug, PartialEq)]
pub struct ScriptStmt {
    pub line: u32,
    pub start: usize,
    pub end: usize,
    pub text: String,
}

/// Split a script like SQL*Plus / the mysql client do: `;` ends a SQL
/// statement; a PL/SQL unit (`CREATE [OR REPLACE] PACKAGE|PROCEDURE|FUNCTION|
/// TRIGGER|TYPE …`, `DECLARE` / `BEGIN` blocks) runs to a line holding only
/// `/` (or the end); MySQL `DELIMITER $$` switches the terminator.
pub fn split_script(script: &str, d: crate::sqlsim::lex::Dialect) -> Vec<ScriptStmt> {
    use crate::sqlsim::lex::{Dialect, tokenize};
    // T-SQL: batches separated by `GO` lines (like sqlcmd / SSMS); a batch
    // runs whole (a procedure's `;` stay inside it).
    if d == Dialect::SqlServer && script.lines().any(|l| l.trim().eq_ignore_ascii_case("go")) {
        let mut out = vec![];
        let mut line = 1u32;
        let mut start_line = 1u32;
        let mut start = 0usize;
        let mut pos = 0usize;
        for l in script.split_inclusive('\n') {
            if l.trim().eq_ignore_ascii_case("go") {
                let text = script[start..pos].trim();
                if !text.is_empty() {
                    out.push(ScriptStmt { line: start_line, start, end: pos, text: text.to_string() });
                }
                start = pos + l.len();
                start_line = line + 1;
            }
            pos += l.len();
            line += 1;
        }
        let text = script[start..].trim();
        if !text.is_empty() {
            out.push(ScriptStmt { line: start_line, start, end: script.len(), text: text.to_string() });
        }
        return out;
    }
    let mut out = vec![];
    let toks = tokenize(script, d);
    // Line numbers counted on from the previous statement (statements come in
    // order): counting from the top each time is quadratic on big scripts.
    let counted = std::cell::Cell::new((0usize, 1u32));
    let line_of = |at: usize| {
        let (from, n) = counted.get();
        let (from, n) = if at >= from { (from, n) } else { (0, 1) };
        let n = n + script[from..at].matches('\n').count() as u32;
        counted.set((at, n));
        n
    };
    let push = |out: &mut Vec<ScriptStmt>, a: usize, b: usize| {
        let text = script[a..b].trim();
        let text = text.trim_end_matches(|c: char| c.is_whitespace());
        if text.is_empty() {
            return;
        }
        let lead = script[a..b].len() - script[a..b].trim_start().len();
        out.push(ScriptStmt { line: line_of(a + lead), start: a + lead, end: a + lead + text.len(), text: text.to_string() });
    };
    if d == Dialect::MySql {
        // Line-based delimiter handling.
        let mut delim = ";".to_string();
        let mut start = 0usize;
        let mut in_quote: Option<char> = None;
        let bytes: Vec<char> = script.chars().collect();
        let mut byte = 0usize;
        let mut i = 0usize;
        while i < bytes.len() {
            let c = bytes[i];
            let at_line_start = byte == 0 || script[..byte].ends_with('\n');
            if in_quote.is_none() && at_line_start && script[byte..].len() >= 9 && script[byte..byte + 9].eq_ignore_ascii_case("DELIMITER") {
                push(&mut out, start, byte);
                let end = script[byte..].find('\n').map(|e| byte + e).unwrap_or(script.len());
                delim = script[byte + 9..end].trim().to_string();
                if delim.is_empty() {
                    delim = ";".into();
                }
                let skip = script[byte..end].chars().count();
                i += skip;
                byte = end;
                start = end;
                continue;
            }
            match in_quote {
                Some(q) => {
                    if c == '\\' {
                        byte += c.len_utf8();
                        i += 1;
                        if i < bytes.len() {
                            byte += bytes[i].len_utf8();
                            i += 1;
                        }
                        continue;
                    }
                    if c == q {
                        in_quote = None;
                    }
                }
                None => {
                    if c == '\'' || c == '"' || c == '`' {
                        in_quote = Some(c);
                    } else if c == '-' && script[byte..].starts_with("--") || c == '#' {
                        let end = script[byte..].find('\n').map(|e| byte + e).unwrap_or(script.len());
                        i += script[byte..end].chars().count();
                        byte = end;
                        continue;
                    } else if script[byte..].starts_with(delim.as_str()) {
                        push(&mut out, start, byte);
                        byte += delim.len();
                        i += delim.chars().count();
                        start = byte;
                        continue;
                    }
                }
            }
            byte += c.len_utf8();
            i += 1;
        }
        push(&mut out, start, script.len());
        return out;
    }
    // Oracle (and the others that end statements with `;`).
    let mut i = 0;
    let mut start: Option<usize> = None;
    // SQLite: a trigger's body (BEGIN … END) holds `;`.
    let mut trigger_body = false;
    while i < toks.len() {
        let t = toks[i];
        let s0 = *start.get_or_insert(t.start);
        let w = |k: usize| toks.get(k).map(|t| t.text(script).to_ascii_uppercase()).unwrap_or_default();
        // PL/SQL unit? (Oracle; elsewhere `;` ends statements, bodies are quoted)
        let mut k = i;
        let plsql = if d != Dialect::Oracle {
            false
        } else if w(k) == "CREATE" {
            k += 1;
            if w(k) == "OR" {
                k += 2;
            }
            while matches!(w(k).as_str(), "EDITIONABLE" | "NONEDITIONABLE") {
                k += 1;
            }
            matches!(w(k).as_str(), "PACKAGE" | "PROCEDURE" | "FUNCTION" | "TRIGGER" | "TYPE")
        } else {
            matches!(w(k).as_str(), "DECLARE" | "BEGIN")
        };
        if plsql && Some(t.start) == Some(s0) {
            // to a line with only `/`, or the end
            let mut j = i;
            let mut end = script.len();
            let mut next = toks.len();
            while j < toks.len() {
                let tj = toks[j];
                if tj.is_op(script, "/") {
                    let ls = script[..tj.start].rfind('\n').map(|x| x + 1).unwrap_or(0);
                    let le = script[tj.end..].find('\n').map(|x| tj.end + x).unwrap_or(script.len());
                    if script[ls..tj.start].trim().is_empty() && script[tj.end..le].trim().is_empty() {
                        end = tj.start;
                        next = j + 1;
                        break;
                    }
                }
                j += 1;
            }
            push(&mut out, s0, end);
            start = None;
            i = next;
            continue;
        }
        if d == Dialect::Sqlite && Some(t.start) == Some(s0) && w(i) == "CREATE" && (w(i + 1) == "TRIGGER" || w(i + 2) == "TRIGGER") {
            trigger_body = true;
        }
        if trigger_body && w(i) == "END" && toks.get(i + 1).is_none_or(|n| n.is_op(script, ";")) {
            trigger_body = false;
        }
        if t.is_op(script, ";") && !trigger_body {
            push(&mut out, s0, t.start);
            start = None;
        } else if t.is_op(script, "/") && d == Dialect::Oracle {
            // A stray `/` line after a statement.
            let ls = script[..t.start].rfind('\n').map(|x| x + 1).unwrap_or(0);
            if script[ls..t.start].trim().is_empty() {
                push(&mut out, s0, t.start);
                start = None;
            }
        }
        i += 1;
    }
    if let Some(s0) = start {
        push(&mut out, s0, script.len());
    }
    out
}

/// The script statement under the caret (byte offset), else the last one before it.
pub fn script_statement_at(script: &str, at: usize, d: crate::sqlsim::lex::Dialect) -> Option<ScriptStmt> {
    let all = split_script(script, d);
    all.iter().find(|s| at >= s.start && at <= s.end).cloned().or_else(|| all.iter().rfind(|s| s.end <= at).cloned()).or_else(|| all.first().cloned())
}

/// The command(s) to run from a console / query file of a `kind` connection,
/// at byte `caret`: SQL → the statement there (or every one with `whole`);
/// Redis → the line; MongoDB → the block between blank lines.
pub fn console_statements(kind: Kind, text: &str, caret: usize, whole: bool) -> Vec<String> {
    let caret = caret.min(text.len());
    let block = |sep: &str| -> Vec<String> {
        if whole {
            return text.split(sep).map(str::trim).filter(|s| !s.is_empty() && !s.starts_with("//") && !s.starts_with('#')).map(str::to_string).collect();
        }
        let start = text[..caret].rfind(sep).map(|i| i + sep.len()).unwrap_or(0);
        let end = text[caret..].find(sep).map(|i| caret + i).unwrap_or(text.len());
        let s = text[start..end].trim();
        if s.is_empty() { vec![] } else { vec![s.to_string()] }
    };
    match kind {
        Kind::Redis => block("\n"),
        Kind::MongoDb => block("\n\n"),
        _ => {
            let d = dialect(kind);
            if whole {
                split_script(text, d).into_iter().map(|s| s.text).collect()
            } else {
                script_statement_at(text, caret, d).map(|s| vec![s.text]).unwrap_or_default()
            }
        }
    }
}

/// The console file name of a connection kind.
pub fn console_file(kind: Kind) -> &'static str {
    match kind {
        Kind::Redis => "console.redis",
        Kind::MongoDb => "console.mongo",
        _ => "console.sql",
    }
}

/// Run `f` on this thread's kernway executor (drivers are async on rt-core).
pub fn block_on<F: std::future::Future>(f: F) -> Result<F::Output, String> {
    crate::http::run::block_on(f).map_err(|e| e.to_string())
}

#[allow(dead_code)]
fn _assert_path(_: &Path) {}

#[cfg(test)]
mod tests {
    #[test]
    fn sqlite_trigger_bodies_stay_whole() {
        use crate::sqlsim::lex::Dialect;
        let sql = "CREATE TABLE t (a int);\nCREATE TRIGGER tr AFTER INSERT ON t BEGIN\n  UPDATE t SET a = a + 1;\n  DELETE FROM t WHERE a > 9;\nEND;\nINSERT INTO t VALUES (1);\n";
        let s = split_script(sql, Dialect::Sqlite);
        assert_eq!(s.len(), 3, "{s:?}");
        assert!(s[1].text.starts_with("CREATE TRIGGER") && s[1].text.ends_with("END"));
    }

    #[test]
    fn postgres_function_bodies_stay_whole() {
        use crate::sqlsim::lex::Dialect;
        let sql = "CREATE FUNCTION f(a int) RETURNS int LANGUAGE plpgsql AS $fn$\nBEGIN\n  RETURN a + 1;\nEND;\n$fn$;\nCREATE PROCEDURE p() LANGUAGE sql AS $$ INSERT INTO t VALUES (1); $$;\nSELECT f(1);\n";
        let s = split_script(sql, Dialect::Postgres);
        assert_eq!(s.len(), 3, "{s:?}");
        assert!(s[0].text.ends_with("$fn$") && s[1].text.ends_with("$$"));
        assert_eq!(s[2].text, "SELECT f(1)");
    }

    use super::*;

    #[test]
    fn tsql_batches_split_on_go() {
        let script = "CREATE PROCEDURE p AS\nBEGIN\n  SELECT 1;\n  SELECT 2;\nEND\nGO\nEXEC p;\ngo\n";
        let s = split_script(script, crate::sqlsim::lex::Dialect::SqlServer);
        assert_eq!(s.len(), 2);
        assert!(s[0].text.starts_with("CREATE PROCEDURE") && s[0].text.ends_with("END"), "the procedure stays whole");
        assert_eq!((s[1].text.as_str(), s[1].line), ("EXEC p;", 7));
    }

    #[test]
    fn scripts_with_plsql_units_and_delimiters() {
        use crate::sqlsim::lex::Dialect;
        let ora = "SELECT 1 FROM dual;\nCREATE OR REPLACE PROCEDURE p IS\nBEGIN\n  NULL;\nEND;\n/\nBEGIN p; END;\n/\nUPDATE t SET a = 1";
        let st: Vec<(u32, String)> = split_script(ora, Dialect::Oracle).into_iter().map(|s| (s.line, s.text)).collect();
        assert_eq!(st, [(1, "SELECT 1 FROM dual".to_string()), (2, "CREATE OR REPLACE PROCEDURE p IS\nBEGIN\n  NULL;\nEND;".into()), (7, "BEGIN p; END;".into()), (9, "UPDATE t SET a = 1".into())]);
        let my = "SELECT 1;\nDELIMITER $$\nCREATE PROCEDURE p()\nBEGIN\n  SELECT 'a;b';\nEND$$\nDELIMITER ;\nCALL p();";
        let st: Vec<(u32, String)> = split_script(my, Dialect::MySql).into_iter().map(|s| (s.line, s.text)).collect();
        assert_eq!(st, [(1, "SELECT 1".to_string()), (3, "CREATE PROCEDURE p()\nBEGIN\n  SELECT 'a;b';\nEND".into()), (8, "CALL p()".into())]);
        let at = ora.find("NULL").unwrap();
        assert_eq!(script_statement_at(ora, at, Dialect::Oracle).unwrap().line, 2);
    }

    #[test]
    fn statements_and_write_detection() {
        assert_eq!(split_statements("select 1; -- c;\nselect 'a;b';\n\n"), ["select 1", "select 'a;b'"]);
        assert!(!is_write("  -- hi\nSELECT * FROM t"));
        assert!(!is_write("with x as (select 1) select * from x"));
        assert!(is_write("update t set a = 1"));
        assert!(is_write("/* c */ DROP TABLE t"));
    }

    #[test]
    fn statement_under_caret() {
        let sql = "select 1;\nselect 'a;b' from t;\n-- note;\nselect 3";
        assert_eq!(statement_at(sql, 2), "select 1");
        assert_eq!(statement_at(sql, 15), "select 'a;b' from t");
        assert_eq!(statement_at(sql, sql.chars().count()), "select 3");
    }

    #[test]
    fn config_round_trip_and_checks() {
        let mut c = ConnConfig::new(Kind::Oracle);
        c.name = "prod".into();
        c.user = "app".into();
        assert!(c.problems().iter().any(|(f, _)| *f == "database"), "Oracle needs a service name");
        c.password = "${env:KW_TEST_PW}".into();
        c.folder = "ABC".into();
        c.env = "prod".into();
        let back = ConnConfig::from_json(&c.to_json()).unwrap();
        assert_eq!((back.folder.as_str(), back.env.as_str(), back.auto_commit), ("ABC", "prod", true), "kept as saved");
        let mut j = c.to_json();
        j.as_object_mut().unwrap().remove("autoCommit");
        assert!(!ConnConfig::from_json(&j).unwrap().auto_commit, "prod defaults to manual commit");
        assert_eq!((back.kind, back.port, back.password.as_str()), (Kind::Oracle, 1521, ""), "passwords are not in the shared JSON");
        assert_eq!(Kind::parse("mssql"), Some(Kind::SqlServer));
    }
}
