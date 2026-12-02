//! Database tool window: connections, schema tree, SQL console, result grid.
//!
//! * **Connections** come from `.kernway/connections.json` (+ private
//!   passwords) — edit that file, or use the form (*New…* / *Edit…*): pick
//!   the database type and the form shows its fields, with missing ones in red
//!   and a *Test connection* button. Both write the same files.
//! * **Console:** SQL with the editor's colours; Ctrl/Cmd+Enter runs the
//!   statement under the caret (or the selection's statement).
//! * **Results:** a virtualised grid (only visible rows are laid out), NULL
//!   shown dimmed; row count, time, and "more rows" when capped.
//! * **Schema:** tables and views of the connection; open one to see its
//!   columns, double-click to query it.
//!
//! Agents: `db_connections`, `db_connection_set`, `db_query`, `db_tables`,
//! `db_columns` (see `src/automation`).

use super::Cx;
use crate::db::{self, ColumnInfo, ConnConfig, Kind, ObjectInfo, Reply, Req, ResultSet, RoutineInfo, Session, TableInfo};
use crate::chrome::{self, Icon};
use crate::theme::palette;
use eframe::egui::{self, RichText};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq)]
pub(super) enum ConnState {
    Disconnected,
    Connecting,
    Connected { ms: u64 },
    Failed(String),
}

/// The connection form (new or edit).
pub(super) struct Form {
    pub cfg: ConnConfig,
    /// Name of the connection being edited (None = new).
    pub original: Option<String>,
    test: Option<Session>,
    test_result: Option<Result<u64, String>>,
    /// The Name field got the focus when the form opened.
    focused: bool,
}

/// One open connection: its session thread, what is known of its schema,
/// and the changes it has not committed yet.
pub(super) struct ConnRt {
    pub session: Session,
    pub state: ConnState,
    pub tables: Option<Result<Vec<TableInfo>, String>>,
    pub routines: Option<Result<Vec<RoutineInfo>, String>>,
    /// All object names (navigator, completion); cached on disk per connection.
    pub objects: Option<Result<Vec<ObjectInfo>, String>>,
    /// Columns by table (upper case), loaded on demand.
    pub columns: HashMap<String, Vec<ColumnInfo>>,
    /// Keys and relations by table (upper case), loaded on demand.
    pub details: HashMap<String, db::TableDetails>,
    pub loading: HashSet<String>,
    /// Statements that changed data and are not committed (manual commit).
    pub uncommitted: usize,
}

/// After a change on a manual-commit connection: commit it now?
pub(super) struct TxPrompt {
    pub conn: String,
    pub what: String,
    /// Leaving (closing the window, opening another folder, disconnecting):
    /// what to do once every connection is answered.
    pub then: Option<TxThen>,
}

#[derive(Clone, Debug)]
pub(super) enum TxThen {
    Close,
    Open(PathBuf),
    Disconnect(String),
}

/// What the results area shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(super) enum ResultTab {
    #[default]
    Rows,
    Plan,
    Stats,
    Problems,
    /// Find Usages / Call Hierarchy.
    Usages,
}

pub(super) struct DbView {
    pub conns: Vec<ConnConfig>,
    loaded_for: Option<PathBuf>,
    pub selected: usize,
    /// Open connections by name.
    pub rt: HashMap<String, ConnRt>,
    pub tx_prompt: Option<TxPrompt>,
    /// Production: confirm before a statement that writes (sql, connection, script rest).
    pub confirm_write: Option<(String, String, Vec<String>)>,
    pub tab: ResultTab,
    pub plan: Option<(String, Result<db::Plan, String>)>,
    pub measured: Option<Result<db::Measured, String>>,
    /// Compile requests → the file whose problems they report.
    pub compile_for: HashMap<u64, Option<PathBuf>>,
    /// Compile errors / syntax problems shown in the editor: file → (line, text).
    pub problems: HashMap<PathBuf, Vec<(u32, String)>>,
    pub problems_list: Vec<(String, u32, String)>,
    pub sql: String,
    cursor: usize,
    pub max_rows: usize,
    pub result: Option<Result<ResultSet, String>>,
    /// The console's pending request.
    pub pending: Option<u64>,
    pub next_id: u64,
    /// Replies by id, for automation waits.
    pub replies: HashMap<u64, serde_json::Value>,
    pub expanded: HashSet<String>,
    pub form: Option<Form>,
    /// "Edit as JSON": the connections as text, while the editor is open.
    json_edit: Option<(String, Option<String>)>,
    /// Requests whose full result set an export is waiting for.
    pub export_ids: HashSet<u64>,
    pub full: HashMap<u64, ResultSet>,
    /// Value viewer (double-clicked cell): column name, value.
    viewer: Option<(String, String)>,
    /// Source requests to open in the editor when they arrive: id → where to put the caret.
    pub open_source: HashMap<u64, super::refs::Goto>,
    /// Find Usages / Call Hierarchy state.
    pub refs: Option<super::refs::Refs>,
    /// Navigator filter text.
    pub filter: String,
    /// The navigator's folder question (rename a folder, a new one for a connection).
    pub(super) folder_ask: Option<crate::module::nav_tree::Ask<super::nav::FolderFor>>,
    /// Connections last handed to the simulator.
    registered: Vec<ConnConfig>,
    /// Statements of a script still to run (Run Script), and how many in all.
    pub script: std::collections::VecDeque<String>,
    pub script_total: usize,
}

impl Default for DbView {
    fn default() -> Self {
        Self {
            conns: vec![],
            loaded_for: None,
            selected: 0,
            rt: HashMap::new(),
            tx_prompt: None,
            confirm_write: None,
            tab: ResultTab::Rows,
            plan: None,
            measured: None,
            compile_for: HashMap::new(),
            problems: HashMap::new(),
            problems_list: vec![],
            sql: "SELECT * FROM ".into(),
            cursor: 0,
            max_rows: 10_000,
            result: None,
            pending: None,
            next_id: 1,
            replies: HashMap::new(),
            expanded: HashSet::new(),
            form: None,
            json_edit: None,
            viewer: None,
            export_ids: HashSet::new(),
            full: HashMap::new(),
            open_source: HashMap::new(),
            refs: None,
            filter: String::new(),
            folder_ask: None,
            registered: vec![],
            script: Default::default(),
            script_total: 0,
        }
    }
}

impl DbView {
    /// The selected connection's name.
    pub fn active(&self) -> Option<&str> {
        self.conns.get(self.selected).map(|c| c.name.as_str())
    }
    pub fn cur(&self) -> Option<&ConnRt> {
        self.rt.get(self.active()?)
    }
    /// The selected connection's session, if open.
    pub fn session(&self) -> Option<&Session> {
        self.cur().map(|r| &r.session)
    }
    pub fn state(&self) -> ConnState {
        self.cur().map(|r| r.state.clone()).unwrap_or(ConnState::Disconnected)
    }
    pub fn state_of(&self, name: &str) -> ConnState {
        self.rt.get(name).map(|r| r.state.clone()).unwrap_or(ConnState::Disconnected)
    }
    pub fn tables(&self) -> Option<&Result<Vec<TableInfo>, String>> {
        self.cur().and_then(|r| r.tables.as_ref())
    }
    pub fn config(&self, name: &str) -> Option<&ConnConfig> {
        self.conns.iter().find(|c| c.name == name)
    }
    pub fn take_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }
    /// Uncommitted changes, by connection.
    pub fn uncommitted(&self) -> Vec<(String, usize)> {
        let mut v: Vec<(String, usize)> = self.rt.iter().filter(|(_, r)| r.uncommitted > 0).map(|(n, r)| (n.clone(), r.uncommitted)).collect();
        v.sort();
        v
    }
}

/// The schema cache file of a connection (names and columns, for instant
/// completion next time): `.kernway/db/<connection>/.schema.json`.
fn cache_file(root: &std::path::Path, conn: &str) -> PathBuf {
    let safe: String = conn.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') { c } else { '_' }).collect();
    root.join(".kernway").join("db").join(safe).join(".schema.json")
}

fn load_cache(path: &std::path::Path) -> (Vec<ObjectInfo>, HashMap<String, Vec<ColumnInfo>>) {
    let Ok(v) = std::fs::read_to_string(path).map_err(|_| ()).and_then(|t| serde_json::from_str::<serde_json::Value>(&t).map_err(|_| ())) else { return (vec![], HashMap::new()) };
    let objects = v["objects"].as_array().into_iter().flatten().filter_map(|o| Some(ObjectInfo { name: o[0].as_str()?.into(), kind: o[1].as_str()?.into(), valid: o[2].as_bool().unwrap_or(true) })).collect();
    let mut cols = HashMap::new();
    for (t, cs) in v["columns"].as_object().into_iter().flatten() {
        cols.insert(t.clone(), cs.as_array().into_iter().flatten().filter_map(|c| Some(ColumnInfo { name: c[0].as_str()?.into(), type_name: c[1].as_str().unwrap_or("").into(), nullable: c[2].as_bool().unwrap_or(true) })).collect());
    }
    (objects, cols)
}

fn save_cache(path: &std::path::Path, rt: &ConnRt) {
    let objects: Vec<serde_json::Value> = rt.objects.as_ref().and_then(|r| r.as_ref().ok()).into_iter().flatten().map(|o| serde_json::json!([o.name, o.kind, o.valid])).collect();
    let columns: serde_json::Map<String, serde_json::Value> =
        rt.columns.iter().map(|(t, cs)| (t.clone(), serde_json::json!(cs.iter().map(|c| serde_json::json!([c.name, c.type_name, c.nullable])).collect::<Vec<_>>()))).collect();
    if let Some(d) = path.parent() {
        let _ = std::fs::create_dir_all(d);
        if let Some(db) = d.parent() {
            let ig = db.join(".gitignore");
            if !ig.exists() {
                let _ = std::fs::write(ig, "# Sources and schema caches fetched from databases by kernway studio (copies; not project files).\n*\n");
            }
        }
    }
    let _ = std::fs::write(path, serde_json::json!({ "objects": objects, "columns": columns }).to_string());
}

/// The answer an agent gets for a session reply (`db_*` tools wait for it
/// by request id): the reply as JSON, or `{"error"}`. `None`: a reply no
/// tool waits for, or one answered where it is handled (a routine's source,
/// whose answer says where the file was written).
fn reply_json(r: &Reply) -> Option<(u64, serde_json::Value)> {
    Some(match r {
        Reply::Result { id, result, .. } => (*id, match &result {
            Ok(rs) => rs.to_json(200),
            Err(e) => serde_json::json!({ "error": e }),
        }),
        Reply::Tables { id, result, .. } => (*id, match &result {
            Ok(t) => serde_json::json!({ "tables": t.iter().map(|t| serde_json::json!({ "schema": t.schema, "name": t.name, "kind": t.kind })).collect::<Vec<_>>() }),
            Err(e) => serde_json::json!({ "error": e }),
        }),
        Reply::Routines { id, result, .. } => (*id, match &result {
            Ok(r) => serde_json::json!({ "routines": r.iter().map(|r| serde_json::json!({ "name": r.name, "kind": r.kind, "valid": r.valid })).collect::<Vec<_>>() }),
            Err(e) => serde_json::json!({ "error": e }),
        }),
        Reply::Objects { id, result, .. } => (*id, match &result {
            Ok(o) => serde_json::json!({ "objects": o.iter().map(|o| serde_json::json!({ "name": o.name, "kind": o.kind, "valid": o.valid })).collect::<Vec<_>>() }),
            Err(e) => serde_json::json!({ "error": e }),
        }),
        Reply::Columns { id, result, table, .. } => (*id, match &result {
            Ok(c) => serde_json::json!({ "table": table.name, "columns": c.iter().map(|c| serde_json::json!({ "name": c.name, "type": c.type_name, "nullable": c.nullable })).collect::<Vec<_>>() }),
            Err(e) => serde_json::json!({ "error": e }),
        }),
        Reply::TxEnded { id, result, commit, .. } => (*id, match &result {
            Ok(()) => serde_json::json!({ "done": if *commit { "commit" } else { "rollback" } }),
            Err(e) => serde_json::json!({ "error": e }),
        }),
        Reply::Explained { id, result, .. } => (*id, match &result {
            Ok(p) => serde_json::json!({ "plan": p.text, "hints": p.hints, "steps": p.steps.to_json(500) }),
            Err(e) => serde_json::json!({ "error": e }),
        }),
        Reply::Measured { id, result, .. } => (*id, match &result {
            Ok(m) => serde_json::json!({ "elapsed_ms": m.elapsed_ms, "rows": m.result.rows.len(), "affected": m.result.affected, "stats": m.stats.iter().map(|(n, v)| serde_json::json!({ "name": n, "value": v })).collect::<Vec<_>>(), "note": m.note }),
            Err(e) => serde_json::json!({ "error": e }),
        }),
        Reply::TableDetails { id, result, .. } => (*id, match &result {
            Ok(d) => serde_json::json!({ "table": d.name, "pk": d.pk, "columns": d.columns.iter().map(|c| serde_json::json!({ "name": c.name, "type": c.type_name, "nullable": c.nullable })).collect::<Vec<_>>(),
                "foreign_keys": d.fks.iter().map(|f| serde_json::json!({ "name": f.name, "columns": f.columns, "references": f.ref_table, "ref_columns": f.ref_columns })).collect::<Vec<_>>(),
                "referenced_by": d.referenced_by.iter().map(|f| serde_json::json!({ "name": f.name, "table": f.table, "columns": f.columns, "ref_columns": f.ref_columns })).collect::<Vec<_>>(),
                "indexes": d.indexes.iter().map(|x| serde_json::json!({ "name": x.name, "columns": x.columns, "unique": x.unique })).collect::<Vec<_>>() }),
            Err(e) => serde_json::json!({ "error": e }),
        }),
        Reply::Dependencies { id, result, .. } => (*id, match &result {
            Ok(d) => serde_json::json!({ "uses": d.uses.iter().map(|o| serde_json::json!({ "name": o.name, "kind": o.kind })).collect::<Vec<_>>(),
                                         "used_by": d.used_by.iter().map(|o| serde_json::json!({ "name": o.name, "kind": o.kind })).collect::<Vec<_>>() }),
            Err(e) => serde_json::json!({ "error": e }),
        }),
        Reply::Found { id, result, .. } => (*id, match &result {
            Ok(h) => serde_json::json!({ "hits": h.iter().map(|h| serde_json::json!({ "name": h.name, "kind": h.kind, "line": h.line, "text": h.text })).collect::<Vec<_>>() }),
            Err(e) => serde_json::json!({ "error": e }),
        }),
        Reply::Compiled { id, result, name: unit, kind, .. } => (*id, match &result {
            Ok(errs) => serde_json::json!({ "name": unit, "kind": kind, "errors": errs.iter().map(|e| serde_json::json!({ "part": e.part, "line": e.line, "col": e.col, "text": e.text })).collect::<Vec<_>>() }),
            Err(e) => serde_json::json!({ "error": e }),
        }),
        Reply::SchemaFks { id, result } => (*id, serde_json::json!({ "count": result.as_ref().map(|v| v.len()).unwrap_or(0) })),
        _ => return None,
    })
}

impl Cx<'_> {
    /// Load the project's connections once per project.
    pub(super) fn db_reload(&mut self, force: bool) {
        let root = self.host.project_root();
        if !force && self.db.loaded_for == root {
            return;
        }
        self.db.loaded_for = root.clone();
        // Encrypted settings first; plain files only for projects without a
        // master password yet (they move into the vault when one is set).
        self.db.conns = if self.host.secrets() == crate::module::Secrets::Unlocked {
            let all = self.host.secret_get("connections").unwrap_or_default();
            all.as_array().into_iter().flatten().filter_map(ConnConfig::from_json).collect()
        } else if self.vault_blocked().is_some() {
            vec![]
        } else {
            root.map(|r| db::load(&crate::workspace::ProjectDir::new(&r))).unwrap_or_default()
        };
        self.db.selected = self.db.selected.min(self.db.conns.len().saturating_sub(1));
    }

    /// Save the connections — always encrypted (asks for a master password
    /// the first time).
    pub(super) fn db_save(&mut self) -> Result<(), String> {
        let all = serde_json::json!(self.db.conns.iter().map(ConnConfig::to_secret_json).collect::<Vec<_>>());
        self.host.secret_put("connections", all)
    }

    /// A connection through a Remote Host gets that host's login (from the
    /// ssh module; in memory only) — or why it cannot, said when it opens.
    pub(super) fn with_ssh_login(host: &mut dyn crate::module::Host, mut cfg: ConnConfig) -> ConnConfig {
        if !cfg.ssh.trim().is_empty() {
            cfg.ssh_login = Some(crate::module::services::ssh::target(host, &cfg.ssh).unwrap_or_else(|e| serde_json::json!({ "error": e })));
        }
        cfg
    }

    /// Select connection `i` and open it (other open connections stay open,
    /// with their transactions).
    pub(super) fn db_connect(&mut self, i: usize) {
        let Some(cfg) = self.db.conns.get(i).cloned() else { return };
        self.db.selected = i;
        self.db_open(&cfg.name);
    }

    /// Open (or reopen after a failure) the connection `name`; the schema
    /// cache of the last session is available at once.
    pub(super) fn db_open(&mut self, name: &str) {
        let Some(cfg) = self.db.config(name).cloned() else { return };
        let cfg = Self::with_ssh_login(self.host, cfg);
        if self.db.rt.get(name).is_some_and(|r| !matches!(r.state, ConnState::Failed(_) | ConnState::Disconnected)) {
            return;
        }
        let (objects, columns) = self.host.project_root().map(|p| load_cache(&cache_file(&p, name))).unwrap_or_default();
        let rt = ConnRt {
            session: Session::open(cfg, self.notifier()),
            state: ConnState::Connecting,
            tables: None,
            routines: None,
            objects: (!objects.is_empty()).then_some(Ok(objects)),
            columns,
            details: HashMap::new(),
            loading: HashSet::new(),
            uncommitted: 0,
        };
        self.db.rt.insert(name.to_string(), rt);
    }

    /// Close a connection (asks first when it has uncommitted changes).
    pub(super) fn db_disconnect(&mut self, name: &str) {
        if self.db.rt.get(name).is_some_and(|r| r.uncommitted > 0) {
            self.db.tx_prompt = Some(TxPrompt { conn: name.to_string(), what: String::new(), then: Some(TxThen::Disconnect(name.to_string())) });
            return;
        }
        self.db.rt.remove(name);
    }

    /// Make sure connection `name` (or the selected one) is open; returns its index.
    pub(super) fn db_ensure(&mut self, name: Option<&str>) -> Result<usize, String> {
        self.db_reload(false);
        let i = match name {
            Some(n) => self.db.conns.iter().position(|c| c.name == n).ok_or_else(|| {
                format!("no connection `{n}` (known: {})", self.db.conns.iter().map(|c| c.name.as_str()).collect::<Vec<_>>().join(", "))
            })?,
            None if self.db.conns.is_empty() => return Err("no connections — create one with db_connection_set".into()),
            None => self.db.selected,
        };
        self.db_connect(i);
        Ok(i)
    }

    /// Queue `sql` on the selected connection; returns the request id.
    pub(super) fn db_run(&mut self, sql: &str) -> Result<u64, String> {
        let id = self.db.take_id();
        let s = self.db.session().ok_or("not connected")?;
        s.query(id, sql, self.db.max_rows)?;
        Ok(id)
    }

    /// Run `sql` for the user (console, editor): on a production connection a
    /// statement that writes is confirmed first.
    pub(super) fn db_run_user(&mut self, sql: &str, rest: Vec<String>) {
        let name = self.db.active().unwrap_or("").to_string();
        if self.db.config(&name).is_some_and(|c| db::is_prod(&c.env)) && db::is_write(sql) && self.db.confirm_write.is_none() {
            self.db.confirm_write = Some((sql.to_string(), name, rest));
            return;
        }
        self.db.script = rest.into();
        self.db.tab = ResultTab::Rows;
        match self.db_run(sql) {
            Ok(id) => {
                self.db.pending = Some(id);
                self.db.result = None;
            }
            Err(e) => self.db.result = Some(Err(e)),
        }
    }

    /// Drain session replies (each frame).
    pub(super) fn poll_db(&mut self) {
        if let Some(f) = &mut self.db.form
            && let Some(t) = &f.test
            && let Ok(r) = t.rx.try_recv()
        {
            f.test_result = Some(match r {
                Reply::Connected { ms } => Ok(ms),
                Reply::Failed(e) => Err(e),
                _ => Err("unexpected reply".into()),
            });
            f.test = None;
        }
        // The simulator opens its own connections by name.
        if self.db.registered != self.db.conns {
            crate::sqlsim::db::register(&self.db.conns);
            self.db.registered = self.db.conns.clone();
        }
        let names: Vec<String> = self.db.rt.keys().cloned().collect();
        for name in names {
            let replies: Vec<Reply> = match self.db.rt.get(&name) {
                Some(rt) => rt.session.rx.try_iter().collect(),
                None => continue,
            };
            for r in replies {
                self.db_reply(&name, r);
            }
        }
    }

    /// A statement's result: the console shows it, a script goes on with its
    /// next statement, a change on a manual-commit connection waits for
    /// Commit / Roll Back, DDL refreshes the object names.
    fn db_result_reply(&mut self, name: &str, id: u64, result: Result<db::ResultSet, String>) {
        self.sql_compile_reply(id, &result);
        if self.db.export_ids.remove(&id)
            && let Ok(rs) = &result
        {
            self.db.full.insert(id, rs.clone());
        }
        // A change on a manual-commit connection stays open until answered.
        if let Ok(rs) = &result
            && db::is_write(&rs.sql)
        {
            let manual = self.db.config(name).is_some_and(|c| !c.auto_commit);
            let ddl = db::is_ddl(&rs.sql);
            if let Some(rt) = self.db.rt.get_mut(name) {
                if ddl {
                    // DDL commits implicitly (Oracle, MySQL).
                    rt.uncommitted = 0;
                } else if manual {
                    rt.uncommitted += 1;
                }
            }
            // Objects may have changed: refresh names for the navigator / completion.
            if ddl {
                self.refresh_objects(name);
            }
        }
        if self.db.pending == Some(id) {
            self.db.pending = None;
            let failed = result.is_err();
            let changed = result.as_ref().ok().filter(|rs| db::is_write(&rs.sql) && !db::is_ddl(&rs.sql)).map(|rs| (rs.sql.clone(), rs.affected));
            self.db.result = Some(result);
            if failed {
                self.db.script.clear();
            } else if let Some(next) = self.db.script.pop_front() {
                match self.db_run(&next) {
                    Ok(id) => self.db.pending = Some(id),
                    Err(e) => self.db.result = Some(Err(e)),
                }
            } else if let Some((sql, n)) = changed
                && self.db.config(name).is_some_and(|c| !c.auto_commit)
                && self.db.tx_prompt.is_none()
            {
                // Done: "3 rows updated. Commit?"
                let verb = sql.split_whitespace().next().unwrap_or("").to_ascii_uppercase();
                let what = match n {
                    Some(1) => format!("{verb}: 1 row affected."),
                    Some(n) => format!("{verb}: {n} rows affected."),
                    None => format!("{verb} done."),
                };
                self.db.tx_prompt = Some(TxPrompt { conn: name.to_string(), what, then: None });
            }
        }
    }

    /// Ask the session for the object names again (after DDL, a compile):
    /// the navigator and completion follow.
    fn refresh_objects(&mut self, name: &str) {
        let id = self.db.take_id();
        if let Some(rt) = self.db.rt.get(name) {
            rt.session.send(Req::Objects { id });
        }
    }

    fn db_reply(&mut self, name: &str, r: Reply) {
        // What an agent waiting for this request gets (`db_*` tools).
        if let Some((id, j)) = reply_json(&r) {
            self.db.replies.insert(id, j);
        }
        let active = self.db.active() == Some(name);
        match r {            Reply::Connected { ms } => {
                let ids = (self.db.take_id(), self.db.take_id(), self.db.take_id());
                if let Some(rt) = self.db.rt.get_mut(name) {
                    rt.state = ConnState::Connected { ms };
                    rt.session.tables(ids.0);
                    rt.session.routines(ids.1);
                    rt.session.send(Req::Objects { id: ids.2 });
                }
            }
            Reply::Failed(e) => {
                if let Some(rt) = self.db.rt.get_mut(name) {
                    rt.state = ConnState::Failed(e.clone());
                }
                if active {
                    self.db.replies.insert(0, serde_json::json!({ "error": e }));
                }
            }
            Reply::Result { id, result } => self.db_result_reply(name, id, result),
            Reply::Tables { result, .. } => {
                if let Some(rt) = self.db.rt.get_mut(name) {
                    rt.tables = Some(result);
                }
            }
            Reply::Routines { result, .. } => {
                if let Some(rt) = self.db.rt.get_mut(name) {
                    rt.routines = Some(result);
                }
            }
            Reply::Objects { result, .. } => {
                let file = self.host.project_root().map(|p| cache_file(&p, name));
                if let Some(rt) = self.db.rt.get_mut(name) {
                    // Keep the cached list when a refresh fails.
                    if result.is_ok() || rt.objects.is_none() {
                        rt.objects = Some(result);
                    }
                    if let Some(f) = file {
                        save_cache(&f, rt);
                    }
                }
            }
            Reply::Source { id, routine, result } => {
                let goto = self.db.open_source.remove(&id);
                let open = goto.is_some();
                let j = match &result {
                    Ok(text) => {
                        let path = if open { self.db_open_source(name, &routine, text) } else { self.db_source_path(name, &routine).ok().map(|p| p.display().to_string()) };
                        if let Some(g) = &goto {
                            self.refs_goto(g);
                        }
                        if self.sql.simulate_after == Some(id) {
                            self.sql.simulate_after = None;
                            if let Some(p) = &path {
                                self.sql_open_simulate(std::path::Path::new(p));
                            }
                        }
                        serde_json::json!({ "name": routine.name, "kind": routine.kind, "path": path, "source": text })
                    }
                    Err(e) => {
                        if open {
                            self.host.set_status(&e.clone());
                        }
                        serde_json::json!({ "error": e })
                    }
                };
                self.db.replies.insert(id, j);
            }
            Reply::Columns { table, result, .. } => {
                let file = self.host.project_root().map(|p| cache_file(&p, name));
                if let Some(rt) = self.db.rt.get_mut(name) {
                    let key = table.name.to_ascii_uppercase();
                    rt.loading.remove(&key);
                    if let Ok(c) = result {
                        rt.columns.insert(key, c);
                        if let Some(f) = file {
                            save_cache(&f, rt);
                        }
                    }
                }
            }
            Reply::TxEnded { id: _, commit, result } => {
                match result {
                    Ok(()) => {
                        if let Some(rt) = self.db.rt.get_mut(name) {
                            rt.uncommitted = 0;
                        }
                        self.host.set_status(&format!("{name}: {}", if commit { "committed" } else { "rolled back" }));
                    }
                    Err(e) => self.host.set_status(&format!("{name}: {e}")),
                }
            }
            Reply::Explained { id, sql, result } => {
                self.db.plan = Some((sql, result));
                self.db.tab = ResultTab::Plan;
                if self.db.pending == Some(id) {
                    self.db.pending = None;
                }
            }
            Reply::Measured { id, sql: _, result } => {
                if let Ok(m) = &result {
                    self.db.result = Some(Ok(m.result.clone()));
                }
                self.db.measured = Some(result);
                self.db.tab = ResultTab::Stats;
                if self.db.pending == Some(id) {
                    self.db.pending = None;
                }
            }
            Reply::TableDetails { id: _, table, result } => {
                if let Ok(d) = result {
                    if let Some(rt) = self.db.rt.get_mut(name) {
                        let key = table.to_ascii_uppercase();
                        rt.loading.remove(&key);
                        rt.columns.insert(key.clone(), d.columns.clone());
                        rt.details.insert(key, d.clone());
                    }
                    self.er_details(name, &d);
                } else if let Some(rt) = self.db.rt.get_mut(name) {
                    rt.loading.remove(&table.to_ascii_uppercase());
                }
            }
            Reply::SchemaFks { result, .. } => {
                if let Ok(f) = result {
                    self.er_schema_fks(name, &f);
                }
            }
            Reply::Dependencies { id: _, name: obj, kind: _, result } => {
                self.refs_deps(name, &obj, result);
            }
            r @ (Reply::Progress { .. } | Reply::Exported { .. } | Reply::Imported { .. } | Reply::BackedUp { .. } | Reply::Restored { .. } | Reply::ScriptRestored { .. }) => self.transfer_reply(name, r),
            Reply::Found { id: _, word, result } => {
                self.refs_found(name, &word, result);
            }
            Reply::Compiled { id, name: unit, kind: _, result } => {
                let file = self.db.compile_for.remove(&id).flatten();
                self.db_show_compile(&unit, file, result);
                if self.db.pending == Some(id) {
                    self.db.pending = None;
                }
                self.refresh_objects(name);
            }

        }
    }

    // ---------------------------------------------------------------- UI

    /// The connection form, the JSON editor and the value viewer: windows over
    /// the whole app, opened from the Database navigator or a result grid.
    pub(super) fn db_dialogs(&mut self, ctx: &egui::Context) {
        self.db_form_window(ctx);
        self.db_json_window(ctx);
        self.db_viewer_window(ctx);
        self.db_folder_dialog(ctx);
        self.transfer_report_window(ctx);
    }

    /// Open the connections as JSON (the other view of the connection form).
    pub(super) fn db_edit_json(&mut self) {
        let text = serde_json::to_string_pretty(&self.db.conns.iter().map(ConnConfig::to_secret_json).collect::<Vec<_>>()).unwrap_or_default();
        self.db.json_edit = Some((text, None));
    }

    /// Max rows and the transaction of `conn`, in the results header.
    pub(super) fn db_results_header(&mut self, ui: &mut egui::Ui, conn: &str) {
        let pal = palette();
        ui.label(RichText::new("max rows").small().color(pal.muted));
        let mut mr = self.db.max_rows.to_string();
        if ui.add(egui::TextEdit::singleline(&mut mr).desired_width(64.0)).changed() {
            self.db.max_rows = mr.parse().unwrap_or(500).clamp(1, 1_000_000);
        }
        let Some(c) = self.db.config(conn).cloned() else { return };
        let n = self.db.rt.get(&c.name).map(|r| r.uncommitted).unwrap_or(0);
        if n > 0 {
            chrome::icon_label(ui, Icon::Dot, pal.attention, RichText::new(format!("{n} uncommitted")).color(pal.attention)).on_hover_text("Changes in the open transaction of this connection");
            if ui.button(RichText::new("Commit").color(pal.ok)).clicked() {
                self.db_tx_end(&c.name, true);
            }
            if ui.button("Rollback").clicked() {
                self.db_tx_end(&c.name, false);
            }
        } else {
            ui.label(RichText::new(if c.auto_commit { "auto-commit" } else { "manual commit" }).small().color(pal.muted))
                .on_hover_text(if c.auto_commit { "Each statement is committed at once" } else { "Changes wait for Commit / Rollback" });
        }
    }

    fn db_json_window(&mut self, ctx: &egui::Context) {
        let Some((text, err)) = &mut self.db.json_edit else { return };
        let pal = palette();
        let outcome = crate::dialog::show(
            ctx,
            "db-json",
            "Database Connections (JSON)",
            crate::dialog::Size::Large,
            &[("Cancel", crate::dialog::Role::Normal), ("Apply", crate::dialog::Role::Primary)],
            &[true, true],
            |_| {},
            |ui| {
                ui.label(RichText::new("One object per connection: name, type (mysql | postgres | oracle | sqlserver), host, port, database, user, password, readOnly. Saved encrypted.").small().color(pal.muted));
                if let Some(e) = err.as_ref() {
                    ui.label(RichText::new(e.as_str()).color(pal.danger));
                }
                egui::ScrollArea::vertical().show(ui, |ui| {
                    ui.add(egui::TextEdit::multiline(text).code_editor().desired_width(f32::INFINITY).desired_rows(24));
                });
            },
        );
        match outcome {
            crate::dialog::Outcome::Clicked(1) => {
                let parsed: Result<Vec<ConnConfig>, String> = serde_json::from_str::<serde_json::Value>(text)
                    .map_err(|e| e.to_string())
                    .and_then(|v| v.as_array().cloned().ok_or_else(|| "expected a JSON array of connections".to_string()))
                    .and_then(|a| a.iter().enumerate().map(|(i, c)| ConnConfig::from_json(c).ok_or(format!("entry {i}: needs name and a known type"))).collect());
                match parsed {
                    Ok(conns) => {
                        self.db.conns = conns;
                        self.db.json_edit = None;
                        if let Err(e) = self.db_save() {
                            self.host_log(format!("[db] {e}"));
                        }
                    }
                    Err(e) => *err = Some(e),
                }
            }
            crate::dialog::Outcome::Clicked(0) | crate::dialog::Outcome::Closed => self.db.json_edit = None,
            _ => {}
        }
    }

    fn db_run_console(&mut self) {
        if matches!(self.db.state(), ConnState::Disconnected | ConnState::Failed(_)) {
            let i = self.db.selected;
            self.db_connect(i);
        }
        // Redis: one command per line (no `;`).
        let redis = self.db.config(self.db.active().unwrap_or("")).is_some_and(|c| c.kind == Kind::Redis);
        let mongo = self.db.config(self.db.active().unwrap_or("")).is_some_and(|c| c.kind == Kind::MongoDb);
        let stmt = if mongo {
            // A block (blank lines around it): commands may span lines.
            let upto = self.db.sql.char_indices().nth(self.db.cursor).map(|(i, _)| i).unwrap_or(self.db.sql.len());
            let start = self.db.sql[..upto].rfind("\n\n").map(|i| i + 2).unwrap_or(0);
            let end = self.db.sql[upto..].find("\n\n").map(|i| upto + i).unwrap_or(self.db.sql.len());
            self.db.sql[start..end].trim().to_string()
        } else if redis {
            let upto = self.db.sql.char_indices().nth(self.db.cursor).map(|(i, _)| i).unwrap_or(self.db.sql.len());
            let start = self.db.sql[..upto].rfind('\n').map(|i| i + 1).unwrap_or(0);
            let end = self.db.sql[upto..].find('\n').map(|i| upto + i).unwrap_or(self.db.sql.len());
            self.db.sql[start..end].trim().to_string()
        } else {
            db::statement_at(&self.db.sql, self.db.cursor)
        };
        if stmt.trim().is_empty() {
            return;
        }
        // Connecting: queued — the session thread runs it after the connect.
        self.db_run_user(&stmt, vec![]);
    }

    /// Explain (plan only) or Measure (run + counters) a statement on the
    /// selected connection.
    pub(super) fn db_analyse(&mut self, sql: &str, measure: bool) {
        if sql.trim().is_empty() {
            return;
        }
        if matches!(self.db.state(), ConnState::Disconnected | ConnState::Failed(_)) {
            let i = self.db.selected;
            self.db_connect(i);
        }
        let id = self.db.take_id();
        let max_rows = self.db.max_rows;
        let Some(s) = self.db.session() else { return };
        if measure {
            if self.db.cur().is_some_and(|r| r.session.read_only()) && db::is_write(sql) {
                self.db.result = Some(Err("this connection is read-only".into()));
                return;
            }
            s.send(Req::Measure { id, sql: sql.to_string(), max_rows });
        } else {
            s.send(Req::Explain { id, sql: sql.to_string() });
        }
        self.db.pending = Some(id);
    }

    /// Commit / roll back the open transaction of a connection.
    pub(super) fn db_tx_end(&mut self, name: &str, commit: bool) -> Option<u64> {
        let id = self.db.take_id();
        let rt = self.db.rt.get(name)?;
        rt.session.send(if commit { Req::Commit { id } } else { Req::Rollback { id } });
        Some(id)
    }

    /// Recompile a stored unit; its errors go to the Problems tab and (when
    /// the source file is open) to the editor gutter.
    pub(super) fn db_compile(&mut self, conn: &str, name: &str, kind: &str, file: Option<PathBuf>) -> Option<u64> {
        self.db_open(conn);
        let id = self.db.take_id();
        self.db.compile_for.insert(id, file);
        let rt = self.db.rt.get(conn)?;
        rt.session.send(Req::Compile { id, name: name.to_string(), kind: kind.to_string() });
        self.host.set_status(&format!("Compiling {name} …"));
        Some(id)
    }

    /// Show compile results: status, Problems tab, gutter marks.
    pub(super) fn db_show_compile(&mut self, unit: &str, file: Option<PathBuf>, result: Result<Vec<db::CompileError>, String>) {
        match result {
            Err(e) => {
                self.host.set_status(&format!("{unit}: {e}"));
                self.db.problems_list = vec![(unit.to_string(), 0, e)];
                self.db.tab = ResultTab::Problems;
            }
            Ok(errs) if errs.is_empty() => {
                self.host.set_status(&format!("{unit} compiled"));
                self.db.problems_list.clear();
                if let Some(f) = &file {
                    self.db.problems.remove(f);
                }
            }
            Ok(errs) => {
                self.host.set_status(&format!("{unit}: {} compile error(s)", errs.len()));
                self.db.problems_list = errs.iter().map(|e| (format!("{} {unit}", e.part), e.line, format!("col {}: {}", e.col, e.text))).collect();
                self.db.tab = ResultTab::Problems;
                if let Some(f) = file {
                    // Unit lines → file lines: find where each part starts in the file.
                    let text = std::fs::read_to_string(&f).unwrap_or_default();
                    let marks = errs.iter().map(|e| (unit_line_in_file(&text, &e.part, unit) + e.line.saturating_sub(1), format!("{} line {}: {}", e.part, e.line, e.text))).collect();
                    self.db.problems.insert(f, marks);
                }
                self.show_db_results();
            }
        }
    }

    /// Ask the session for a routine's source; `open`: show it in the editor.
    pub(super) fn db_request_source(&mut self, conn: &str, r: RoutineInfo, open: bool) -> u64 {
        self.db_open(conn);
        let id = self.db.take_id();
        if open {
            self.db.open_source.insert(id, super::refs::Goto::None);
            self.host.set_status(&format!("Loading {} …", r.name));
        }
        if let Some(rt) = self.db.rt.get(conn) {
            rt.session.source(id, r);
        }
        id
    }

    /// Where a routine's source is kept: `.kernway/db/<connection>/NAME.ext`
    /// (a package: `NAME.pks` spec, `NAME.pkb` body).
    pub(super) fn db_source_path(&self, conn: &str, r: &RoutineInfo) -> Result<PathBuf, String> {
        let root = self.host.project_root().ok_or("no project open")?;
        let mysql = self.db.config(conn).is_some_and(|c| c.kind == Kind::MySql);
        let ext = match (mysql, r.kind.as_str()) {
            (true, _) => "sql",
            (_, "package") => "pck",
            (_, "package spec") => "pks",
            (_, "package body") => "pkb",
            (_, "function") => "fnc",
            (_, "trigger") => "trg",
            (_, "view") => "vw",
            _ => "prc",
        };
        let safe = |s: &str| s.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') { c } else { '_' }).collect::<String>();
        Ok(root.join(".kernway").join("db").join(safe(conn)).join(format!("{}.{ext}", safe(&r.name))))
    }

    /// Write the source file and open it (its connection remembered).
    fn db_open_source(&mut self, conn: &str, r: &RoutineInfo, text: &str) -> Option<String> {
        let path = match self.db_source_path(conn, r) {
            Ok(p) => p,
            Err(e) => {
                self.host.set_status(&e);
                return None;
            }
        };
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
            if let Some(db_dir) = dir.parent() {
                let ig = db_dir.join(".gitignore");
                if !ig.exists() {
                    let _ = std::fs::write(ig, "# Sources fetched from databases by kernway studio (copies; not project files).\n*\n");
                }
            }
        }
        let canon = |p: &std::path::Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
        // An open, edited tab of this file is not overwritten.
        let open = self.tab_of(&canon(&path));
        let dirty = open.is_some_and(|t| self.host.tab_dirty(t) == Some(true));
        if !dirty
            && std::fs::read_to_string(&path).ok().as_deref() != Some(text)
            && let Err(e) = std::fs::write(&path, text)
        {
            self.host.set_status(&format!("{}: {e}", path.display()));
            return None;
        }
        let path = canon(&path);
        self.sql_conn.insert(path.clone(), conn.to_string());
        if let Some(i) = open {
            if !dirty {
                // The file changed on disk: its tab follows.
                self.host.reload_open_files();
            }
            self.host.focus_tab(i);
        } else {
            self.host.open_file(&path);
        }
        self.host.set_status(&format!("{} — {} (from {conn})", r.name, r.kind));
        Some(path.display().to_string())
    }

    pub(super) fn db_result_view(&mut self, ui: &mut egui::Ui) {
        let pal = palette();
        // Tabs: what the last action produced.
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            // Plan / Measure / Problems / Usages are SQL tools.
            let sql = self.db.config(self.db.active().unwrap_or("")).is_none_or(|c| c.kind.is_sql());
            if !sql {
                self.db.tab = ResultTab::Rows;
                return;
            }
            let tabs = [
                (ResultTab::Rows, "Rows".to_string()),
                (ResultTab::Plan, "Plan".to_string()),
                (ResultTab::Stats, "Measure".to_string()),
                (ResultTab::Problems, if self.db.problems_list.is_empty() { "Problems".to_string() } else { format!("Problems ({})", self.db.problems_list.len()) }),
                (ResultTab::Usages, "Usages".to_string()),
            ];
            for (t, l) in tabs {
                if ui.selectable_label(self.db.tab == t, l).clicked() {
                    self.db.tab = t;
                }
            }
        });
        match self.db.tab {
            ResultTab::Rows => {}
            ResultTab::Plan => return self.db_plan_view(ui),
            ResultTab::Stats => return self.db_stats_view(ui),
            ResultTab::Problems => return self.db_problems_view(ui),
            ResultTab::Usages => return self.refs_view(ui),
        }
        if self.db.pending.is_some() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Running…");
            });
            return;
        }
        let Some(result) = &self.db.result else {
            ui.weak("Results appear here.");
            return;
        };
        let rs = match result {
            Err(e) => {
                ui.label(RichText::new(e).monospace().color(pal.danger));
                return;
            }
            Ok(rs) => rs,
        };
        if let Some(n) = rs.affected {
            ui.label(RichText::new(format!("{n} row(s) affected · {} ms", rs.time_ms)).color(pal.ok));
            return;
        }
        let mut fetch_all = false;
        let mut export_all = false;
        let mut export: Option<(crate::db::export::Format, bool)> = None;
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(format!("{} row(s){} · {} ms", rs.rows.len(), if rs.truncated { " — more rows not fetched" } else { "" }, rs.time_ms))
                    .small()
                    .color(if rs.truncated { pal.attention } else { pal.muted }),
            );
            if rs.truncated && ui.small_button("Fetch all").on_hover_text("Run again without the row limit (up to 1,000,000)").clicked() {
                fetch_all = true;
            }
            // A drawn chevron marks the drop-down (not "▾" from a font).
            ui.menu_button((RichText::new("Export").small(), chrome::atom(Icon::ChevronDown, None, 10.0)), |ui| {
                use crate::menu_items::{text_item, text_row};
                if text_row(ui, "All Rows of the Query to a File…", true).on_hover_text("Run the query again and write every row (no row limit): CSV, JSON, XML + XSD, SQL…").clicked() {
                    export_all = true;
                    ui.close();
                }
                ui.separator();
                ui.label(RichText::new("The rows shown:").small().color(pal.muted));
                // One row per action, as in every menu: save as…, then copy as….
                for f in crate::db::export::Format::ALL {
                    if text_row(ui, &format!("{}…", f.label()), true).on_hover_text("Save to a file").clicked() {
                        export = Some((f, false));
                        ui.close();
                    }
                }
                ui.separator();
                for f in crate::db::export::Format::ALL {
                    if text_item(ui, &format!("Copy as {}", f.label()), true) {
                        export = Some((f, true));
                        ui.close();
                    }
                }
            });
            ui.label(RichText::new("double-click a cell to view it").small().color(pal.muted));
        });
        // Column widths from the header and the first rows.
        let char_w = 7.6;
        let widths: Vec<f32> = rs
            .columns
            .iter()
            .enumerate()
            .map(|(c, h)| {
                let longest = rs.rows.iter().take(200).map(|r| r[c].as_deref().map(|v| v.chars().count()).unwrap_or(4)).max().unwrap_or(0).max(h.chars().count());
                (longest as f32 * char_w + 16.0).clamp(48.0, 360.0)
            })
            .collect();
        let row_h = 20.0;
        let mono = egui::FontId::monospace(12.5);
        let mut open_viewer: Option<(String, String)> = None;
        let mut grid_act: Option<GridAct> = None;
        let mut filter_sql: Option<String> = None;
        // Numbers right-aligned, everything else left-aligned (like IntelliJ's grid).
        let numeric: Vec<bool> = (0..rs.columns.len())
            .map(|c| {
                let mut vals = rs.rows.iter().take(200).filter_map(|r| r[c].as_deref()).peekable();
                vals.peek().is_some() && vals.all(|v| v.parse::<f64>().is_ok())
            })
            .collect();
        let cell = |ui: &mut egui::Ui, w: f32, text: RichText, right: bool| {
            let layout = if right { egui::Layout::right_to_left(egui::Align::Center) } else { egui::Layout::left_to_right(egui::Align::Center) };
            ui.allocate_ui_with_layout(egui::vec2(w, row_h), layout, |ui| {
                ui.set_min_size(egui::vec2(w, row_h));
                ui.add_space(6.0);
                ui.add(egui::Label::new(text).truncate())
            })
            .inner
        };
        egui::ScrollArea::horizontal().id_salt("db-grid-h").auto_shrink([false, false]).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                for (c, (h, w)) in rs.columns.iter().zip(&widths).enumerate() {
                    cell(ui, *w, RichText::new(h).strong().font(mono.clone()), numeric[c]);
                }
            });
            ui.separator();
            egui::ScrollArea::vertical().id_salt("db-grid-v").auto_shrink([false, false]).show_rows(ui, row_h, rs.rows.len(), |ui, range| {
                for r in range {
                    let row = &rs.rows[r];
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 0.0;
                        for (c, (v, w)) in row.iter().zip(&widths).enumerate() {
                            let text = match v {
                                Some(s) => RichText::new(s).font(mono.clone()),
                                None => RichText::new("NULL").font(mono.clone()).italics().color(pal.muted),
                            };
                            let resp = cell(ui, *w, text, numeric[c]).interact(egui::Sense::click());
                            if resp.double_clicked() {
                                open_viewer = Some((rs.columns[c].clone(), v.clone().unwrap_or_else(|| "NULL".into())));
                            }
                            resp.context_menu(|ui| {
                                let mut pick = |a: GridAct, ui: &mut egui::Ui| {
                                    grid_act = Some(a);
                                    ui.close();
                                };
                                if crate::icons::menu_item(ui, crate::icons::Glyph::Copy, "Copy Value", true).clicked() {
                                    pick(GridAct::Copy(v.clone().unwrap_or_else(|| "NULL".into())), ui);
                                }
                                if crate::menu_items::text_row(ui, "Copy Row", true).on_hover_text("Tab-separated").clicked() {
                                    pick(GridAct::Copy(row.iter().map(|x| x.clone().unwrap_or_else(|| "NULL".into())).collect::<Vec<_>>().join("\t")), ui);
                                }
                                if crate::menu_items::text_row(ui, "Copy Row as INSERT", true).clicked() {
                                    pick(GridAct::Insert(r), ui);
                                }
                                if crate::menu_items::text_row(ui, "Copy Column Name", true).clicked() {
                                    pick(GridAct::Copy(rs.columns[c].clone()), ui);
                                }
                                ui.separator();
                                if crate::menu_items::text_row(ui, "View Value…", true).clicked() {
                                    pick(GridAct::View(rs.columns[c].clone(), v.clone().unwrap_or_else(|| "NULL".into())), ui);
                                }
                                if crate::menu_items::text_row(ui, "Filter by This Value", true).on_hover_text("Run the query again with WHERE column = value").clicked() {
                                    pick(GridAct::Filter(rs.columns[c].clone(), v.clone()), ui);
                                }
                            });
                            resp.on_hover_text(v.as_deref().map(|s| s.chars().take(500).collect::<String>()).unwrap_or_else(|| "NULL".into()));
                        }
                    });
                }
            });
        });
        let (sql, table) = (rs.sql.clone(), guess_table(&rs.sql));
        match grid_act {
            Some(GridAct::Copy(t)) => ui.ctx().copy_text(t),
            Some(GridAct::Insert(r)) => {
                let one = ResultSet { columns: rs.columns.clone(), col_types: rs.col_types.clone(), rows: vec![rs.rows[r].clone()], ..Default::default() };
                ui.ctx().copy_text(crate::db::export::export(&one, crate::db::export::Format::SqlInsert, if table.is_empty() { "t" } else { &table }));
            }
            Some(GridAct::View(c, v)) => open_viewer = Some((c, v)),
            Some(GridAct::Filter(c, v)) => {
                let cond = match &v {
                    None => format!("{c} IS NULL"),
                    Some(x) if x.parse::<f64>().is_ok() => format!("{c} = {x}"),
                    Some(x) => format!("{c} = '{}'", x.replace('\'', "''")),
                };
                let base = sql.trim().trim_end_matches(';');
                let up = base.to_ascii_uppercase();
                let new = if up.contains(" WHERE ") { format!("SELECT * FROM ({base}) q WHERE {cond}") } else { format!("{base} WHERE {cond}") };
                self.db.sql = format!("{new};");
                self.db.cursor = 0;
                filter_sql = Some(new);
            }
            None => {}
        }
        let rendered = export.map(|(f, copy)| (f, copy, crate::db::export::export(rs, f, &table)));
        if let Some(v) = open_viewer {
            self.db.viewer = Some(v);
        }
        if let Some(q) = filter_sql {
            self.db_run_user(&q, vec![]);
        }
        if export_all
            && let Some(conn) = self.db.active().map(str::to_string)
        {
            self.transfer_query_form(&conn, &sql, if table.is_empty() { "query" } else { &table });
        }
        if fetch_all {
            self.db.max_rows = 1_000_000;
            self.db.sql = format!("{};", sql.trim_end_matches(';'));
            self.db.cursor = 0;
            self.db_run_console();
        }
        if let Some((f, copy, text)) = rendered {
            if copy {
                ui.ctx().copy_text(text);
                self.host.set_status(&format!("Copied {} as {}", if table.is_empty() { "the result" } else { &table }, f.label()));
            } else if let Some(path) = rfd::FileDialog::new().set_file_name(format!("{}.{}", if table.is_empty() { "result" } else { &table }, f.extension())).save_file() {
                match std::fs::write(&path, text) {
                    Ok(()) => self.host_log(format!("[db] exported {} to {}", f.label(), path.display())),
                    Err(e) => self.host_log(format!("[db] export failed: {e}")),
                }
            }
        }
    }

    fn db_plan_view(&mut self, ui: &mut egui::Ui) {
        let pal = palette();
        if self.db.pending.is_some() {
            ui.spinner();
            return;
        }
        let Some((sql, plan)) = &self.db.plan else {
            ui.weak("Explain (toolbar, or right-click in a SQL editor) shows how the database would run a statement — without running it.");
            return;
        };
        ui.label(RichText::new(sql.split_whitespace().collect::<Vec<_>>().join(" ")).monospace().small().color(pal.muted));
        match plan {
            Err(e) => {
                ui.label(RichText::new(e).monospace().color(pal.danger));
            }
            Ok(p) => {
                for h in &p.hints {
                    chrome::icon_label(ui, Icon::Lightbulb, pal.attention, RichText::new(h).color(pal.attention));
                }
                egui::ScrollArea::both().id_salt("db-plan").auto_shrink([false, false]).show(ui, |ui| {
                    ui.add(egui::Label::new(RichText::new(&p.text).monospace().size(12.0)).selectable(true).extend());
                });
            }
        }
    }

    fn db_stats_view(&mut self, ui: &mut egui::Ui) {
        let pal = palette();
        if self.db.pending.is_some() {
            ui.spinner();
            return;
        }
        let Some(m) = &self.db.measured else {
            ui.weak("Measure runs the statement and reports its time, rows and the server's counters (reads, sorts, temporary tables…).");
            return;
        };
        match m {
            Err(e) => {
                ui.label(RichText::new(e).monospace().color(pal.danger));
            }
            Ok(m) => {
                let rows = match m.result.affected {
                    Some(n) => format!("{n} row(s) affected"),
                    None => format!("{} row(s){}", m.result.rows.len(), if m.result.truncated { "+" } else { "" }),
                };
                chrome::icon_label(ui, Icon::Timer, ui.visuals().text_color(), RichText::new(format!("{:.1} ms · {rows}", m.elapsed_ms)).strong());
                if let Some(n) = &m.note {
                    ui.label(RichText::new(n).small().color(pal.muted));
                }
                egui::Grid::new("db-stats").striped(true).num_columns(2).show(ui, |ui| {
                    for (k, v) in &m.stats {
                        ui.label(RichText::new(k).monospace());
                        ui.label(RichText::new(if v.fract() == 0.0 { format!("{}", *v as i64) } else { format!("{v:.2}") }).monospace());
                        ui.end_row();
                    }
                });
                if m.result.affected.is_none() && !m.result.rows.is_empty() && ui.small_button("Show rows").clicked() {
                    self.db.tab = ResultTab::Rows;
                }
            }
        }
    }

    fn db_problems_view(&mut self, ui: &mut egui::Ui) {
        let pal = palette();
        if self.db.problems_list.is_empty() {
            ui.weak("No problems. Compile errors of packages / procedures appear here and in the editor's gutter.");
            return;
        }
        egui::ScrollArea::vertical().id_salt("db-problems").show(ui, |ui| {
            for (unit, line, text) in &self.db.problems_list {
                ui.horizontal(|ui| {
                    chrome::icon(ui, Icon::Error, pal.danger, 14.0, "error");
                    ui.label(RichText::new(unit).strong());
                    if *line > 0 {
                        ui.label(RichText::new(format!("line {line}")).color(pal.muted));
                    }
                    ui.label(RichText::new(text).monospace());
                });
            }
        });
    }

    pub(super) fn db_open_viewer(&mut self, column: String, value: String) {
        self.db.viewer = Some((column, value));
    }

    /// Automation: write or return an export.
    pub(super) fn db_export_result(&self, rs: &ResultSet, f: crate::db::export::Format, path: Option<&str>, table: &str) -> Result<serde_json::Value, String> {
        let text = crate::db::export::export(rs, f, if table.is_empty() { "exported" } else { table });
        match path {
            Some(p) => {
                let full = self.host.project_root().map(|pr| pr.join(p)).unwrap_or_else(|| p.into());
                if let Some(d) = full.parent() {
                    let _ = std::fs::create_dir_all(d);
                }
                std::fs::write(&full, &text).map_err(|e| e.to_string())?;
                Ok(serde_json::json!({ "written": full, "format": f.label(), "rows": rs.rows.len(), "bytes": text.len() }))
            }
            None => Ok(serde_json::json!({ "format": f.label(), "rows": rs.rows.len(), "text": text.chars().take(100_000).collect::<String>() })),
        }
    }

    /// The value viewer: full text, pretty JSON / XML, hex for binary.
    fn db_viewer_window(&mut self, ctx: &egui::Context) {
        let Some((col, value)) = &self.db.viewer else { return };
        let pal = palette();
        let view = ValueView::of(value);
        let mut copy = false;
        let mut save = false;
        let outcome = crate::dialog::show(
            ctx,
            "db-viewer",
            &format!("{col} — {}", view.kind),
            crate::dialog::Size::Large,
            &[("Close", crate::dialog::Role::Primary)],
            &[true],
            |ui| {
                if ui.button("Copy").clicked() {
                    copy = true;
                }
                if ui.button("Save to file…").clicked() {
                    save = true;
                }
                ui.label(RichText::new(view.size.clone()).small().color(pal.muted));
            },
            |ui| {
                egui::ScrollArea::both().auto_shrink([false, false]).show(ui, |ui| {
                    ui.add(egui::Label::new(RichText::new(&view.shown).monospace()).selectable(true).extend());
                });
            },
        );
        if copy {
            ctx.copy_text(view.copy.clone());
        }
        if save
            && let Some(path) = rfd::FileDialog::new().set_file_name(format!("{col}.{}", view.ext)).save_file()
        {
            let r = match &view.bytes {
                Some(b) => std::fs::write(&path, b),
                None => std::fs::write(&path, &view.copy),
            };
            match r {
                Ok(()) => self.host_log(format!("[db] saved {col} to {}", path.display())),
                Err(e) => self.host_log(format!("[db] save failed: {e}")),
            }
        }
        if matches!(outcome, crate::dialog::Outcome::Clicked(_) | crate::dialog::Outcome::Closed) {
            self.db.viewer = None;
        }
    }

    /// An agent's query: shown in the console, its result in the grid.
    pub(super) fn db_show_agent_query(&mut self, sql: &str, id: u64) {
        self.db.sql = format!("{};", sql.trim().trim_end_matches(';'));
        if let Some(conn) = self.db.active().map(String::from) {
            self.sql_console_append(&conn, sql);
        }
        self.db.pending = Some(id);
        self.db.result = None;
        self.sql.results_open = true;
    }

    pub(super) fn db_open_form(&mut self, cfg: ConnConfig, original: Option<String>) {
        self.db.form = Some(Form { cfg, original, test: None, test_result: None, focused: false });
    }

    /// The New / Edit connection form (native dialog).
    fn db_form_window(&mut self, ctx: &egui::Context) {
        let mut folders: Vec<String> = self.db.conns.iter().map(|c| c.folder.clone()).filter(|f| !f.is_empty()).collect();
        folders.sort();
        folders.dedup();
        // The Remote Hosts a connection can go through (the ssh module's).
        let ssh_hosts = crate::module::services::ssh::names(self.host);
        let Some(form) = &mut self.db.form else { return };
        let pal = palette();
        let problems = form.cfg.problems();
        let bad = |k: &str| problems.iter().find(|(f, _)| *f == k).map(|(_, m)| m.clone());
        let mut test_clicked = false;
        let testing = form.test.is_some();
        let test_result = form.test_result.clone();
        let outcome = crate::dialog::show(
            ctx,
            "db-form",
            if form.original.is_some() { "Edit Database Connection" } else { "New Database Connection" },
            crate::dialog::Size::Medium,
            &[("Cancel", crate::dialog::Role::Normal), ("OK", crate::dialog::Role::Primary)],
            &[true, problems.is_empty()],
            |ui| {
                if ui.add_enabled(!testing && problems.is_empty(), egui::Button::new("Test connection")).clicked() {
                    test_clicked = true;
                }
                if testing {
                    ui.spinner();
                }
                match &test_result {
                    Some(Ok(ms)) => {
                        chrome::icon_label(ui, Icon::Check, pal.ok, RichText::new(format!("connected ({ms} ms)")).color(pal.ok));
                    }
                    Some(Err(e)) => {
                        chrome::icon_label(ui, Icon::Close, pal.danger, RichText::new("failed").color(pal.danger)).on_hover_text(e);
                    }
                    None => {}
                }
            },
            |ui| {
                {
                let c = &mut form.cfg;
                // One column of labels, one of fields: every field reaches the
                // dialog's right margin (as wide as the others, the form balanced
                // in the dialog whatever its size), each label on its field's first
                // line (an error under a field must not push its label down).
                const LABELS: f32 = 110.0;
                const GAP: f32 = 12.0;
                #[allow(non_snake_case)]
                let W = (ui.available_width() - LABELS - GAP).max(260.0);
                let label = |ui: &mut egui::Ui, text: &str| {
                    ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                        ui.add_space(3.0);
                        ui.label(text);
                    });
                };
                egui::Grid::new("db-form-grid").num_columns(2).min_col_width(LABELS).spacing([GAP, 10.0]).show(ui, |ui| {
                    label(ui, "Type");
                    let before = c.kind;
                    egui::ComboBox::from_id_salt("db-kind").selected_text(c.kind.label()).width(W).show_ui(ui, |ui| {
                        for k in Kind::ALL {
                            let label = match k.available() {
                                Ok(()) => k.label().to_string(),
                                Err(_) => format!("{} (coming)", k.label()),
                            };
                            ui.selectable_value(&mut c.kind, k, label);
                        }
                    });
                    if c.kind != before && c.port == before.default_port() {
                        c.port = c.kind.default_port();
                    }
                    ui.end_row();
                    let mut focus_next = !form.focused;
                    form.focused = true;
                    let mut field = |ui: &mut egui::Ui, name: &str, value: &mut String, hint: &str, err: Option<String>, password: bool| {
                        label(ui, name);
                        ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                            let mut te = egui::TextEdit::singleline(value).desired_width(W).hint_text(hint).password(password);
                            if err.is_some() {
                                te = te.background_color(pal.danger.gamma_multiply(0.12));
                            }
                            let r = ui.add(te);
                            if focus_next {
                                r.request_focus();
                                focus_next = false;
                            }
                            if let Some(e) = err {
                                ui.label(RichText::new(e).small().color(pal.danger));
                            }
                        });
                        ui.end_row();
                    };
                    field(ui, "Name", &mut c.name, "ABC-dev", bad("name"), false);
                    if c.kind == Kind::Sqlite {
                        // A file, no server: the path (and a picker).
                        field(ui, "File", &mut c.database, "~/data/app.db", bad("database"), false);
                        ui.label("");
                        if ui.button("Choose File…").clicked()
                            && let Some(p) = rfd::FileDialog::new().add_filter("SQLite", &["db", "sqlite", "sqlite3", "db3"]).pick_file()
                        {
                            c.database = p.display().to_string();
                        }
                        ui.end_row();
                    }
                    if c.kind != Kind::Sqlite {
                        field(ui, "Host", &mut c.host, "localhost", bad("host"), false);
                        let mut port = if c.port == 0 { String::new() } else { c.port.to_string() };
                        field(ui, "Port", &mut port, &c.kind.default_port().to_string(), bad("port"), false);
                        c.port = port.trim().parse().unwrap_or(0);
                        let db_hint = if c.kind == Kind::Oracle { "FREEPDB1" } else { "shop" };
                        let db_label = c.kind.database_label();
                        field(ui, db_label, &mut c.database, db_hint, bad("database"), false);
                        field(ui, "User", &mut c.user, "app", bad("user"), false);
                        field(ui, "Password", &mut c.password, "or ${env:DB_PASSWORD}", None, true);
                        // Through a Remote Host: host and port as that server sees them.
                        label(ui, "Through SSH");
                        let shown = if c.ssh.is_empty() { "— directly —".to_string() } else { c.ssh.clone() };
                        ui.add_enabled_ui(!ssh_hosts.is_empty() || !c.ssh.is_empty(), |ui| {
                            egui::ComboBox::from_id_salt("db-ssh").selected_text(shown).width(W).show_ui(ui, |ui| {
                                ui.selectable_value(&mut c.ssh, String::new(), "— directly —");
                                for h in &ssh_hosts {
                                    ui.selectable_value(&mut c.ssh, h.clone(), h);
                                }
                            });
                        })
                        .response
                        .on_disabled_hover_text("No Remote Hosts yet: add one in the Remote Hosts window");
                        ui.end_row();
                    }
                    // Two-part rows take exactly the fields' width: the text box
                    // fills what the combo box leaves.
                    let row_h = ui.spacing().interact_size.y;
                    label(ui, "Folder");
                    ui.allocate_ui_with_layout(egui::vec2(W, row_h), egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        // Nothing to pick yet: disabled, not an empty list.
                        ui.add_enabled_ui(!folders.is_empty(), |ui| {
                            egui::ComboBox::from_id_salt("db-folder").selected_text("").width(30.0).show_ui(ui, |ui| {
                                for f in &folders {
                                    if ui.selectable_label(c.folder == *f, f).clicked() {
                                        c.folder = f.clone();
                                    }
                                }
                            });
                        })
                        .response
                        .on_disabled_hover_text("No folders yet: type one");
                        ui.add_sized([ui.available_width(), row_h], egui::TextEdit::singleline(&mut c.folder).hint_text("customer, e.g. ABC"));
                    });
                    ui.end_row();
                    label(ui, "Environment");
                    ui.allocate_ui_with_layout(egui::vec2(W, row_h), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        let before = c.env.clone();
                        egui::ComboBox::from_id_salt("db-env").selected_text(if c.env.is_empty() { "—".to_string() } else { c.env.clone() }).width(140.0).show_ui(ui, |ui| {
                            ui.selectable_value(&mut c.env, String::new(), "—");
                            for e in db::ENVS {
                                let [r, g, b] = db::env_rgb(e);
                                let col = egui::Color32::from_rgb(r, g, b);
                                ui.selectable_value(&mut c.env, e.to_string(), (chrome::atom(Icon::Dot, Some(col), 10.0), RichText::new(e.to_string()).color(col)));
                            }
                        });
                        ui.add_sized([ui.available_width(), row_h], egui::TextEdit::singleline(&mut c.env).hint_text("or type"));
                        // Production: manual commit by default.
                        if c.env != before && db::is_prod(&c.env) {
                            c.auto_commit = false;
                        }
                    });
                    ui.end_row();
                    ui.label("");
                    ui.checkbox(&mut c.auto_commit, "Auto-commit (off: changes wait for Commit / Rollback)");
                    ui.end_row();
                    ui.label("");
                    ui.checkbox(&mut c.read_only, "Read-only (refuse INSERT / UPDATE / DELETE / DDL)");
                    ui.end_row();
                    if c.kind == Kind::SqlServer {
                        ui.label("");
                        ui.checkbox(&mut c.trust_cert, "Trust the server certificate (self-signed dev servers)");
                        ui.end_row();
                    }
                });
                if let Some(e) = bad("kind") {
                    ui.label(RichText::new(e).small().color(pal.danger));
                }
                ui.add_space(6.0);
                ui.label(RichText::new("Kept encrypted in .kernway/secrets.json with the project's master password.").small().color(pal.muted));
                }
            },
        );
        if test_clicked {
            form.test_result = None;
            let cfg = Self::with_ssh_login(self.host, form.cfg.clone());
            form.test = Some(Session::open(cfg, {
                let c = ctx.clone();
                move || c.request_repaint()
            }));
        }
        match outcome {
            crate::dialog::Outcome::Clicked(1) => {
                let Some(form) = self.db.form.take() else { return };
                let cfg = form.cfg;
                match form.original.and_then(|n| self.db.conns.iter().position(|c| c.name == n)) {
                    Some(i) => self.db.conns[i] = cfg.clone(),
                    None => self.db.conns.push(cfg.clone()),
                }
                if let Err(e) = self.db_save() {
                    self.host_log(format!("[db] cannot save connections: {e}"));
                }
                let i = self.db.conns.iter().position(|c| c.name == cfg.name).unwrap_or(0);
                self.db_connect(i);
            }
            crate::dialog::Outcome::Clicked(0) | crate::dialog::Outcome::Closed => self.db.form = None,
            _ => {}
        }
    }
}

/// The table of a `SELECT … FROM table` (for export file names and INSERTs).
pub(super) fn guess_table(sql: &str) -> String {
    let lower = sql.to_ascii_lowercase();
    lower
        .find(" from ")
        .map(|i| sql[i + 6..].trim_start())
        .and_then(|rest| rest.split(|c: char| c.is_whitespace() || c == ';' || c == ',' || c == ')').next())
        .map(|t| t.trim_matches('"').trim_matches('`').to_string())
        .unwrap_or_default()
}

/// How a cell value is shown in the viewer.
struct ValueView {
    kind: &'static str,
    shown: String,
    /// What Copy puts on the clipboard.
    copy: String,
    /// Raw bytes for binary values (Save writes these).
    bytes: Option<Vec<u8>>,
    ext: &'static str,
    size: String,
}

impl ValueView {
    fn of(v: &str) -> ValueView {
        let size = |n: usize| if n < 1024 { format!("{n} bytes") } else if n < 1 << 20 { format!("{:.1} KB", n as f64 / 1024.0) } else { format!("{:.1} MB", n as f64 / 1048576.0) };
        // PostgreSQL bytea in text form: \x0a1b…
        if let Some(hex) = v.strip_prefix("\\x").filter(|h| h.len() % 2 == 0 && h.bytes().all(|b| b.is_ascii_hexdigit())) {
            let bytes: Vec<u8> = (0..hex.len()).step_by(2).filter_map(|i| u8::from_str_radix(&hex[i..i + 2], 16).ok()).collect();
            return ValueView { kind: "binary", shown: hex_dump(&bytes), copy: v.to_string(), size: size(bytes.len()), bytes: Some(bytes), ext: "bin" };
        }
        let t = v.trim_start();
        if (t.starts_with('{') || t.starts_with('['))
            && let Ok(j) = serde_json::from_str::<serde_json::Value>(v)
        {
            let pretty = serde_json::to_string_pretty(&j).unwrap_or_else(|_| v.to_string());
            return ValueView { kind: "JSON", shown: pretty.clone(), copy: pretty, bytes: None, ext: "json", size: size(v.len()) };
        }
        if t.starts_with('<') && t.trim_end().ends_with('>') {
            let pretty = indent_xml(v);
            return ValueView { kind: "XML", shown: pretty.clone(), copy: pretty, bytes: None, ext: "xml", size: size(v.len()) };
        }
        if v.chars().any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t')) {
            let bytes = v.as_bytes().to_vec();
            return ValueView { kind: "binary", shown: hex_dump(&bytes), copy: v.to_string(), size: size(bytes.len()), bytes: Some(bytes), ext: "bin" };
        }
        ValueView { kind: "text", shown: v.to_string(), copy: v.to_string(), bytes: None, ext: "txt", size: format!("{} · {} characters", size(v.len()), v.chars().count()) }
    }
}

/// `offset  hex bytes  |ascii|`, 16 per line (first 64 KB).
fn hex_dump(b: &[u8]) -> String {
    let mut out = String::new();
    for (i, chunk) in b.chunks(16).take(4096).enumerate() {
        let hex: Vec<String> = chunk.iter().map(|x| format!("{x:02x}")).collect();
        let ascii: String = chunk.iter().map(|&x| if (0x20..0x7f).contains(&x) { x as char } else { '.' }).collect();
        out.push_str(&format!("{:08x}  {:<48}  |{ascii}|\n", i * 16, hex.join(" ")));
    }
    if b.len() > 65536 {
        out.push_str(&format!("… {} more bytes (Save to file to get everything)\n", b.len() - 65536));
    }
    out
}

/// Indent XML one level per element (display only).
fn indent_xml(s: &str) -> String {
    let mut out = String::new();
    let mut depth: usize = 0;
    for part in s.replace("><", ">\n<").lines() {
        let p = part.trim();
        if p.starts_with("</") {
            depth = depth.saturating_sub(1);
        }
        out.push_str(&"  ".repeat(depth));
        out.push_str(p);
        out.push('\n');
        if p.starts_with('<') && !p.starts_with("</") && !p.starts_with("<?") && !p.ends_with("/>") && !p.contains("</") {
            depth += 1;
        }
    }
    out
}

/// A results-grid cell's menu choice.
enum GridAct {
    Copy(String),
    Insert(usize),
    View(String, String),
    Filter(String, Option<String>),
}

/// The file line (1-based) where a unit part starts: `PACKAGE BODY x` /
/// `PACKAGE x` / `PROCEDURE x` …, so compile error lines can be placed.
pub(super) fn unit_line_in_file(text: &str, part: &str, name: &str) -> u32 {
    let want_body = part.eq_ignore_ascii_case("PACKAGE BODY");
    for (i, l) in text.lines().enumerate() {
        let u = l.to_ascii_uppercase();
        let u = u.trim_start();
        let u = u.strip_prefix("CREATE OR REPLACE ").or_else(|| u.strip_prefix("CREATE ")).unwrap_or(u);
        let u = u.strip_prefix("EDITIONABLE ").or_else(|| u.strip_prefix("NONEDITIONABLE ")).unwrap_or(u);
        let Some(rest) = u.strip_prefix(&part.to_ascii_uppercase()) else { continue };
        if !want_body && part.eq_ignore_ascii_case("PACKAGE") && rest.trim_start().starts_with("BODY") {
            continue;
        }
        let n = rest.trim_start().trim_start_matches('"');
        let n = n.rsplit_once('.').map(|(_, x)| x).unwrap_or(n);
        if n.trim_start_matches('"').to_ascii_uppercase().starts_with(&name.to_ascii_uppercase()) {
            return i as u32 + 1;
        }
    }
    1
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What an agent waiting for a request gets: the reply as JSON, the
    /// session's error as `{"error"}`, nothing for replies answered elsewhere.
    #[test]
    fn agents_get_each_reply_as_json() {
        let (id, j) = reply_json(&Reply::TxEnded { id: 7, commit: true, result: Ok(()) }).unwrap();
        assert_eq!((id, j), (7, serde_json::json!({ "done": "commit" })));
        let (_, j) = reply_json(&Reply::TxEnded { id: 8, commit: false, result: Err("ORA-01013".into()) }).unwrap();
        assert_eq!(j, serde_json::json!({ "error": "ORA-01013" }));
        let (id, j) = reply_json(&Reply::SchemaFks { id: 9, result: Ok(vec![]) }).unwrap();
        assert_eq!((id, j), (9, serde_json::json!({ "count": 0 })));
        // A routine's source is answered where it is written to a file.
        assert!(reply_json(&Reply::Connected { ms: 3 }).is_none());
    }
    #[test]
    fn viewer_kinds() {
        assert_eq!(ValueView::of("\\x48690a").bytes.as_deref(), Some(&b"Hi\n"[..]));
        assert_eq!(ValueView::of(r#"{"a":[1,2]}"#).kind, "JSON");
        assert_eq!(ValueView::of("<a><b>1</b></a>").shown, "<a>\n  <b>1</b>\n</a>\n");
        assert_eq!(ValueView::of("plain").kind, "text");
        assert_eq!(guess_table("SELECT * FROM customers WHERE id = 1"), "customers");
    }
}
