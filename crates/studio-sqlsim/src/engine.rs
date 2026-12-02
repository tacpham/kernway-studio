//! The stepping interpreter.
//!
//! Plain recursive Rust over the [`ast`](super::ast) tree, run on its own
//! thread: before every statement it asks [`Control`] whether to pause (a
//! breakpoint, a step), and while paused the control thread can inspect
//! frames and evaluate expressions through the same `Sim`. No continuation
//! machinery: the call stack *is* the program's call stack.
//!
//! # Reads run, writes are simulated
//! * `SELECT … INTO`, cursors, `FOR r IN (query)`: executed on the database
//!   (read-only), so the values are real;
//! * `INSERT` / `UPDATE` / `DELETE` / `MERGE`: **never executed**. An UPDATE
//!   or DELETE is previewed with a `SELECT` of the rows its WHERE matches (and
//!   the new values for UPDATE); an INSERT evaluates its VALUES; the result
//!   is reported as a [`Event::Write`] and `SQL%ROWCOUNT` is set from it;
//! * `seq.NEXTVAL` is simulated from the sequence's last number (the real
//!   sequence is not consumed); COMMIT / ROLLBACK are reported only;
//! * calls to procedures whose source is visible are stepped into; anything
//!   else (built-in packages, wrapped code) is reported and skipped.
//!
//! Expressions are evaluated locally when trivial ([`value::eval_local`]),
//! else by the database (`SELECT <expr> FROM dual`) with variables bound —
//! following PL/SQL's rule that inside SQL a table column wins over a
//! variable of the same name.

use super::access;
use super::ast::*;
use super::lex::{self, Dialect, Tok};
use super::parse::{self, split_top};
use super::value::{self, V};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;

// ------------------------------------------------------------------ database

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Rows {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<V>>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DbError {
    /// `ORA-01476`, MySQL error number as text, …
    pub code: Option<String>,
    pub message: String,
}

impl DbError {
    pub fn msg(m: impl Into<String>) -> Self {
        Self { code: None, message: m.into() }
    }
}

/// A stored program's source, for stepping into calls.
#[derive(Clone, Debug)]
pub struct Source {
    pub name: String,
    /// Where the editor shows it (a file in the project, or a cached copy).
    pub path: Option<PathBuf>,
    pub text: String,
}

/// What the simulator needs from a database. Implementations: Oracle and
/// MySQL over kernway's own drivers (`sqlsim::db`), and a scripted fake in tests.
pub trait SimDb {
    fn dialect(&self) -> Dialect;
    /// Run a read-only query. Placeholders are `:1`, `:2`, … in order.
    fn query(&mut self, sql: &str, binds: &[V], max_rows: usize) -> Result<Rows, DbError>;
    /// Column names of a table (empty when unknown).
    fn columns(&mut self, table: &str) -> Result<Vec<String>, DbError>;
    /// Source of a package body / procedure / function, if visible.
    fn source(&mut self, owner: Option<&str>, name: &str) -> Result<Option<Source>, DbError>;
    /// A package's specification (its types, constants, cursors), if visible.
    fn spec(&mut self, _name: &str) -> Result<Option<Source>, DbError> {
        Ok(None)
    }
    /// The value `NEXTVAL` would return first (the sequence is not touched).
    fn sequence_start(&mut self, _name: &str) -> Result<Option<i64>, DbError> {
        Ok(None)
    }
    /// Triggers that would fire on a write to `table`.
    fn triggers(&mut self, _table: &str) -> Result<Vec<String>, DbError> {
        Ok(vec![])
    }
}

// ------------------------------------------------------------------ control

/// How to continue after a pause.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resume {
    Continue,
    StepIn,
    StepOver,
    StepOut,
    Stop,
}

/// Something the user should see as it happens.
#[derive(Clone, Debug)]
pub enum Event {
    /// A statement read tables (executed).
    Read { at: Loc, tables: Vec<String>, sql: String, rows: Rows, count: usize, more: bool, stale: Vec<String> },
    /// A statement would write a table (NOT executed).
    Write { at: Loc, table: String, verb: Verb, sql: String, preview: String, rows: Rows, count: Option<usize>, note: String, reads: Vec<String>, triggers: Vec<String> },
    /// DBMS_OUTPUT / SELECT result sets / notes.
    Output { at: Option<Loc>, text: String },
    /// A statement or call that was not simulated.
    Skipped { at: Loc, what: String },
    Commit { at: Loc, writes: usize },
    Rollback { at: Loc, writes: usize },
}

/// A source position: which loaded source, which line (1-based).
#[derive(Clone, Debug, PartialEq)]
pub struct Loc {
    pub source: String,
    pub path: Option<PathBuf>,
    pub line: u32,
    /// `PKG.PROC` running there.
    pub frame: String,
}

/// A breakpoint at a location, as the debugger set it.
#[derive(Clone, Debug, PartialEq)]
pub enum Bp {
    No,
    Yes,
    /// Pause only when this condition is true.
    When(String),
    /// Logpoint: print the message (`{expr}` evaluated) and go on.
    Log(String),
}

/// The debugger side: decides pauses and receives events.
pub trait Control {
    /// The breakpoint at this location, if any.
    fn breakpoint(&mut self, loc: &Loc) -> Bp;
    /// Paused before the statement at the top frame's line. Block until the
    /// user resumes; `sim` may be inspected / evaluated meanwhile.
    fn pause(&mut self, reason: &str, sim: &mut Sim) -> Resume;
    fn event(&mut self, e: Event);
}

// ------------------------------------------------------------------ state

pub struct Loaded {
    pub name: String,
    pub path: Option<PathBuf>,
    pub text: String,
    pub units: Vec<Unit>,
}

#[derive(Clone, Debug)]
pub struct Var {
    pub name: String,
    pub ty: String,
    pub value: V,
    pub constant: bool,
}

#[derive(Clone, Debug, Default)]
pub struct OpenCur {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<V>>,
    pub pos: usize,
    pub found: Option<bool>,
}

#[derive(Clone, Debug)]
pub struct Cursor {
    pub name: String,
    pub params: Vec<Param>,
    pub query: String,
    pub open: Option<OpenCur>,
}

#[derive(Clone, Debug, Default)]
pub struct Scope {
    pub name: String,
    pub vars: Vec<Var>,
    pub cursors: Vec<Cursor>,
    pub exceptions: Vec<String>,
    /// Local (nested) subprograms declared here.
    pub subs: Vec<Sub>,
    /// MySQL DECLARE … HANDLER.
    pub handlers: Vec<Handler>,
    /// MySQL `label: BEGIN … END label`.
    pub label: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct SqlAttr {
    pub rowcount: Option<i64>,
    pub found: Option<bool>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Exc {
    /// Upper case: `NO_DATA_FOUND`, a user exception, `ORA-20001`, MySQL `NOT FOUND` / `SQLEXCEPTION`.
    pub name: String,
    pub code: i64,
    pub message: String,
}

pub enum Raise {
    Exc(Exc),
    /// Not catchable: the user stopped, or the simulator cannot go on.
    Stop(String),
}

impl From<Exc> for Raise {
    fn from(e: Exc) -> Self {
        Raise::Exc(e)
    }
}

type R<T> = Result<T, Raise>;

/// A call's result: the function value and the OUT / IN OUT parameter values.
type CallOut = (Option<V>, Vec<(String, V)>);

enum Flow {
    Next,
    Exit(Option<String>),
    Continue(Option<String>),
    Return(Option<V>),
}

pub struct Frame {
    pub name: String,
    pub src: Rc<Loaded>,
    pub unit: usize,
    pub line: u32,
    pub scopes: Vec<Scope>,
    pub sql: SqlAttr,
    /// The exception being handled (SQLCODE / SQLERRM / bare RAISE).
    pub err: Option<Exc>,
    /// Package whose globals this frame sees.
    pub package: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StepMode {
    Run,
    In,
    Over(usize),
    Out(usize),
}

/// What a finished run produced.
#[derive(Clone, Debug, Default)]
pub struct Outcome {
    pub returned: Option<V>,
    pub out_params: Vec<(String, V)>,
    /// Simulated writes not committed / rolled back when the run ended.
    pub pending_writes: usize,
    pub error: Option<String>,
}

pub struct Sim {
    db: Box<dyn SimDb>,
    pub dialect: Dialect,
    pub sources: Vec<Rc<Loaded>>,
    pub globals: HashMap<String, Scope>,
    initialized: HashSet<String>,
    pub frames: Vec<Frame>,
    control: Option<Box<dyn Control>>,
    mode: StepMode,
    pending: Vec<String>,
    written: HashSet<String>,
    col_cache: HashMap<String, Vec<String>>,
    seq: HashMap<String, i64>,
    no_source: HashSet<String>,
    /// The program's own types (`TYPE t IS TABLE OF … / VARRAY / RECORD`),
    /// by upper-case name.
    types: HashMap<String, TypeDef>,
    /// An error met while binding a statement's values (an element past the
    /// end of a collection): raised once the statement has run.
    bind_error: Option<Raise>,
    /// MySQL prepared statements: name (upper case) → text.
    prepared: HashMap<String, String>,
    /// SAVEPOINT name → how many writes were pending then.
    savepoints: Vec<(String, usize)>,
    /// `PRAGMA EXCEPTION_INIT(e, -20002)`: error code → exception name.
    exc_codes: HashMap<i64, String>,
    /// MySQL `ROW_COUNT()`: rows the last write would change, -1 after a
    /// result set.
    row_count: i64,
    /// Max rows fetched for a cursor / loop.
    pub max_rows: usize,
    steps: u64,
    pub max_steps: u64,
    /// Pending DBMS_OUTPUT.PUT text.
    out_line: String,
    /// `seq.NEXTVAL` returns the last simulated value (rendering a statement for display).
    seq_peek: bool,
}

const BUILTINS: &[&str] = &[
    "NVL", "NVL2", "DECODE", "TO_CHAR", "TO_DATE", "TO_NUMBER", "TO_TIMESTAMP", "SUBSTR", "INSTR", "LENGTH", "UPPER", "LOWER", "INITCAP", "TRIM", "LTRIM",
    "RTRIM", "REPLACE", "TRANSLATE", "LPAD", "RPAD", "ROUND", "TRUNC", "MOD", "ABS", "CEIL", "FLOOR", "SIGN", "POWER", "SQRT", "GREATEST", "LEAST", "COALESCE",
    "NULLIF", "ADD_MONTHS", "MONTHS_BETWEEN", "LAST_DAY", "NEXT_DAY", "EXTRACT", "CAST", "CONCAT", "CHR", "ASCII", "REGEXP_LIKE", "REGEXP_SUBSTR",
    "REGEXP_REPLACE", "REGEXP_INSTR", "COUNT", "SUM", "MAX", "MIN", "AVG", "SYS_GUID", "NUMTODSINTERVAL", "NUMTOYMINTERVAL", "IFNULL", "IF", "NOW",
    "DATE_ADD", "DATE_SUB", "DATEDIFF", "DATE_FORMAT", "STR_TO_DATE", "CURDATE", "CURTIME", "CONCAT_WS", "LEFT", "RIGHT", "LOCATE", "CHAR_LENGTH",
    "FORMAT", "TIMESTAMPDIFF", "UNIX_TIMESTAMP", "FROM_UNIXTIME", "JSON_VALUE", "JSON_EXTRACT", "JSON_OBJECT", "UUID", "MD5", "SHA1", "SHA2", "HEX", "BIN",
    "SYSTIMESTAMP", "SYSDATE", "CURRENT_DATE", "CURRENT_TIMESTAMP", "USER", "UID", "DUMP", "VSIZE", "STANDARD_HASH", "ORA_HASH", "LISTAGG", "EXISTS", "IN",
    "DATE", "TIMESTAMP", "INTERVAL", "BITAND", "TO_CLOB", "TO_NCHAR", "EMPTY_CLOB", "EMPTY_BLOB", "SQLCODE", "SQLERRM", "VALUES", "ROW_COUNT", "FOUND_ROWS",
    "LAST_INSERT_ID", "DATABASE", "SCHEMA", "VERSION", "CONVERT", "STR", "TO_DSINTERVAL", "TO_YMINTERVAL", "COS", "SIN", "TAN", "EXP", "LN", "LOG",
];

fn predefined(code: i64) -> Option<&'static str> {
    Some(match code {
        -1403 | 100 => "NO_DATA_FOUND",
        -1422 => "TOO_MANY_ROWS",
        -1476 => "ZERO_DIVIDE",
        -1 => "DUP_VAL_ON_INDEX",
        -6502 => "VALUE_ERROR",
        -1722 => "INVALID_NUMBER",
        -6511 => "CURSOR_ALREADY_OPEN",
        -1001 => "INVALID_CURSOR",
        -6592 => "CASE_NOT_FOUND",
        -6530 => "ACCESS_INTO_NULL",
        -6531 => "COLLECTION_IS_NULL",
        -1410 => "INVALID_ROWID",
        -54 => "RESOURCE_BUSY",
        _ => return None,
    })
}

fn code_of(name: &str) -> i64 {
    match name {
        "NO_DATA_FOUND" => 100,
        "TOO_MANY_ROWS" => -1422,
        "ZERO_DIVIDE" => -1476,
        "DUP_VAL_ON_INDEX" => -1,
        "VALUE_ERROR" => -6502,
        "INVALID_NUMBER" => -1722,
        "CURSOR_ALREADY_OPEN" => -6511,
        "INVALID_CURSOR" => -1001,
        "CASE_NOT_FOUND" => -6592,
        _ => 1,
    }
}

impl Sim {
    pub fn new(db: Box<dyn SimDb>, control: Box<dyn Control>) -> Self {
        let dialect = db.dialect();
        Self {
            db,
            dialect,
            sources: vec![],
            globals: HashMap::new(),
            initialized: HashSet::new(),
            frames: vec![],
            control: Some(control),
            mode: StepMode::In,
            pending: vec![],
            written: HashSet::new(),
            col_cache: HashMap::new(),
            seq: HashMap::new(),
            no_source: HashSet::new(),
            types: HashMap::new(),
            bind_error: None,
            prepared: HashMap::new(),
            savepoints: vec![],
            exc_codes: HashMap::new(),
            row_count: -1,
            max_rows: 10_000,
            steps: 0,
            max_steps: 500_000,
            out_line: String::new(),
            seq_peek: false,
        }
    }

    /// Stop at the first statement (the default) or run to the first breakpoint.
    pub fn stop_on_entry(&mut self, yes: bool) {
        self.mode = if yes { StepMode::In } else { StepMode::Run };
    }

    /// Add a source file (package body, procedure…) to step through.
    pub fn load(&mut self, name: &str, path: Option<PathBuf>, text: String) -> Result<usize, String> {
        let units = parse::parse(&text, self.dialect).map_err(|e| format!("{name}: {e}"))?;
        self.sources.push(Rc::new(Loaded { name: name.into(), path, text, units }));
        Ok(self.sources.len() - 1)
    }

    fn up(&self, s: &str) -> String {
        s.trim().to_ascii_uppercase()
    }

    // ------------------------------------------------------------ entry

    /// Run `target` (`PKG.PROC`, `PROC`, `SCHEMA.PKG.FN`) with arguments
    /// given as expressions (`'A'`, `42`, `SYSDATE`), by position or name.
    pub fn run(&mut self, target: &str, args: &[(Option<String>, String)]) -> Outcome {
        let mut out = Outcome::default();
        let res = (|| -> R<CallOut> {
            let (src, unit, sub) = self.resolve(target)?.ok_or_else(|| Raise::Stop(format!("{target}: not found in the loaded sources or the database")))?;
            let s = src.units[unit].subs[sub].clone();
            // Arguments are evaluated before any frame exists (no variables);
            // OUT parameters start NULL.
            let mut vals = vec![];
            for (i, (n, e)) in args.iter().enumerate() {
                let p = match n {
                    Some(n) => s.params.iter().find(|p| p.name.eq_ignore_ascii_case(n)),
                    None => s.params.get(i),
                };
                let v = if p.is_some_and(|p| p.mode == Mode::Out) { V::Null } else { self.eval(e)? };
                vals.push((n.clone(), v));
            }
            self.call(src, unit, &s, vals, None)
        })();
        match res {
            Ok((r, outs)) => {
                out.returned = r;
                out.out_params = outs;
            }
            Err(Raise::Exc(e)) => out.error = Some(format!("unhandled exception {}: {}", e.name, e.message)),
            Err(Raise::Stop(m)) => out.error = Some(m),
        }
        self.flush_output(None);
        out.pending_writes = self.pending.len();
        out
    }

    /// Run an anonymous block / script unit of source `src`.
    pub fn run_unit(&mut self, src: usize, unit: usize) -> Outcome {
        let src = self.sources[src].clone();
        let mut out = Outcome::default();
        let Some(body) = src.units[unit].body.clone() else {
            out.error = Some("nothing to run".into());
            return out;
        };
        self.frames.push(Frame { name: src.units[unit].name.clone(), src: src.clone(), unit, line: body.line, scopes: vec![], sql: SqlAttr::default(), err: None, package: None });
        let r = self.exec_block(&body, "Locals");
        self.frames.pop();
        match r {
            Ok(_) => {}
            Err(Raise::Exc(e)) => out.error = Some(format!("unhandled exception {}: {}", e.name, e.message)),
            Err(Raise::Stop(m)) => out.error = Some(m),
        }
        self.flush_output(None);
        out.pending_writes = self.pending.len();
        out
    }

    // ------------------------------------------------------------ resolution

    /// Find a subprogram: local subs → the current unit → loaded sources → the database.
    fn resolve(&mut self, name: &str) -> R<Option<(Rc<Loaded>, usize, usize)>> {
        let parts: Vec<String> = name.split('.').map(|p| self.up(p.trim_matches('"').trim_matches('`'))).collect();
        let find_in = |l: &Rc<Loaded>, pkg: Option<&str>, sub: &str| -> Option<(Rc<Loaded>, usize, usize)> {
            for (ui, u) in l.units.iter().enumerate() {
                let unit_ok = match pkg {
                    Some(p) => u.kind == UnitKind::PackageBody && u.name.eq_ignore_ascii_case(p),
                    None => matches!(u.kind, UnitKind::Procedure | UnitKind::Function | UnitKind::PackageBody),
                };
                if !unit_ok {
                    continue;
                }
                if pkg.is_none() && u.kind == UnitKind::PackageBody {
                    continue;
                }
                if let Some(si) = u.subs.iter().position(|s| s.block.is_some() && s.name.eq_ignore_ascii_case(sub)) {
                    return Some((l.clone(), ui, si));
                }
            }
            None
        };
        let (pkg, sub, owner): (Option<String>, String, Option<String>) = match parts.len() {
            1 => (None, parts[0].clone(), None),
            2 => (Some(parts[0].clone()), parts[1].clone(), None),
            _ => (Some(parts[parts.len() - 2].clone()), parts[parts.len() - 1].clone(), Some(parts[0].clone())),
        };
        // Unqualified: the current unit first (package members call each other bare).
        if pkg.is_none()
            && let Some(f) = self.frames.last()
        {
            let u = &f.src.units[f.unit];
            if let Some(si) = u.subs.iter().position(|s| s.block.is_some() && s.name.eq_ignore_ascii_case(&sub)) {
                return Ok(Some((f.src.clone(), f.unit, si)));
            }
        }
        for l in self.sources.clone() {
            if let Some(hit) = find_in(&l, pkg.as_deref(), &sub) {
                return Ok(Some(hit));
            }
            // `schema.proc` (2 parts) for a standalone procedure.
            if parts.len() == 2
                && let Some(hit) = find_in(&l, None, &sub)
                && hit.0.units[hit.1].owner.as_deref().is_some_and(|o| o.eq_ignore_ascii_case(&parts[0]))
            {
                return Ok(Some(hit));
            }
        }
        // Ask the database for the source (package body, or a standalone unit).
        let (lookup_owner, lookup_name) = match (&owner, &pkg) {
            (Some(o), Some(p)) => (Some(o.clone()), p.clone()),
            (None, Some(p)) => (None, p.clone()),
            (_, None) => (None, sub.clone()),
        };
        let key = format!("{}.{}", lookup_owner.clone().unwrap_or_default(), lookup_name);
        if self.no_source.contains(&key) {
            return Ok(None);
        }
        let src = self.db.source(lookup_owner.as_deref(), &lookup_name).map_err(|e| Raise::Stop(format!("loading {lookup_name}: {}", e.message)))?;
        let Some(src) = src else {
            // `pkg` may have been a schema: SCHEMA.PROC.
            if parts.len() == 2 && pkg.is_some() {
                let key2 = format!("{}.{}", parts[0], sub);
                if !self.no_source.contains(&key2)
                    && let Ok(Some(s)) = self.db.source(Some(&parts[0]), &sub)
                    && let Ok(i) = self.load(&s.name, s.path.clone(), s.text.clone())
                {
                    let l = self.sources[i].clone();
                    return Ok(find_in(&l, None, &sub));
                }
                self.no_source.insert(key2);
            }
            self.no_source.insert(key);
            return Ok(None);
        };
        let i = self.load(&src.name, src.path.clone(), src.text.clone()).map_err(Raise::Stop)?;
        let l = self.sources[i].clone();
        Ok(find_in(&l, pkg.as_deref(), &sub).or_else(|| find_in(&l, None, &sub)))
    }

    /// A local (nested) subprogram visible from the current frame.
    fn local_sub(&self, name: &str) -> Option<Sub> {
        let f = self.frames.last()?;
        f.scopes.iter().rev().flat_map(|s| s.subs.iter()).find(|s| s.name.eq_ignore_ascii_case(name)).cloned()
    }

    // ------------------------------------------------------------ calls

    /// Call a subprogram with evaluated arguments. Returns the function
    /// result and the OUT / IN OUT parameter values.
    fn call(&mut self, src: Rc<Loaded>, unit: usize, sub: &Sub, args: Vec<(Option<String>, V)>, caller_pkg: Option<String>) -> R<CallOut> {
        let Some(block) = sub.block.clone() else { return Err(Raise::Stop(format!("{}: no body", sub.name))) };
        let u = &src.units[unit];
        let package = if u.kind == UnitKind::PackageBody { Some(u.name.clone()) } else { caller_pkg };
        if let Some(p) = &package {
            self.init_package(&src, unit, p)?;
        }
        let fname = match (&package, u.kind) {
            (Some(p), UnitKind::PackageBody) => format!("{p}.{}", sub.name),
            _ => sub.name.clone(),
        };
        if self.frames.len() > 200 {
            return Err(Raise::Stop("call depth over 200 (infinite recursion?)".into()));
        }
        self.frames.push(Frame { name: fname, src: src.clone(), unit, line: sub.line, scopes: vec![], sql: SqlAttr::default(), err: None, package });
        // Parameters scope.
        let mut params = Scope { name: "Parameters".into(), ..Default::default() };
        let mut positional = args.iter().filter(|(n, _)| n.is_none()).map(|(_, v)| v.clone());
        for p in &sub.params {
            let named = args.iter().find(|(n, _)| n.as_deref().is_some_and(|n| n.eq_ignore_ascii_case(&p.name))).map(|(_, v)| v.clone());
            let v = match named.or_else(|| positional.next()) {
                Some(v) if p.mode != Mode::Out => v,
                Some(_) => V::Null,
                None => V::Null,
            };
            params.vars.push(Var { name: self.up(&p.name), ty: p.ty.clone(), value: v, constant: false });
        }
        self.frames.last_mut().unwrap().scopes.push(params);
        // Defaults of omitted parameters, evaluated in the callee.
        let supplied = |p: &Param, i: usize| -> bool { args.iter().any(|(n, _)| n.as_deref().is_some_and(|n| n.eq_ignore_ascii_case(&p.name))) || i < args.iter().filter(|(n, _)| n.is_none()).count() };
        for (i, p) in sub.params.iter().enumerate() {
            if !supplied(p, i)
                && let Some(d) = &p.default
            {
                let v = self.eval(d);
                match v {
                    Ok(v) => self.set_var(&p.name, v),
                    Err(e) => {
                        self.frames.pop();
                        return Err(e);
                    }
                }
            }
        }
        let r = self.exec_block(&block, "Locals");
        let frame = self.frames.pop().unwrap();
        let outs: Vec<(String, V)> = sub.params.iter().filter(|p| p.mode != Mode::In).filter_map(|p| frame.scopes.first().and_then(|s| s.vars.iter().find(|v| v.name == self.up(&p.name))).map(|v| (v.name.clone(), v.value.clone()))).collect();
        match r? {
            // The value as its declared type holds it (DECIMAL(10, 2): 20.00).
            Flow::Return(v) => Ok((v.map(|v| coerce_in(self.dialect, sub.returns.as_deref().unwrap_or(""), v)), outs)),
            _ if sub.kind == SubKind::Function => Err(Exc { name: "ORA-06503".into(), code: -6503, message: format!("ORA-06503: PL/SQL: Function {} returned without value", sub.name) }.into()),
            _ => Ok((None, outs)),
        }
    }

    /// Package globals: declared once, initialisation section run once.
    fn init_package(&mut self, src: &Rc<Loaded>, unit: usize, pkg: &str) -> R<()> {
        if !self.initialized.insert(pkg.to_string()) {
            return Ok(());
        }
        let u = src.units[unit].clone();
        // The specification from the database when it is not loaded: its
        // types (`TYPE num_list IS TABLE OF NUMBER`) are the body's too.
        let has_spec = self.sources.iter().any(|l| l.units.iter().any(|su| su.kind == UnitKind::PackageSpec && su.name.eq_ignore_ascii_case(pkg)));
        if !has_spec
            && let Ok(Some(spec)) = self.db.spec(pkg)
        {
            let _ = self.load(&spec.name, spec.path.clone(), spec.text);
        }
        // The spec's globals too, if its source is loaded.
        let mut decls: Vec<Decl> = vec![];
        for l in &self.sources {
            for su in &l.units {
                if su.kind == UnitKind::PackageSpec && su.name.eq_ignore_ascii_case(pkg) {
                    decls.extend(su.decls.iter().cloned());
                }
            }
        }
        decls.extend(u.decls.iter().cloned());
        self.frames.push(Frame { name: format!("{pkg} (package init)"), src: src.clone(), unit, line: u.line, scopes: vec![], sql: SqlAttr::default(), err: None, package: Some(pkg.to_string()) });
        let r = (|| -> R<()> {
            let scope = self.declare(&decls, "Package")?;
            self.globals.insert(pkg.to_string(), scope);
            if let Some(b) = &u.body {
                self.exec_block(b, "Init")?;
            }
            Ok(())
        })();
        self.frames.pop();
        r
    }

    /// Build a scope from declarations (defaults evaluated in order; the
    /// scope is visible to later defaults).
    fn declare(&mut self, decls: &[Decl], name: &str) -> R<Scope> {
        self.frames.last_mut().unwrap().scopes.push(Scope { name: name.into(), ..Default::default() });
        let r = (|| -> R<()> {
            for d in decls {
                match d {
                    Decl::Var { name, ty, constant, default, line } => {
                        // A declaration with a value runs code (`x NUMBER := f()`,
                        // MySQL's `DECLARE x INT DEFAULT 0`): a place to stop, as a
                        // statement is — Step Into lands here first.
                        if default.is_some() {
                            self.before(*line)?;
                        } else {
                            self.set_line(*line);
                        }
                        let mut v = match default {
                            Some(e) => self.eval(e)?,
                            None => V::Null,
                        };
                        if v == V::Null {
                            v = self.initial(ty);
                        }
                        let v = coerce_in(self.dialect, ty, v);
                        let n = self.up(name);
                        self.top_scope().vars.push(Var { name: n, ty: ty.clone(), value: v, constant: *constant });
                    }
                    Decl::Cursor { name, params, query, .. } => {
                        let c = Cursor { name: self.up(name), params: params.clone(), query: query.clone(), open: None };
                        self.top_scope().cursors.push(c);
                    }
                    Decl::Exception { name, .. } => {
                        let n = self.up(name);
                        self.top_scope().exceptions.push(n);
                    }
                    Decl::Sub(s) => self.top_scope().subs.push(s.clone()),
                    Decl::Handler(h) => self.top_scope().handlers.push(h.clone()),
                    Decl::Other { text, .. } => {
                        if let Some((n, t)) = parse_type(text) {
                            self.types.insert(n, t);
                        }
                        // PRAGMA EXCEPTION_INIT(e_low, -20002)
                        let up = text.to_ascii_uppercase();
                        if let Some(args) = up.split_once("EXCEPTION_INIT").and_then(|(_, r)| r.split_once('(')).and_then(|(_, r)| r.split_once(')')).map(|(a, _)| a.to_string())
                            && let Some((n, c)) = args.split_once(',')
                            && let Ok(code) = c.trim().parse::<i64>()
                        {
                            self.exc_codes.insert(code, n.trim().to_string());
                        }
                    }
                }
            }
            Ok(())
        })();
        let scope = self.frames.last_mut().unwrap().scopes.pop().unwrap();
        r.map(|_| scope)
    }

    fn top_scope(&mut self) -> &mut Scope {
        self.frames.last_mut().unwrap().scopes.last_mut().unwrap()
    }

    /// The program's own type named by `ty` (`num_list`, `pkg.num_list`).
    fn type_def(&self, ty: &str) -> Option<&TypeDef> {
        let up = ty.trim().to_ascii_uppercase();
        self.types.get(up.rsplit('.').next().unwrap_or(&up).trim_matches('"'))
    }

    /// `%ROWTYPE` → a record with the table's columns; a RECORD type → its
    /// fields; an associative array → empty; else NULL (a nested table is
    /// NULL until constructed).
    fn initial(&mut self, ty: &str) -> V {
        match self.type_def(ty) {
            Some(TypeDef::Record(f)) => return V::Rec(f.iter().map(|n| (n.clone(), V::Null)).collect()),
            Some(TypeDef::Assoc) => return V::Map(vec![]),
            _ => {}
        }
        let t = ty.trim();
        if let Some(table) = t.strip_suffix("%ROWTYPE").or_else(|| t.strip_suffix("%rowtype")) {
            let cols = self.table_columns(table);
            if !cols.is_empty() {
                return V::Rec(cols.into_iter().map(|c| (c, V::Null)).collect());
            }
            return V::Rec(vec![]);
        }
        V::Null
    }

    fn table_columns(&mut self, table: &str) -> Vec<String> {
        let key = self.up(table);
        if let Some(c) = self.col_cache.get(&key) {
            return c.clone();
        }
        let cols = self.db.columns(table.trim()).unwrap_or_default();
        self.col_cache.insert(key, cols.clone());
        cols
    }

    // ------------------------------------------------------------ stepping

    fn set_line(&mut self, line: u32) {
        if let Some(f) = self.frames.last_mut() {
            f.line = line;
        }
    }

    pub fn loc(&self) -> Loc {
        let f = self.frames.last();
        Loc {
            source: f.map(|f| f.src.name.clone()).unwrap_or_default(),
            path: f.and_then(|f| f.src.path.clone()),
            line: f.map(|f| f.line).unwrap_or(0),
            frame: f.map(|f| f.name.clone()).unwrap_or_default(),
        }
    }

    /// Before each statement: count, then pause if a breakpoint or a step says so.
    fn before(&mut self, line: u32) -> R<()> {
        self.set_line(line);
        self.steps += 1;
        if self.steps > self.max_steps {
            return Err(Raise::Stop(format!("stopped after {} statements (an endless loop?)", self.max_steps)));
        }
        let depth = self.frames.len();
        let loc = self.loc();
        let bp = match self.control.as_mut().expect("control").breakpoint(&loc) {
            Bp::No => false,
            Bp::Yes => true,
            // A condition that cannot be evaluated pauses (better than silently skipping).
            Bp::When(c) => self.cond(&c).map(|v| v == Some(true)).unwrap_or(true),
            Bp::Log(m) => {
                let text = self.interpolate(&m);
                self.event(Event::Output { at: Some(loc.clone()), text });
                false
            }
        };
        let mut control = self.control.take().expect("control");
        let step = match self.mode {
            StepMode::Run => false,
            StepMode::In => true,
            StepMode::Over(d) => depth <= d,
            StepMode::Out(d) => depth < d,
        };
        let r = if bp || step {
            let reason = if bp && !step { "breakpoint" } else { "step" };
            let r = control.pause(reason, self);
            self.mode = match r {
                Resume::Continue => StepMode::Run,
                Resume::StepIn => StepMode::In,
                Resume::StepOver => StepMode::Over(depth),
                Resume::StepOut => StepMode::Out(depth),
                Resume::Stop => StepMode::Run,
            };
            Some(r)
        } else {
            None
        };
        self.control = Some(control);
        if r == Some(Resume::Stop) {
            return Err(Raise::Stop("stopped by the user".into()));
        }
        Ok(())
    }

    /// `"total {v_total} for {p_id}"` → expressions evaluated.
    fn interpolate(&mut self, msg: &str) -> String {
        let mut out = String::new();
        let mut rest = msg;
        while let Some(a) = rest.find('{') {
            out.push_str(&rest[..a]);
            let Some(b) = rest[a..].find('}') else {
                out.push_str(&rest[a..]);
                return out;
            };
            let e = &rest[a + 1..a + b];
            out.push_str(&self.evaluate(e).map(|v| v.text()).unwrap_or_else(|err| format!("<{err}>")));
            rest = &rest[a + b + 1..];
        }
        out.push_str(rest);
        out
    }

    fn event(&mut self, e: Event) {
        if let Some(c) = self.control.as_mut() {
            c.event(e);
        }
    }

    // ------------------------------------------------------------ blocks

    fn exec_block(&mut self, b: &Block, scope_name: &str) -> R<Flow> {
        let scope = self.declare(&b.decls, b.label.as_deref().unwrap_or(scope_name))?;
        let label = b.label.clone();
        self.frames.last_mut().unwrap().scopes.push(Scope { label: label.clone(), ..scope });
        let r = self.exec_stmts(&b.body);
        let r = match r {
            Err(Raise::Exc(e)) => {
                // Oracle EXCEPTION section, then MySQL EXIT handlers declared here.
                if let Some(h) = b.handlers.iter().find(|h| handler_matches(h, &e, self.dialect)) {
                    self.set_line(h.line);
                    let prev = self.frames.last_mut().unwrap().err.replace(e);
                    let r = self.exec_stmts(&h.body);
                    self.frames.last_mut().unwrap().err = prev;
                    r
                } else if let Some(h) = {
                    let d = self.dialect;
                    self.top_scope().handlers.iter().find(|h| !h.continue_ && handler_matches(h, &e, d)).cloned()
                } {
                    // The error, for GET DIAGNOSTICS / RESIGNAL in the handler.
                    let prev = self.frames.last_mut().unwrap().err.replace(e);
                    let r = self.exec_stmts(&h.body);
                    self.frames.last_mut().unwrap().err = prev;
                    r.map(|f| if matches!(f, Flow::Return(_)) { f } else { Flow::Next })
                } else {
                    Err(Raise::Exc(e))
                }
            }
            other => other,
        };
        self.frames.last_mut().unwrap().scopes.pop();
        match r? {
            // MySQL `LEAVE label` of this block.
            Flow::Exit(Some(l)) if label.as_deref().is_some_and(|x| x.eq_ignore_ascii_case(&l)) => Ok(Flow::Next),
            f => Ok(f),
        }
    }

    fn exec_stmts(&mut self, stmts: &[Stmt]) -> R<Flow> {
        for s in stmts {
            self.before(s.line)?;
            let r = self.exec(s);
            let r = match self.bind_error.take() {
                Some(e) => Err(e),
                None => r,
            };
            // An error code bound to a named exception (PRAGMA EXCEPTION_INIT)
            // is caught by that name.
            let r = match r {
                Err(Raise::Exc(mut e)) if self.dialect == Dialect::Oracle && self.exc_codes.contains_key(&e.code) => {
                    e.name = self.exc_codes[&e.code].clone();
                    Err(Raise::Exc(e))
                }
                r => r,
            };
            match r {
                Ok(Flow::Next) => {}
                Ok(f) => return Ok(f),
                Err(Raise::Exc(e)) => {
                    // MySQL CONTINUE handler: run it, go on with the next statement.
                    let h = self.frames.last().and_then(|f| f.scopes.iter().rev().flat_map(|s| s.handlers.iter()).find(|h| h.continue_ && handler_matches(h, &e, self.dialect)).cloned());
                    match h {
                        Some(h) => {
                            // The error, for GET DIAGNOSTICS / RESIGNAL in the handler.
                            let prev = self.frames.last_mut().unwrap().err.replace(e);
                            let r = self.exec_stmts(&h.body);
                            self.frames.last_mut().unwrap().err = prev;
                            if let f @ (Flow::Return(_) | Flow::Exit(_)) = r? {
                                return Ok(f);
                            }
                        }
                        None => return Err(Raise::Exc(e)),
                    }
                }
                Err(stop) => return Err(stop),
            }
        }
        Ok(Flow::Next)
    }

    fn exec(&mut self, s: &Stmt) -> R<Flow> {
        match &s.kind {
            StmtKind::Null => Ok(Flow::Next),
            StmtKind::Assign(pairs) => {
                for (t, e) in pairs {
                    let v = self.eval(e)?;
                    self.assign(t, v)?;
                }
                Ok(Flow::Next)
            }
            StmtKind::If { arms, els } => {
                for (c, body) in arms {
                    if self.cond(c)? == Some(true) {
                        return self.exec_stmts(body);
                    }
                }
                match els {
                    Some(b) => self.exec_stmts(b),
                    None => Ok(Flow::Next),
                }
            }
            StmtKind::Case { selector, arms, els } => {
                let sel = match selector {
                    Some(e) => Some(self.eval(e)?),
                    None => None,
                };
                for (w, body) in arms {
                    let hit = match &sel {
                        Some(v) => {
                            let wv = self.eval(w)?;
                            self.equal(v, &wv)?
                        }
                        None => self.cond(w)? == Some(true),
                    };
                    if hit {
                        return self.exec_stmts(body);
                    }
                }
                match els {
                    Some(b) => self.exec_stmts(b),
                    None => Err(match self.dialect {
                        Dialect::Oracle => Exc { name: "CASE_NOT_FOUND".into(), code: -6592, message: "ORA-06592: CASE not found while executing CASE statement".into() },
                        _ => Exc { name: "SQLEXCEPTION".into(), code: 1339, message: "Case not found for CASE statement".into() },
                    }
                    .into()),
                }
            }
            StmtKind::Loop { label, body } => self.run_loop(label, |_| Ok(true), body),
            StmtKind::While { label, cond, body } => {
                let c = cond.clone();
                self.run_loop(label, move |sim| Ok(sim.cond(&c)? == Some(true)), body)
            }
            StmtKind::Repeat { label, body, until } => {
                let u = until.clone();
                let mut first = true;
                self.run_loop(
                    label,
                    move |sim| {
                        if std::mem::take(&mut first) {
                            return Ok(true);
                        }
                        Ok(sim.cond(&u)? != Some(true))
                    },
                    body,
                )
            }
            StmtKind::ForNum { label, var, reverse, lo, hi, body, forall } => {
                let lo = self.eval(lo)?.as_i64().ok_or_else(|| self.value_error("FOR loop bound is not an integer"))?;
                let hi = self.eval(hi)?.as_i64().ok_or_else(|| self.value_error("FOR loop bound is not an integer"))?;
                let name = self.up(var);
                let range: Vec<i64> = if *reverse { (lo..=hi).rev().collect() } else { (lo..=hi).collect() };
                self.frames.last_mut().unwrap().scopes.push(Scope { name: format!("FOR {name}"), vars: vec![Var { name: name.clone(), ty: "PLS_INTEGER".into(), value: V::Null, constant: true }], ..Default::default() });
                let mut it = range.into_iter();
                // FORALL: the rows of every element's statement, added up.
                let total = Rc::new(std::cell::Cell::new(0i64));
                let (sum, forall) = (total.clone(), *forall);
                let mut started = false;
                let r = self.run_loop(
                    label,
                    move |sim| {
                        if forall && started {
                            sum.set(sum.get() + sim.frames.last().and_then(|f| f.sql.rowcount).unwrap_or(0));
                        }
                        started = true;
                        match it.next() {
                            Some(i) => {
                                sim.top_scope().vars[0].value = V::num(i);
                                Ok(true)
                            }
                            None => Ok(false),
                        }
                    },
                    body,
                );
                self.frames.last_mut().unwrap().scopes.pop();
                if forall
                    && r.is_ok()
                    && let Some(f) = self.frames.last_mut()
                {
                    f.sql.rowcount = Some(total.get());
                    f.sql.found = Some(total.get() > 0);
                }
                r
            }
            StmtKind::ForQuery { label, var, source, body } => {
                let (cols, rows) = match source {
                    CursorSource::Query(q) => {
                        let rs = self.read(q, &[], self.max_rows, None)?;
                        (rs.columns, rs.rows)
                    }
                    CursorSource::Cursor { name, args } => {
                        let oc = self.open_cursor(name, args, None)?;
                        (oc.columns, oc.rows)
                    }
                };
                let name = self.up(var);
                self.frames.last_mut().unwrap().scopes.push(Scope { name: format!("FOR {name}"), vars: vec![Var { name: name.clone(), ty: "record".into(), value: V::Null, constant: false }], ..Default::default() });
                let mut it = rows.into_iter();
                let r = self.run_loop(
                    label,
                    move |sim| match it.next() {
                        Some(row) => {
                            sim.top_scope().vars[0].value = V::Rec(cols.iter().cloned().zip(row).collect());
                            Ok(true)
                        }
                        None => Ok(false),
                    },
                    body,
                );
                self.frames.last_mut().unwrap().scopes.pop();
                if let CursorSource::Cursor { name, .. } = source
                    && let Some(c) = self.cursor_mut(name)
                {
                    c.open = None;
                }
                r
            }
            StmtKind::Exit { label, when } | StmtKind::Continue { label, when } => {
                let go = match when {
                    Some(c) => self.cond(c)? == Some(true),
                    None => true,
                };
                if !go {
                    return Ok(Flow::Next);
                }
                let l = label.as_ref().map(|l| self.up(l));
                Ok(if matches!(s.kind, StmtKind::Exit { .. }) { Flow::Exit(l) } else { Flow::Continue(l) })
            }
            StmtKind::Return(e) => {
                let v = match e {
                    Some(e) => Some(self.eval(e)?),
                    None => None,
                };
                Ok(Flow::Return(v))
            }
            StmtKind::Call { name, args } => self.exec_call(name, args, s.line),
            StmtKind::Raise(name) => {
                let e = match name {
                    None => self.frames.last().and_then(|f| f.err.clone()).ok_or_else(|| Raise::Stop("RAISE outside an exception handler".into()))?,
                    Some(n) if self.dialect == Dialect::MySql => {
                        let msg = n.split("MESSAGE_TEXT").nth(1).map(|m| m.trim_start_matches([' ', '=']).trim().trim_matches('\'').to_string());
                        let words: Vec<&str> = n.split_whitespace().collect();
                        if words.first().is_some_and(|w| w.eq_ignore_ascii_case("RESIGNAL")) {
                            // The handler's error again (its message replaced if SET).
                            let mut e = self.frames.last().and_then(|f| f.err.clone()).ok_or_else(|| Raise::Stop("RESIGNAL outside a handler".into()))?;
                            if let Some(m) = msg {
                                e.message = m;
                            }
                            e
                        } else {
                            // SIGNAL SQLSTATE '…' or SIGNAL a declared condition (by its name).
                            let cond = words.get(1).filter(|w| !w.eq_ignore_ascii_case("SQLSTATE")).map(|w| w.to_ascii_uppercase());
                            Exc { name: cond.unwrap_or_else(|| "SQLEXCEPTION".into()), code: 1644, message: msg.unwrap_or_else(|| "Unhandled user-defined exception condition".into()) }
                        }
                    }
                    Some(n) => Exc { name: n.clone(), code: code_of(n), message: if code_of(n) == 1 { "User-Defined Exception".into() } else { n.clone() } },
                };
                Err(e.into())
            }
            StmtKind::Open { cursor, args, query } => {
                self.open_cursor(cursor, args, query.as_deref())?;
                Ok(Flow::Next)
            }
            StmtKind::Fetch { cursor, into, bulk, limit } => {
                let limit = match limit {
                    Some(e) => Some(self.eval(e)?.as_i64().unwrap_or(0).max(0) as usize),
                    None => None,
                };
                self.fetch(cursor, into, *bulk, limit)
            }
            StmtKind::Close { cursor } => {
                let c = self.cursor_mut(cursor).ok_or_else(|| Raise::Stop(format!("{cursor}: unknown cursor")))?;
                if c.open.take().is_none() {
                    return Err(Exc { name: "INVALID_CURSOR".into(), code: -1001, message: "ORA-01001: invalid cursor".into() }.into());
                }
                Ok(Flow::Next)
            }
            StmtKind::Commit => {
                let n = self.pending.len();
                self.pending.clear();
                self.savepoints.clear();
                let at = self.loc();
                self.event(Event::Commit { at, writes: n });
                Ok(Flow::Next)
            }
            StmtKind::Rollback => {
                let n = self.pending.len();
                self.pending.clear();
                self.savepoints.clear();
                let at = self.loc();
                self.event(Event::Rollback { at, writes: n });
                Ok(Flow::Next)
            }
            StmtKind::Savepoint(name) => {
                let n = self.pending.len();
                self.savepoints.retain(|(x, _)| x != name);
                self.savepoints.push((name.clone(), n));
                Ok(Flow::Next)
            }
            StmtKind::RollbackTo(name) => {
                let Some(&(_, mark)) = self.savepoints.iter().rev().find(|(x, _)| x == name) else {
                    return Err(Exc { name: "ORA-01086".into(), code: -1086, message: format!("ORA-01086: savepoint '{name}' never established in this session or is invalid") }.into());
                };
                let dropped = self.pending.len().saturating_sub(mark);
                self.pending.truncate(mark);
                self.savepoints.retain(|(_, m)| *m <= mark);
                let at = self.loc();
                self.event(Event::Rollback { at, writes: dropped });
                Ok(Flow::Next)
            }
            StmtKind::Prepare { name, sql } => {
                let text = self.eval(sql)?.text();
                self.prepared.insert(name.to_ascii_uppercase(), text);
                Ok(Flow::Next)
            }
            StmtKind::ExecPrepared { name, using } => {
                let Some(text) = self.prepared.get(&name.to_ascii_uppercase()).cloned() else {
                    return Err(Exc { name: "SQLEXCEPTION".into(), code: 1243, message: format!("Unknown prepared statement handler ({name}) given to EXECUTE") }.into());
                };
                let mut binds = vec![];
                for u in using {
                    binds.push(self.eval(u)?);
                }
                self.exec_dynamic(&question_marks(&text), &[], binds)
            }
            StmtKind::GetDiagnostics(text) => {
                // [CONDITION n] target = ITEM, …  (the handler's error)
                let err = self.frames.last().and_then(|f| f.err.clone());
                let up = text.to_ascii_uppercase();
                let items = match up.strip_prefix("CONDITION") {
                    Some(r) => {
                        let r = r.trim_start();
                        let skip = r.find(|c: char| c.is_whitespace()).unwrap_or(r.len());
                        &text[text.len() - r.len() + skip..]
                    }
                    None => text.as_str(),
                };
                for pair in split_top(items) {
                    let Some((target, item)) = pair.split_once('=') else { continue };
                    let v = match item.trim().to_ascii_uppercase().as_str() {
                        "MESSAGE_TEXT" => err.as_ref().map(|e| V::Str(e.message.clone())).unwrap_or(V::Null),
                        "MYSQL_ERRNO" => err.as_ref().map(|e| V::num(e.code)).unwrap_or(V::Null),
                        "RETURNED_SQLSTATE" => err.as_ref().map(|e| V::Str(if e.code == 1644 { "45000" } else if e.name == "NOT FOUND" { "02000" } else { "HY000" }.into())).unwrap_or(V::Null),
                        "NUMBER" => V::num(err.is_some() as i32),
                        "ROW_COUNT" => V::num(self.row_count),
                        _ => V::Null,
                    };
                    self.assign(target.trim(), v)?;
                }
                Ok(Flow::Next)
            }
            StmtKind::Deallocate { name } => {
                self.prepared.remove(&name.to_ascii_uppercase());
                Ok(Flow::Next)
            }
            StmtKind::ExecImmediate { sql, into, using } => self.exec_immediate(sql, into, using),
            StmtKind::Block(b) => self.exec_block(b, "Block"),
            StmtKind::Sql(q) => self.exec_sql(q, None),
            StmtKind::Other(t) => {
                let at = self.loc();
                self.event(Event::Skipped { at, what: format!("not simulated: {}", one_line(t, 120)) });
                Ok(Flow::Next)
            }
        }
    }

    /// The loop driver shared by LOOP / WHILE / FOR / REPEAT: `next` decides
    /// whether to run the body again.
    fn run_loop(&mut self, label: &Option<String>, mut next: impl FnMut(&mut Sim) -> R<bool>, body: &[Stmt]) -> R<Flow> {
        let mine = |l: &Option<String>| match l {
            None => true,
            Some(l) => label.as_deref().is_some_and(|x| x.eq_ignore_ascii_case(l)),
        };
        loop {
            if !next(self)? {
                return Ok(Flow::Next);
            }
            match self.exec_stmts(body)? {
                Flow::Next => {}
                Flow::Exit(l) if mine(&l) => return Ok(Flow::Next),
                Flow::Continue(l) if mine(&l) => {}
                f => return Ok(f),
            }
        }
    }

    // ------------------------------------------------------------ variables

    fn value_error(&self, what: &str) -> Raise {
        Exc { name: "VALUE_ERROR".into(), code: -6502, message: format!("ORA-06502: PL/SQL: numeric or value error: {what}") }.into()
    }

    /// Look a name up: `x`, `rec.field`, `pkg.global`, `c%FOUND`,
    /// `SQL%ROWCOUNT`, `SQLCODE`, MySQL `@uservar`.
    pub fn lookup(&self, name: &str) -> Option<V> {
        let up = name.trim().to_ascii_uppercase();
        let f = self.frames.last();
        if let Some((obj, attr)) = up.split_once('%') {
            if obj == "SQL" {
                let a = f.map(|f| f.sql.clone()).unwrap_or_default();
                return Some(match attr {
                    "ROWCOUNT" => a.rowcount.map(V::num).unwrap_or(V::Null),
                    "FOUND" => a.found.map(V::Bool).unwrap_or(V::Null),
                    "NOTFOUND" => a.found.map(|b| V::Bool(!b)).unwrap_or(V::Null),
                    "ISOPEN" => V::Bool(false),
                    _ => return None,
                });
            }
            let c = self.cursor(obj)?;
            let o = c.open.as_ref();
            return Some(match attr {
                "ISOPEN" => V::Bool(o.is_some()),
                "FOUND" => o.and_then(|o| o.found).map(V::Bool).unwrap_or(V::Null),
                "NOTFOUND" => o.and_then(|o| o.found).map(|b| V::Bool(!b)).unwrap_or(V::Null),
                "ROWCOUNT" => o.map(|o| V::num(o.pos)).unwrap_or(V::Null),
                _ => return None,
            });
        }
        if up == "SQLCODE" {
            return Some(f.and_then(|f| f.err.as_ref()).map(|e| V::num(e.code)).unwrap_or(V::num(0)));
        }
        if up == "SQLERRM" {
            return Some(V::Str(f.and_then(|f| f.err.as_ref()).map(|e| e.message.clone()).unwrap_or_else(|| "ORA-0000: normal, successful completion".into())));
        }
        let parts: Vec<&str> = up.split('.').map(|p| p.trim_matches('"').trim_matches('`')).collect();
        // Variable, then its fields.
        let base = self.var(parts[0]).map(|v| (v, 1)).or_else(|| {
            // pkg.var
            if parts.len() >= 2 {
                self.globals.get(parts[0]).and_then(|g| g.vars.iter().find(|v| v.name == parts[1])).map(|v| (&v.value, 2))
            } else {
                None
            }
        })?;
        let (mut v, used) = (base.0.clone(), base.1);
        for p in &parts[used..] {
            // A collection's attributes: COUNT, FIRST, LAST.
            v = match (&v, *p) {
                (V::List(l), "COUNT") => V::num(l.len()),
                (V::Map(m), "COUNT") => V::num(m.len()),
                (V::List(l), "FIRST") => if l.is_empty() { V::Null } else { V::num(1) },
                (V::List(l), "LAST") => if l.is_empty() { V::Null } else { V::num(l.len()) },
                (V::Map(m), "FIRST") => m.first().map(|(k, _)| key_value(k)).unwrap_or(V::Null),
                (V::Map(m), "LAST") => m.last().map(|(k, _)| key_value(k)).unwrap_or(V::Null),
                _ => v.field(p)?.clone(),
            };
        }
        Some(v)
    }

    fn var(&self, name: &str) -> Option<&V> {
        let f = self.frames.last()?;
        for s in f.scopes.iter().rev() {
            if let Some(v) = s.vars.iter().find(|v| v.name == name) {
                return Some(&v.value);
            }
        }
        if let Some(p) = &f.package
            && let Some(g) = self.globals.get(p)
            && let Some(v) = g.vars.iter().find(|v| v.name == name)
        {
            return Some(&v.value);
        }
        if name.starts_with('@') {
            return self.globals.get("@SESSION").and_then(|g| g.vars.iter().find(|v| v.name == name)).map(|v| &v.value).or(Some(&V::Null));
        }
        None
    }

    /// Where a variable lives: (Some(scope index) | None = package globals, var index).
    fn var_slot(&self, name: &str) -> Option<(Option<usize>, usize)> {
        let f = self.frames.last()?;
        for (si, s) in f.scopes.iter().enumerate().rev() {
            if let Some(vi) = s.vars.iter().position(|v| v.name == name) {
                return Some((Some(si), vi));
            }
        }
        let p = f.package.as_ref()?;
        let vi = self.globals.get(p)?.vars.iter().position(|v| v.name == name)?;
        Some((None, vi))
    }

    fn var_mut(&mut self, name: &str) -> Option<&mut Var> {
        if name.starts_with('@') {
            let g = self.globals.entry("@SESSION".into()).or_default();
            if !g.vars.iter().any(|v| v.name == name) {
                g.vars.push(Var { name: name.into(), ty: "user variable".into(), value: V::Null, constant: false });
            }
            return g.vars.iter_mut().find(|v| v.name == name);
        }
        match self.var_slot(name)? {
            (Some(si), vi) => self.frames.last_mut()?.scopes.get_mut(si)?.vars.get_mut(vi),
            (None, vi) => {
                let p = self.frames.last()?.package.clone()?;
                self.globals.get_mut(&p)?.vars.get_mut(vi)
            }
        }
    }

    fn set_var(&mut self, name: &str, v: V) {
        let n = self.up(name);
        let d = self.dialect;
        if let Some(var) = self.var_mut(&n) {
            var.value = coerce_in(d, &var.ty, v);
        }
    }

    /// `x := v`, `rec.f := v`, `pkg.g := v`, `@u := v`.
    fn assign(&mut self, target: &str, v: V) -> R<()> {
        let d = self.dialect;
        let up = self.up(target);
        // items(i) := v, prices('tea') := v (the key as written: same byte
        // offsets in `target` and its upper-case `up`).
        if let (Some(o), Some(c)) = (up.find('('), up.rfind(')'))
            && c > o
            && up[c + 1..].trim().is_empty()
            && !up[..o].contains('.')
        {
            let base = up[..o].trim().to_string();
            let key = self.eval(&target[o + 1..c])?;
            let Some(var) = self.var_mut(&base) else {
                return Err(Raise::Stop(format!("{target}: unknown variable")));
            };
            match &mut var.value {
                V::Map(m) => {
                    let k = key.text();
                    match m.iter().position(|(x, _)| *x == k) {
                        Some(i) => m[i].1 = v,
                        None => {
                            let at = m.iter().take_while(|(x, _)| value::key_order(x, &k).is_lt()).count();
                            m.insert(at, (k, v));
                        }
                    }
                }
                V::List(l) => match usize::try_from(key.as_i64().unwrap_or(0)).ok().filter(|i| *i >= 1 && *i <= l.len()) {
                    Some(i) => l[i - 1] = v,
                    None => return Err(exc("SUBSCRIPT_BEYOND_COUNT", -6533, "ORA-06533: Subscript beyond count")),
                },
                V::Null => return Err(exc("COLLECTION_IS_NULL", -6531, "ORA-06531: Reference to uninitialized collection")),
                _ => return Err(Raise::Stop(format!("{target}: not a collection"))),
            }
            return Ok(());
        }
        if up.contains('(') {
            let at = self.loc();
            self.event(Event::Skipped { at, what: format!("collection element assignment not simulated: {target}") });
            return Ok(());
        }
        let parts: Vec<String> = up.split('.').map(|s| s.trim_matches('"').trim_matches('`').to_string()).collect();
        // Package-qualified global: pkg.var
        if parts.len() >= 2 && self.var(&parts[0]).is_none() && self.globals.contains_key(&parts[0]) {
            let g = self.globals.get_mut(&parts[0]).unwrap();
            if let Some(var) = g.vars.iter_mut().find(|x| x.name == parts[1]) {
                var.value = v;
                return Ok(());
            }
        }
        let Some(var) = self.var_mut(&parts[0]) else {
            return Err(Raise::Stop(format!("{target}: unknown variable")));
        };
        if var.constant {
            return Err(Raise::Stop(format!("{target}: cannot assign to a constant")));
        }
        if parts.len() == 1 {
            var.value = coerce_in(d, &var.ty, v);
            return Ok(());
        }
        // rec.field[.field]
        let mut cur = &mut var.value;
        if matches!(cur, V::Null) {
            *cur = V::Rec(vec![]);
        }
        for p in &parts[1..] {
            if cur.field(p).is_none() {
                match cur {
                    V::Rec(f) => f.push((p.clone(), V::Null)),
                    _ => return Err(Raise::Stop(format!("{target}: not a record"))),
                }
            }
            cur = cur.field_mut(p).unwrap();
        }
        *cur = v;
        Ok(())
    }

    // ------------------------------------------------------------ cursors

    fn cursor(&self, name: &str) -> Option<&Cursor> {
        let f = self.frames.last()?;
        f.scopes.iter().rev().flat_map(|s| s.cursors.iter()).find(|c| c.name == name).or_else(|| f.package.as_ref().and_then(|p| self.globals.get(p)).and_then(|g| g.cursors.iter().find(|c| c.name == name)))
    }

    fn cursor_mut(&mut self, name: &str) -> Option<&mut Cursor> {
        let name = self.up(name);
        let f = self.frames.last()?;
        let in_scope = f.scopes.iter().rposition(|s| s.cursors.iter().any(|c| c.name == name));
        match in_scope {
            Some(si) => self.frames.last_mut()?.scopes[si].cursors.iter_mut().find(|c| c.name == name),
            None => {
                let p = f.package.clone()?;
                self.globals.get_mut(&p)?.cursors.iter_mut().find(|c| c.name == name)
            }
        }
    }

    fn cursor_error(&self, name: &str) -> Raise {
        Raise::Stop(format!("{name}: unknown cursor"))
    }

    /// OPEN (or FOR r IN c(args)): run the cursor's query now.
    fn open_cursor(&mut self, name: &str, args: &[String], query: Option<&str>) -> R<OpenCur> {
        let up = self.up(name);
        let (params, decl_query) = match self.cursor(&up) {
            Some(c) => (c.params.clone(), c.query.clone()),
            None if query.is_some() => {
                // OPEN refcur FOR …: a cursor variable.
                (vec![], String::new())
            }
            None => return Err(self.cursor_error(name)),
        };
        if self.cursor(&up).is_some_and(|c| c.open.is_some()) {
            return Err(Exc { name: "CURSOR_ALREADY_OPEN".into(), code: -6511, message: "ORA-06511: PL/SQL: cursor already open".into() }.into());
        }
        let q = query.map(str::to_string).unwrap_or(decl_query);
        // Cursor parameters are variables while the query is bound.
        let mut ps = Scope { name: "cursor parameters".into(), ..Default::default() };
        for (i, p) in params.iter().enumerate() {
            let v = match args.get(i) {
                Some(a) => self.eval(a)?,
                None => match &p.default {
                    Some(d) => self.eval(d)?,
                    None => V::Null,
                },
            };
            ps.vars.push(Var { name: self.up(&p.name), ty: p.ty.clone(), value: v, constant: true });
        }
        self.frames.last_mut().unwrap().scopes.push(ps);
        let rs = self.read(&q, &[], self.max_rows, None);
        self.frames.last_mut().unwrap().scopes.pop();
        let rs = rs?;
        let oc = OpenCur { columns: rs.columns, rows: rs.rows, pos: 0, found: None };
        match self.cursor_mut(&up) {
            Some(c) => c.open = Some(oc.clone()),
            None => {
                let c = Cursor { name: up, params: vec![], query: q, open: Some(oc.clone()) };
                self.top_scope().cursors.push(c);
            }
        }
        Ok(oc)
    }

    fn fetch(&mut self, cursor: &str, into: &[String], bulk: bool, limit: Option<usize>) -> R<Flow> {
        let dialect = self.dialect;
        let c = self.cursor_mut(cursor).ok_or_else(|| Raise::Stop(format!("{cursor}: unknown cursor")))?;
        let Some(o) = c.open.as_mut() else {
            return Err(Exc { name: "INVALID_CURSOR".into(), code: -1001, message: "ORA-01001: invalid cursor".into() }.into());
        };
        let cols = o.columns.clone();
        if bulk {
            // LIMIT n: the next n rows (an empty batch at the end).
            let end = limit.map(|n| (o.pos + n).min(o.rows.len())).unwrap_or(o.rows.len());
            let rest: Vec<Vec<V>> = o.rows[o.pos..end].to_vec();
            o.pos = end;
            o.found = Some(!rest.is_empty());
            return self.assign_rows(into, &cols, &rest, true).map(|_| Flow::Next);
        }
        if o.pos >= o.rows.len() {
            o.found = Some(false);
            if dialect == Dialect::MySql {
                return Err(Exc { name: "NOT FOUND".into(), code: 1329, message: "No data - zero rows fetched, selected, or processed".into() }.into());
            }
            return Ok(Flow::Next);
        }
        let row = o.rows[o.pos].clone();
        o.pos += 1;
        o.found = Some(true);
        self.assign_rows(into, &cols, &[row], false)?;
        Ok(Flow::Next)
    }

    /// INTO targets ← rows: one record target takes the whole row; else
    /// positional. `bulk`: each target becomes a collection.
    fn assign_rows(&mut self, into: &[String], cols: &[String], rows: &[Vec<V>], bulk: bool) -> R<()> {
        if into.is_empty() {
            return Ok(());
        }
        let as_rec = |row: &Vec<V>| V::Rec(cols.iter().cloned().zip(row.iter().cloned()).collect());
        if into.len() == 1 && cols.len() > 1 {
            let v = if bulk { V::List(rows.iter().map(as_rec).collect()) } else { rows.first().map(as_rec).unwrap_or(V::Null) };
            return self.assign(&into[0], v);
        }
        for (i, t) in into.iter().enumerate() {
            let v = if bulk { V::List(rows.iter().map(|r| r.get(i).cloned().unwrap_or(V::Null)).collect()) } else { rows.first().and_then(|r| r.get(i)).cloned().unwrap_or(V::Null) };
            self.assign(t, v)?;
        }
        Ok(())
    }

    // ------------------------------------------------------------ expressions

    /// Evaluate a PL/SQL expression.
    pub fn eval(&mut self, expr: &str) -> R<V> {
        let (expr, tmp) = self.call_functions(expr)?;
        let r = (|| {
            if let Some(v) = value::eval_local(&expr, self.dialect, &|n| self.lookup(n)) {
                return Ok(v);
            }
            let (sql, binds) = self.bind_text(&expr, &HashSet::new(), None, true);
            // MySQL: the value as a variable holds it — `7 / 2` is
            // 3.500000000 there (a SELECT only shows 3.5000).
            if self.dialect == Dialect::MySql {
                self.db.query(&format!("SET @kw_sim_value = ({sql})"), &binds, 1).map_err(|e| self.db_exc(e))?;
                let rs = self.db.query("SELECT @kw_sim_value", &[], 1).map_err(|e| self.db_exc(e))?;
                return Ok(rs.rows.into_iter().next().and_then(|r| r.into_iter().next()).unwrap_or(V::Null));
            }
            let q = match self.dialect {
                Dialect::Oracle => format!("SELECT {sql} FROM dual"),
                Dialect::MySql | Dialect::Postgres | Dialect::Sqlite | Dialect::SqlServer => format!("SELECT {sql}"),
            };
            let rs = self.db.query(&q, &binds, 1).map_err(|e| self.db_exc(e))?;
            Ok(rs.rows.into_iter().next().and_then(|r| r.into_iter().next()).unwrap_or(V::Null))
        })();
        if tmp {
            self.frames.last_mut().map(|f| f.scopes.pop());
        }
        r
    }

    /// Evaluate a condition: `Some(true)`, `Some(false)` or `None` (NULL).
    pub fn cond(&mut self, expr: &str) -> R<Option<bool>> {
        let (expr, tmp) = self.call_functions(expr)?;
        let r = (|| {
            if let Some(v) = value::eval_local(&expr, self.dialect, &|n| self.lookup(n)) {
                return Ok(v.truth());
            }
            let (sql, binds) = self.bind_text(&expr, &HashSet::new(), None, true);
            let q = match self.dialect {
                Dialect::Oracle => format!("SELECT CASE WHEN ({sql}) THEN 1 WHEN NOT ({sql}) THEN 0 END FROM dual"),
                Dialect::MySql | Dialect::Postgres | Dialect::Sqlite | Dialect::SqlServer => format!("SELECT ({sql})"),
            };
            // The condition text appears twice for Oracle: bind twice.
            let binds = if self.dialect == Dialect::Oracle { [binds.clone(), binds].concat() } else { binds };
            let q = if self.dialect == Dialect::Oracle { renumber(&q) } else { q };
            let rs = self.db.query(&q, &binds, 1).map_err(|e| self.db_exc(e))?;
            Ok(rs.rows.into_iter().next().and_then(|r| r.into_iter().next()).unwrap_or(V::Null).truth())
        })();
        if tmp {
            self.frames.last_mut().map(|f| f.scopes.pop());
        }
        r
    }

    fn equal(&mut self, a: &V, b: &V) -> R<bool> {
        if a.is_null() || b.is_null() {
            return Ok(false);
        }
        Ok(match (a.as_f64(), b.as_f64()) {
            (Some(x), Some(y)) if matches!(a, V::Num(_)) || matches!(b, V::Num(_)) => x == y,
            _ => a.text() == b.text(),
        })
    }

    /// What looks like a call but is a collection's: a constructor
    /// (`num_list(10, 20)`), an element (`items(i)`, `prices('tea')`) or a
    /// method (`items.EXISTS(3)`, `.PRIOR(k)`, `.NEXT(k)`). None: a real call.
    fn collection_call(&mut self, name: &str, args: &str) -> R<Option<V>> {
        let up = name.trim().to_ascii_uppercase();
        if self.var(up.split('.').next().unwrap_or("")).is_none() && self.type_def(&up) == Some(&TypeDef::Coll) {
            let mut l = vec![];
            for a in split_top(args) {
                if !a.trim().is_empty() {
                    l.push(self.eval(&a)?);
                }
            }
            return Ok(Some(V::List(l)));
        }
        if let Some((base, m)) = up.rsplit_once('.')
            && matches!(m, "EXISTS" | "PRIOR" | "NEXT")
            && let Some(coll) = self.lookup(base).filter(|v| matches!(v, V::List(_) | V::Map(_)))
        {
            let k = self.eval(args)?;
            let keys: Vec<V> = match &coll {
                V::List(l) => (1..=l.len()).map(V::num).collect(),
                V::Map(m) => m.iter().map(|(k, _)| key_value(k)).collect(),
                _ => vec![],
            };
            let at = keys.iter().position(|x| x.text() == k.text());
            return Ok(Some(match m {
                "EXISTS" => V::Bool(at.is_some()),
                "PRIOR" => {
                    let i = at.unwrap_or_else(|| keys.iter().take_while(|x| value::key_order(&x.text(), &k.text()).is_lt()).count());
                    if i == 0 { V::Null } else { keys[i - 1].clone() }
                }
                _ => {
                    let i = at.map(|i| i + 1).unwrap_or_else(|| keys.iter().take_while(|x| !value::key_order(&x.text(), &k.text()).is_gt()).count());
                    keys.get(i).cloned().unwrap_or(V::Null)
                }
            }));
        }
        match self.lookup(&up) {
            Some(V::List(l)) => {
                let i = self.eval(args)?.as_i64().unwrap_or(0);
                match usize::try_from(i).ok().filter(|i| *i >= 1).and_then(|i| l.get(i - 1)) {
                    Some(v) => Ok(Some(v.clone())),
                    None => Err(exc("SUBSCRIPT_BEYOND_COUNT", -6533, "ORA-06533: Subscript beyond count")),
                }
            }
            Some(V::Map(m)) => {
                let k = self.eval(args)?.text();
                match m.iter().find(|(x, _)| *x == k) {
                    Some((_, v)) => Ok(Some(v.clone())),
                    None => Err(exc("NO_DATA_FOUND", 100, "ORA-01403: no data found")),
                }
            }
            Some(V::Null) if self.var(&up).is_some() && self.declared_type(&up).and_then(|t| self.type_def(&t).cloned()) == Some(TypeDef::Coll) => {
                Err(exc("COLLECTION_IS_NULL", -6531, "ORA-06531: Reference to uninitialized collection"))
            }
            _ => Ok(None),
        }
    }

    /// The package of the running frame, when it has a function `name`
    /// (upper case) of its own.
    fn package_function(&self, name: &str) -> Option<String> {
        let pkg = self.frames.last()?.package.clone()?;
        let has = self.sources.iter().flat_map(|l| l.units.iter()).filter(|u| u.name.eq_ignore_ascii_case(&pkg)).any(|u| u.subs.iter().any(|s| s.kind == SubKind::Function && s.name.eq_ignore_ascii_case(name)));
        has.then_some(pkg)
    }

    /// A handler of the current frame catches MySQL's NOT FOUND.
    fn handles_not_found(&self) -> bool {
        let e = Exc { name: "NOT FOUND".into(), code: 1329, message: String::new() };
        self.frames.last().is_some_and(|f| f.scopes.iter().flat_map(|s| s.handlers.iter()).any(|h| handler_matches(h, &e, self.dialect)))
    }

    /// The declared type of a variable in scope.
    fn declared_type(&self, name: &str) -> Option<String> {
        let f = self.frames.last()?;
        f.scopes.iter().rev().flat_map(|s| s.vars.iter()).find(|v| v.name == name).map(|v| v.ty.clone())
    }

    /// Calls to user functions inside an expression are simulated (stepped
    /// into), their results put in temporary variables `__F1…` in a scope
    /// the caller pops. Returns the rewritten expression and whether that
    /// scope was pushed.
    fn call_functions(&mut self, expr: &str) -> R<(String, bool)> {
        let toks = lex::tokenize(expr, self.dialect);
        let mut calls: Vec<(usize, usize, String, String)> = vec![]; // (start byte, end byte, name, args text)
        let mut i = 0;
        while i < toks.len() {
            let t = toks[i];
            if matches!(t.kind, Tok::Word | Tok::QuotedId) && !(i > 0 && toks[i - 1].is_op(expr, ".")) {
                let mut j = i + 1;
                let mut name = t.text(expr).to_string();
                while j + 1 < toks.len() && toks[j].is_op(expr, ".") && matches!(toks[j + 1].kind, Tok::Word | Tok::QuotedId) {
                    name.push('.');
                    name.push_str(toks[j + 1].text(expr));
                    j += 2;
                }
                if j < toks.len() && toks[j].is_op(expr, "(") && !BUILTINS.iter().any(|b| b.eq_ignore_ascii_case(&name)) && !name.to_ascii_uppercase().starts_with("DBMS_") && !name.to_ascii_uppercase().starts_with("UTL_") {
                    // matching paren
                    let mut depth = 0;
                    let mut k = j;
                    while k < toks.len() {
                        if toks[k].is_op(expr, "(") {
                            depth += 1;
                        } else if toks[k].is_op(expr, ")") {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        k += 1;
                    }
                    if k < toks.len() {
                        let args = expr[toks[j].end..toks[k].start].to_string();
                        calls.push((t.start, toks[k].end, name, args));
                        i = k + 1;
                        continue;
                    }
                }
                i = j;
                continue;
            }
            i += 1;
        }
        if calls.is_empty() {
            return Ok((expr.to_string(), false));
        }
        // Resolve; leave unknown functions to the database.
        let mut out = String::new();
        let mut last = 0;
        let mut tmp = Scope { name: "function results".into(), ..Default::default() };
        let mut any = false;
        for (a, b, name, args) in calls {
            // num_list(1, 2), items(i), prices('tea'), items.EXISTS(3)…
            if let Some(v) = self.collection_call(&name, &args)? {
                let var = format!("__F{}", tmp.vars.len() + 1);
                tmp.vars.push(Var { name: var.clone(), ty: v.type_name().into(), value: v, constant: true });
                out.push_str(&expr[last..a]);
                out.push_str(&var);
                last = b;
                any = true;
                continue;
            }
            let sub = match self.local_sub(&name) {
                Some(s) => {
                    let f = self.frames.last().unwrap();
                    Some((f.src.clone(), f.unit, s))
                }
                None => self.resolve(&name)?.map(|(src, u, si)| {
                    let s = src.units[u].subs[si].clone();
                    (src, u, s)
                }),
            };
            let Some((src, unit, sub)) = sub.filter(|(_, _, s)| s.kind == SubKind::Function) else { continue };
            let mut vals = vec![];
            for a in split_top(&args) {
                let (n, e) = named_arg(&a);
                vals.push((n, self.eval(&e)?));
            }
            let pkg = self.frames.last().and_then(|f| f.package.clone());
            let (r, _) = self.call(src, unit, &sub, vals, pkg)?;
            let var = format!("__F{}", tmp.vars.len() + 1);
            tmp.vars.push(Var { name: var.clone(), ty: "function result".into(), value: r.unwrap_or(V::Null), constant: true });
            out.push_str(&expr[last..a]);
            out.push_str(&var);
            last = b;
            any = true;
        }
        if !any {
            return Ok((expr.to_string(), false));
        }
        out.push_str(&expr[last..]);
        self.frames.last_mut().unwrap().scopes.push(tmp);
        Ok((out, true))
    }

    /// Replace variable references in `text` by `:n` placeholders (values in
    /// order). `columns`: names that are columns of the statement's tables —
    /// left alone (in SQL a column wins over a variable). `dyn_binds`: values
    /// for `:x` placeholders already in the text (EXECUTE IMMEDIATE … USING).
    pub fn bind_text(&mut self, text: &str, columns: &HashSet<String>, dyn_binds: Option<&[V]>, expr_ctx: bool) -> (String, Vec<V>) {
        let toks = lex::tokenize(text, self.dialect);
        let mut out = String::with_capacity(text.len());
        let mut binds: Vec<V> = vec![];
        let mut last = 0;
        let mut dyn_i = 0;
        let mut i = 0;
        let oracle = self.dialect == Dialect::Oracle;
        let emit = |out: &mut String, binds: &mut Vec<V>, v: V| {
            match v {
                V::Bool(b) if oracle => out.push_str(if b { "(1=1)" } else { "(1=0)" }),
                V::Date(s) if oracle => {
                    binds.push(V::Str(s.clone()));
                    let fmt = if s.contains('.') { "TO_TIMESTAMP(:{n}, 'YYYY-MM-DD HH24:MI:SS.FF')" } else { "TO_DATE(:{n}, 'YYYY-MM-DD HH24:MI:SS')" };
                    out.push_str(&fmt.replace("{n}", &binds.len().to_string()));
                }
                V::Bool(b) => {
                    binds.push(V::num(b as i32));
                    out.push_str(&format!(":{}", binds.len()));
                }
                v => {
                    binds.push(v);
                    out.push_str(&format!(":{}", binds.len()));
                }
            }
        };
        while i < toks.len() {
            let t = toks[i];
            let prev_dot = i > 0 && (toks[i - 1].is_op(text, ".") || toks[i - 1].is_op(text, "%"));
            if t.kind == Tok::Bind {
                // :NEW.col / :OLD.col (triggers) or a dynamic-SQL placeholder.
                let mut j = i + 1;
                let mut name = t.text(text)[1..].to_string();
                while j + 1 < toks.len() && toks[j].is_op(text, ".") && toks[j + 1].kind == Tok::Word {
                    name.push('.');
                    name.push_str(toks[j + 1].text(text));
                    j += 2;
                }
                let v = match dyn_binds {
                    Some(d) => {
                        dyn_i += 1;
                        d.get(dyn_i - 1).cloned()
                    }
                    None => self.lookup(&name),
                };
                if let Some(v) = v {
                    out.push_str(&text[last..t.start]);
                    emit(&mut out, &mut binds, v);
                    last = toks[j - 1].end;
                    i = j;
                    continue;
                }
                i += 1;
                continue;
            }
            if matches!(t.kind, Tok::Word | Tok::QuotedId) && !prev_dot {
                // Gather name(.name)* and an optional %ATTR.
                let mut j = i + 1;
                let mut name = t.text(text).to_string();
                while j + 1 < toks.len() && toks[j].is_op(text, ".") && matches!(toks[j + 1].kind, Tok::Word | Tok::QuotedId) {
                    name.push('.');
                    name.push_str(toks[j + 1].text(text));
                    j += 2;
                }
                if j + 1 < toks.len() && toks[j].is_op(text, "%") && toks[j + 1].kind == Tok::Word {
                    name.push('%');
                    name.push_str(toks[j + 1].text(text));
                    j += 2;
                }
                let is_call = j < toks.len() && toks[j].is_op(text, "(");
                let up = name.to_ascii_uppercase();
                let first = up.split(['.', '%']).next().unwrap_or("").to_string();
                // seq.NEXTVAL / seq.CURRVAL: simulated.
                if let Some(seqname) = up.strip_suffix(".NEXTVAL").or_else(|| up.strip_suffix(".CURRVAL")) {
                    let next = up.ends_with("NEXTVAL");
                    let v = self.sequence(seqname, next);
                    out.push_str(&text[last..t.start]);
                    emit(&mut out, &mut binds, v);
                    last = toks[j - 1].end;
                    i = j;
                    continue;
                }
                // A function of the running package called in SQL without its
                // package's name (Oracle allows it there): named in full, so
                // the database finds it.
                if is_call
                    && !name.contains('.')
                    && !BUILTINS.contains(&up.as_str())
                    && !columns.contains(&up)
                    && let Some(pkg) = self.package_function(&up)
                {
                    out.push_str(&text[last..t.start]);
                    out.push_str(&format!("{pkg}.{name}"));
                    last = t.end;
                    i += 1;
                    continue;
                }
                // MySQL ROW_COUNT(): the simulated count (the database saw no write).
                if is_call && up == "ROW_COUNT" && self.dialect == Dialect::MySql && j + 1 < toks.len() && toks[j + 1].is_op(text, ")") {
                    out.push_str(&text[last..t.start]);
                    emit(&mut out, &mut binds, V::num(self.row_count));
                    last = toks[j + 1].end;
                    i = j + 2;
                    continue;
                }
                // A collection's element in SQL (`WHERE id = v_ids(i)`): its value.
                if is_call && matches!(self.lookup(&name), Some(V::List(_) | V::Map(_))) {
                    let mut depth = 0;
                    let mut k = j;
                    while k < toks.len() {
                        if toks[k].is_op(text, "(") {
                            depth += 1;
                        } else if toks[k].is_op(text, ")") {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        k += 1;
                    }
                    if k < toks.len() {
                        let args = text[toks[j].end..toks[k].start].to_string();
                        let v = match self.collection_call(&name, &args) {
                            Ok(Some(v)) => v,
                            Ok(None) => V::Null,
                            Err(e) => {
                                self.bind_error.get_or_insert(e);
                                V::Null
                            }
                        };
                        out.push_str(&text[last..t.start]);
                        emit(&mut out, &mut binds, v);
                        last = toks[k].end;
                        i = k + 1;
                        continue;
                    }
                }
                let column = !expr_ctx && !name.contains('.') && !name.contains('%') && columns.contains(&up);
                if !is_call && !column && !BUILTINS.contains(&up.as_str()) || matches!(up.as_str(), "SQLCODE" | "SQLERRM") {
                    let known = self.var(&first).is_some() || up.contains('%') || matches!(up.as_str(), "SQLCODE" | "SQLERRM") || (name.contains('.') && self.globals.contains_key(&first)) || first.starts_with('@');
                    if known && let Some(v) = self.lookup(&name) && !matches!(v, V::Rec(_) | V::List(_)) {
                        out.push_str(&text[last..t.start]);
                        emit(&mut out, &mut binds, v);
                        last = toks[j - 1].end;
                        i = j;
                        continue;
                    }
                }
                i = j;
                continue;
            }
            i += 1;
        }
        out.push_str(&text[last..]);
        (out, binds)
    }

    fn sequence(&mut self, name: &str, next: bool) -> V {
        let key = name.to_string();
        if !self.seq.contains_key(&key) {
            let start = self.db.sequence_start(name).ok().flatten().unwrap_or(1);
            self.seq.insert(key.clone(), start - 1);
        }
        let n = self.seq.get_mut(&key).unwrap();
        if next && !self.seq_peek {
            *n += 1;
        }
        V::num(*n)
    }

    fn db_exc(&self, e: DbError) -> Raise {
        let code = e.code.as_deref().and_then(|c| c.trim_start_matches("ORA").trim_start_matches('-').parse::<i64>().ok());
        match self.dialect {
            Dialect::Oracle => {
                let c = code.map(|c| -c).unwrap_or(-20000);
                let name = predefined(c).map(str::to_string).unwrap_or_else(|| format!("ORA{c:06}"));
                Exc { name, code: c, message: e.message }.into()
            }
            Dialect::MySql | Dialect::Postgres | Dialect::Sqlite | Dialect::SqlServer => Exc { name: "SQLEXCEPTION".into(), code: code.unwrap_or(1105), message: e.message }.into(),
        }
    }

    // ------------------------------------------------------------ SQL

    /// Columns of every table a statement references (for name resolution).
    fn statement_columns(&mut self, sql: &str) -> HashSet<String> {
        let mut set = HashSet::new();
        for a in access::tables(sql, self.dialect) {
            for c in self.table_columns(&a.table) {
                set.insert(c.to_ascii_uppercase());
            }
        }
        set
    }

    /// Run a read-only query with variables bound; report a Read event.
    fn read(&mut self, sql: &str, extra: &[V], max: usize, dyn_binds: Option<&[V]>) -> R<Rows> {
        let cols = self.statement_columns(sql);
        let (q, mut binds) = self.bind_text(sql, &cols, dyn_binds, false);
        binds.extend_from_slice(extra);
        let rs = self.db.query(&q, &binds, max + 1).map_err(|e| self.db_exc(e))?;
        let tables: Vec<String> = access::tables(sql, self.dialect).into_iter().map(|a| a.table).collect();
        let stale: Vec<String> = tables.iter().filter(|t| self.written.contains(&t.to_ascii_uppercase())).cloned().collect();
        let more = rs.rows.len() > max;
        let mut rows = rs.clone();
        rows.rows.truncate(max);
        let at = self.loc();
        let count = rows.rows.len();
        self.event(Event::Read { at, tables, sql: render(&q, &binds, self.dialect), rows: preview(&rows), count, more, stale });
        Ok(rows)
    }

    fn exec_sql(&mut self, q: &Sql, dyn_binds: Option<&[V]>) -> R<Flow> {
        match q.verb {
            Verb::Select => {
                let max = if q.bulk || q.into.is_empty() { self.max_rows } else { 2 };
                let rs = self.read(&q.query, &[], max, dyn_binds)?;
                if q.into.is_empty() {
                    self.row_count = -1;
                }
                let n = rs.rows.len();
                {
                    let f = self.frames.last_mut().unwrap();
                    f.sql.rowcount = Some(n as i64);
                    f.sql.found = Some(n > 0);
                }
                if q.into.is_empty() {
                    // MySQL: a result set returned to the caller.
                    let at = self.loc();
                    let mut text = format!("result set: {n} row(s)");
                    for r in rs.rows.iter().take(5) {
                        let cells: Vec<String> = rs.columns.iter().zip(r).map(|(c, v)| format!("{c} = {}", v.text())).collect();
                        text.push_str(&format!("\n  {}", cells.join(", ")));
                    }
                    self.event(Event::Output { at: Some(at), text });
                    return Ok(Flow::Next);
                }
                if !q.bulk {
                    // MySQL: no row is a warning (1329) — the variables keep
                    // their values — unless a handler for NOT FOUND is there.
                    if n == 0 && self.dialect == Dialect::MySql && !self.handles_not_found() {
                        let at = self.loc();
                        self.event(Event::Skipped { at, what: "no row: the INTO variables keep their values (warning 1329)".into() });
                        return Ok(Flow::Next);
                    }
                    if n == 0 {
                        return Err(match self.dialect {
                            Dialect::Oracle => Exc { name: "NO_DATA_FOUND".into(), code: 100, message: "ORA-01403: no data found".into() },
                            Dialect::MySql | Dialect::Postgres | Dialect::Sqlite | Dialect::SqlServer => Exc { name: "NOT FOUND".into(), code: 1329, message: "No data - zero rows fetched, selected, or processed".into() },
                        }
                        .into());
                    }
                    if n > 1 {
                        return Err(match self.dialect {
                            Dialect::Oracle => Exc { name: "TOO_MANY_ROWS".into(), code: -1422, message: "ORA-01422: exact fetch returns more than requested number of rows".into() },
                            Dialect::MySql | Dialect::Postgres | Dialect::Sqlite | Dialect::SqlServer => Exc { name: "SQLEXCEPTION".into(), code: 1172, message: "Result consisted of more than one row".into() },
                        }
                        .into());
                    }
                }
                self.assign_rows(&q.into, &rs.columns, &rs.rows, q.bulk)?;
                Ok(Flow::Next)
            }
            Verb::Other => {
                let at = self.loc();
                self.event(Event::Skipped { at, what: format!("not executed: {}", one_line(&q.text, 120)) });
                Ok(Flow::Next)
            }
            _ => self.simulate_write(q, dyn_binds),
        }
    }

    /// INSERT / UPDATE / DELETE / MERGE: preview, never execute.
    fn simulate_write(&mut self, q: &Sql, dyn_binds: Option<&[V]>) -> R<Flow> {
        let d = self.dialect;
        let all = access::tables(&q.query, d);
        let target = all.iter().find(|a| a.write).map(|a| a.table.clone()).unwrap_or_else(|| "?".into());
        let reads: Vec<String> = all.iter().filter(|a| !a.write).map(|a| a.table.clone()).collect();
        let toks = lex::tokenize(&q.query, d);
        let src = q.query.as_str();
        let top = |w: &str| -> Option<usize> {
            let mut depth = 0;
            for (k, t) in toks.iter().enumerate() {
                if t.is_op(src, "(") {
                    depth += 1;
                } else if t.is_op(src, ")") {
                    depth -= 1;
                } else if depth == 0 && t.is(src, w) {
                    return Some(k);
                }
            }
            None
        };
        let tail = |k: usize| src[toks[k].start..].to_string();
        let span = |a: usize, b: usize| if a < b { src[toks[a].start..toks[b - 1].end].to_string() } else { String::new() };
        let mut rows = Rows::default();
        let mut count: Option<usize> = None;
        let mut note = String::new();
        let mut shown_sql = String::new();
        let cols = self.statement_columns(&q.query);
        let fetch = |sim: &mut Sim, sql: &str, max: usize| -> R<Rows> {
            let (s, binds) = sim.bind_text(sql, &cols, dyn_binds, false);
            let rs = sim.db.query(&s, &binds, max).map_err(|e| sim.db_exc(e))?;
            Ok(rs)
        };
        match q.verb {
            Verb::Insert | Verb::Replace => {
                // INSERT INTO t [(cols)] VALUES (…) | SELECT …
                let into_at = top("INTO").map(|k| k + 1).unwrap_or(1);
                let values_at = top("VALUES").or_else(|| top("VALUE"));
                let select_at = top("SELECT").or_else(|| top("WITH"));
                // column list: (a, b) right after the table name
                let mut colnames: Vec<String> = vec![];
                if let Some(p) = (into_at..toks.len()).find(|&k| toks[k].is_op(src, "(")).filter(|&p| values_at.is_none_or(|v| p < v) && select_at.is_none_or(|s| p < s)) {
                    let close = (p..toks.len()).find(|&k| toks[k].is_op(src, ")")).unwrap_or(toks.len());
                    colnames = split_top(&span(p + 1, close)).into_iter().map(|c| c.trim_matches('"').trim_matches('`').to_ascii_uppercase()).collect();
                }
                if colnames.is_empty() {
                    colnames = self.table_columns(&target).into_iter().map(|c| c.to_ascii_uppercase()).collect();
                }
                if let Some(v) = values_at {
                    let open = (v..toks.len()).find(|&k| toks[k].is_op(src, "(")).unwrap_or(v);
                    let mut depth = 0;
                    let mut close = open;
                    for (k, t) in toks.iter().enumerate().skip(open) {
                        if t.is_op(src, "(") {
                            depth += 1;
                        } else if t.is_op(src, ")") {
                            depth -= 1;
                            if depth == 0 {
                                close = k;
                                break;
                            }
                        }
                    }
                    let exprs = span(open + 1, close);
                    let sel = match d {
                        Dialect::Oracle => format!("SELECT {exprs} FROM dual"),
                        Dialect::MySql | Dialect::Postgres | Dialect::Sqlite | Dialect::SqlServer => format!("SELECT {exprs}"),
                    };
                    let (s, binds) = self.bind_text(&sel, &HashSet::new(), dyn_binds, false);
                    shown_sql = render(&s, &binds, d);
                    let rs = self.db.query(&s, &binds, 1).map_err(|e| self.db_exc(e))?;
                    let ncols = rs.rows.first().map(|r| r.len()).unwrap_or(0);
                    rows = Rows { columns: (0..ncols).map(|i| colnames.get(i).cloned().unwrap_or_else(|| format!("COL{}", i + 1))).collect(), rows: rs.rows };
                    count = Some(1);
                } else if let Some(s) = select_at {
                    let sub = tail(s);
                    let rs = fetch(self, &sub, 1001)?;
                    count = Some(rs.rows.len().min(1000));
                    if rs.rows.len() > 1000 {
                        note = "more than 1000 rows".into();
                    }
                    rows = Rows { columns: (0..rs.columns.len()).map(|i| colnames.get(i).cloned().unwrap_or_else(|| rs.columns[i].clone())).collect(), rows: rs.rows.into_iter().take(1000).collect() };
                } else {
                    note = "INSERT form not previewed".into();
                }
            }
            Verb::Update => {
                if let Some(set_at) = top("SET") {
                    let where_at = top("WHERE");
                    let table_part = span(1, set_at);
                    let end = where_at.or_else(|| top("RETURNING")).unwrap_or(toks.len());
                    let set_text = span(set_at + 1, end);
                    let qual = alias_of(&table_part, d).unwrap_or_else(|| target.clone());
                    let mut new_cols = vec![];
                    for a in split_top(&set_text) {
                        if let Some((c, e)) = a.split_once('=')
                            && !c.trim().starts_with('(')
                        {
                            new_cols.push(format!("({}) AS \"→{}\"", e.trim(), c.trim().rsplit('.').next().unwrap_or("").trim_matches('"').trim_matches('`').to_ascii_uppercase()));
                        }
                    }
                    let wh = where_at.map(|w| format!(" {}", span(w, toks.len()))).unwrap_or_default();
                    let wh = strip_returning(&wh);
                    let extra = if new_cols.is_empty() { String::new() } else { format!(", {}", new_cols.join(", ")) };
                    let sel = format!("SELECT {qual}.*{extra} FROM {table_part}{wh}");
                    let sel = if d == Dialect::MySql { sel.replace("\"→", "`→").replace("\"", "`") } else { sel };
                    let (s, binds) = self.bind_text(&sel, &cols, dyn_binds, false);
                    shown_sql = render(&s, &binds, d);
                    let rs = self.db.query(&s, &binds, 1001).map_err(|e| self.db_exc(e))?;
                    count = Some(rs.rows.len().min(1000));
                    if rs.rows.len() > 1000 {
                        note = "more than 1000 rows".into();
                    }
                    rows = Rows { columns: rs.columns, rows: rs.rows.into_iter().take(1000).collect() };
                }
            }
            Verb::Delete => {
                let from_at = top("FROM").map(|k| k + 1).unwrap_or(1);
                let where_at = top("WHERE");
                let table_part = span(from_at, where_at.unwrap_or(toks.len()));
                let wh = where_at.map(|w| format!(" {}", span(w, toks.len()))).unwrap_or_default();
                let sel = format!("SELECT * FROM {}{}", strip_returning(&table_part), strip_returning(&wh));
                let (s, binds) = self.bind_text(&sel, &cols, dyn_binds, false);
                shown_sql = render(&s, &binds, d);
                let rs = self.db.query(&s, &binds, 1001).map_err(|e| self.db_exc(e))?;
                count = Some(rs.rows.len().min(1000));
                rows = Rows { columns: rs.columns, rows: rs.rows.into_iter().take(1000).collect() };
            }
            Verb::Merge => {
                // MERGE INTO t [a] USING src [s] ON (cond) WHEN [NOT] MATCHED …:
                // the source rows that would merge — all of them with both
                // clauses, else those that do (or do not) match.
                if let (Some(using_at), Some(on_at)) = (top("USING"), top("ON")) {
                    let into_at = top("INTO").map(|k| k + 1).unwrap_or(1);
                    let when_at = top("WHEN").unwrap_or(toks.len());
                    let (target_part, src_part, cond) = (span(into_at, using_at), span(using_at + 1, on_at), span(on_at + 1, when_at));
                    let up = q.query.to_ascii_uppercase();
                    let (matched, not_matched) = (up.contains("WHEN MATCHED"), up.contains("WHEN NOT MATCHED"));
                    let filter = match (matched, not_matched) {
                        (true, false) => format!(" WHERE EXISTS (SELECT 1 FROM {target_part} WHERE {cond})"),
                        (false, true) => format!(" WHERE NOT EXISTS (SELECT 1 FROM {target_part} WHERE {cond})"),
                        _ => String::new(),
                    };
                    let sel = format!("SELECT * FROM {src_part}{filter}");
                    let (s, binds) = self.bind_text(&sel, &cols, dyn_binds, false);
                    shown_sql = render(&s, &binds, d);
                    let rs = self.db.query(&s, &binds, 1001).map_err(|e| self.db_exc(e))?;
                    count = Some(rs.rows.len().min(1000));
                    rows = Rows { columns: rs.columns, rows: rs.rows.into_iter().take(1000).collect() };
                } else {
                    note = "MERGE is reported, not previewed".into();
                }
            }
            _ => note = "reported, not previewed".into(),
        }
        // What is shown: the statement itself with its values (the
        // sequence values are the ones the preview drew).
        let preview_sql = std::mem::take(&mut shown_sql);
        self.seq_peek = true;
        let (s, binds) = self.bind_text(&q.query, &cols, dyn_binds, false);
        self.seq_peek = false;
        shown_sql = render(&s, &binds, d);
        // RETURNING … INTO: from the previewed row.
        if !q.into.is_empty() {
            let vals: Vec<V> = q
                .returning
                .iter()
                .map(|r| {
                    let c = r.trim().rsplit('.').next().unwrap_or("").trim_matches('"').to_ascii_uppercase();
                    let i = rows.columns.iter().position(|x| x.eq_ignore_ascii_case(&c));
                    i.and_then(|i| rows.rows.first().and_then(|row| row.get(i))).cloned().unwrap_or(V::Null)
                })
                .collect();
            for (t, v) in q.into.iter().zip(vals) {
                self.assign(t, v)?;
            }
        }
        {
            let f = self.frames.last_mut().unwrap();
            f.sql.rowcount = count.map(|c| c as i64);
            f.sql.found = count.map(|c| c > 0);
        }
        self.row_count = count.map(|c| c as i64).unwrap_or(0);
        let triggers = self.db.triggers(&target).unwrap_or_default();
        self.pending.push(target.clone());
        self.written.insert(target.to_ascii_uppercase());
        let at = self.loc();
        self.event(Event::Write { at, table: target, verb: q.verb, sql: shown_sql, preview: preview_sql, rows: preview(&rows), count, note, reads, triggers });
        Ok(Flow::Next)
    }

    fn exec_immediate(&mut self, sql: &str, into: &[String], using: &[String]) -> R<Flow> {
        let text = self.eval(sql)?.text();
        let mut binds = vec![];
        for u in using {
            binds.push(self.eval(u)?);
        }
        self.exec_dynamic(&text, into, binds)
    }

    /// A dynamic statement's text, run as if written in the program, its
    /// `:x` placeholders taking `binds` in order.
    fn exec_dynamic(&mut self, text: &str, into: &[String], binds: Vec<V>) -> R<Flow> {
        let stmt = parse::parse(text, self.dialect).ok().and_then(|u| u.into_iter().next()).and_then(|u| u.body).and_then(|b| b.body.into_iter().next());
        match stmt.map(|s| s.kind) {
            Some(StmtKind::Sql(mut q)) => {
                if q.verb == Verb::Select && !into.is_empty() {
                    q.into = into.to_vec();
                }
                self.exec_sql(&q, Some(&binds))
            }
            _ => {
                let at = self.loc();
                self.event(Event::Skipped { at, what: format!("dynamic statement not executed: {}", one_line(text, 160)) });
                Ok(Flow::Next)
            }
        }
    }

    fn exec_call(&mut self, name: &str, args: &[(Option<String>, String)], _line: u32) -> R<Flow> {
        let up = self.up(name);
        // A collection's EXTEND / TRIM / DELETE.
        if let Some((base, m)) = up.rsplit_once('.')
            && matches!(m, "EXTEND" | "TRIM" | "DELETE")
            && matches!(self.lookup(base), Some(V::List(_) | V::Map(_)))
        {
            let n = match args.first() {
                Some((_, e)) => Some(self.eval(e)?),
                None => None,
            };
            let count = n.as_ref().and_then(V::as_i64).unwrap_or(1).max(0) as usize;
            let var = self.var_mut(base).expect("looked up");
            match (&mut var.value, m) {
                (V::List(l), "EXTEND") => l.extend(std::iter::repeat_n(V::Null, count)),
                (V::List(l), "TRIM") => l.truncate(l.len().saturating_sub(count)),
                (V::List(l), "DELETE") if n.is_none() => l.clear(),
                (V::Map(m), "DELETE") => match &n {
                    None => m.clear(),
                    Some(k) => {
                        let k = k.text();
                        m.retain(|(x, _)| *x != k);
                    }
                },
                _ => {
                    let at = self.loc();
                    self.event(Event::Skipped { at, what: format!("{name}: not simulated") });
                }
            }
            return Ok(Flow::Next);
        }
        match up.as_str() {
            "DBMS_OUTPUT.PUT_LINE" | "DBMS_OUTPUT.PUT" => {
                let v = match args.first() {
                    Some((_, e)) => self.eval(e)?,
                    None => V::Null,
                };
                let s = if v.is_null() { String::new() } else if self.dialect == Dialect::Oracle { v.oracle_text() } else { v.text() };
                self.out_line.push_str(&s);
                if up.ends_with("PUT_LINE") {
                    let at = self.loc();
                    self.flush_output(Some(at));
                }
                return Ok(Flow::Next);
            }
            "DBMS_OUTPUT.NEW_LINE" => {
                let at = self.loc();
                self.flush_output(Some(at));
                return Ok(Flow::Next);
            }
            "DBMS_OUTPUT.ENABLE" | "DBMS_OUTPUT.DISABLE" => return Ok(Flow::Next),
            "RAISE_APPLICATION_ERROR" => {
                let code = match args.first() {
                    Some((_, e)) => self.eval(e)?.as_i64().unwrap_or(-20000),
                    None => -20000,
                };
                let msg = match args.get(1) {
                    Some((_, e)) => self.eval(e)?.text(),
                    None => String::new(),
                };
                return Err(Exc { name: format!("ORA{code}"), code, message: format!("ORA{code}: {msg}") }.into());
            }
            _ => {}
        }
        let sub = match self.local_sub(name) {
            Some(s) => {
                let f = self.frames.last().unwrap();
                Some((f.src.clone(), f.unit, s))
            }
            None => self.resolve(name)?.map(|(src, u, si)| {
                let s = src.units[u].subs[si].clone();
                (src, u, s)
            }),
        };
        let Some((src, unit, sub)) = sub else {
            let mut shown = vec![];
            for (n, e) in args {
                let v = self.eval(e).map(|v| v.display()).unwrap_or_else(|_| e.clone());
                shown.push(match n {
                    Some(n) => format!("{n} => {v}"),
                    None => v,
                });
            }
            let at = self.loc();
            let why = if up.starts_with("DBMS_") || up.starts_with("UTL_") || up.starts_with("APEX_") { "built-in package" } else { "source not visible" };
            self.event(Event::Skipped { at, what: format!("call not simulated ({why}): {name}({})", shown.join(", ")) });
            return Ok(Flow::Next);
        };
        // Arguments: IN evaluated; OUT / IN OUT targets remembered.
        let mut vals = vec![];
        let mut outs: Vec<(String, String)> = vec![];
        let mut pos = 0;
        for (n, e) in args {
            let p = match n {
                Some(n) => sub.params.iter().find(|p| p.name.eq_ignore_ascii_case(n)),
                None => {
                    pos += 1;
                    sub.params.get(pos - 1)
                }
            };
            let mode = p.map(|p| p.mode).unwrap_or(Mode::In);
            if mode != Mode::In
                && let Some(p) = p
            {
                outs.push((p.name.to_ascii_uppercase(), e.clone()));
            }
            let v = if mode == Mode::Out { V::Null } else { self.eval(e)? };
            vals.push((n.clone(), v));
        }
        let pkg = self.frames.last().and_then(|f| f.package.clone());
        let (_, out_vals) = self.call(src, unit, &sub, vals, pkg)?;
        for (pname, target) in outs {
            if let Some((_, v)) = out_vals.iter().find(|(n, _)| *n == pname) {
                self.assign(&target, v.clone())?;
            }
        }
        Ok(Flow::Next)
    }

    fn flush_output(&mut self, at: Option<Loc>) {
        if self.out_line.is_empty() && at.is_none() {
            return;
        }
        let text = std::mem::take(&mut self.out_line);
        self.event(Event::Output { at, text });
    }

    // ------------------------------------------------------------ inspection

    /// Evaluate an expression typed in the debugger (watch / console) in the
    /// paused frame.
    pub fn evaluate(&mut self, expr: &str) -> Result<V, String> {
        let e = expr.trim().trim_end_matches(';');
        // `x := value` typed in the console sets a variable.
        if let Some((t, v)) = e.split_once(":=")
            && t.trim().chars().all(|c| c.is_alphanumeric() || matches!(c, '_' | '.' | '$' | '#' | '@'))
        {
            let val = self.evaluate(v)?;
            self.assign(t.trim(), val.clone()).map_err(|r| match r {
                Raise::Exc(e) => e.message,
                Raise::Stop(m) => m,
            })?;
            return Ok(val);
        }
        if let Some(v) = self.lookup(e) {
            return Ok(v);
        }
        self.eval(e).map_err(|r| match r {
            Raise::Exc(e) => e.message,
            Raise::Stop(m) => m,
        })
    }

    /// Simulated writes so far (not committed / rolled back).
    pub fn pending_writes(&self) -> &[String] {
        &self.pending
    }
}

fn handler_matches(h: &Handler, e: &Exc, d: Dialect) -> bool {
    h.conditions.iter().any(|c| {
        let c = c.trim();
        match d {
            Dialect::Oracle => c == "OTHERS" || c.eq_ignore_ascii_case(&e.name) || c.rsplit('.').next().is_some_and(|x| x.eq_ignore_ascii_case(&e.name)),
            Dialect::MySql | Dialect::Postgres | Dialect::Sqlite | Dialect::SqlServer => {
                // A declared condition raised by name (SIGNAL low_credit) is
                // an exception like any other.
                let exception = !matches!(e.name.as_str(), "NOT FOUND" | "SQLWARNING");
                c == "SQLEXCEPTION" && exception
                    || c == "NOT FOUND" && e.name == "NOT FOUND"
                    || c == "SQLWARNING" && e.name == "SQLWARNING"
                    || c.parse::<i64>().is_ok_and(|n| n == e.code)
                    || c.starts_with("SQLSTATE") && exception
                    || c.eq_ignore_ascii_case(&e.name)
            }
        }
    })
}

/// `x => v` → (Some(x), v).
fn named_arg(a: &str) -> (Option<String>, String) {
    let toks = lex::tokenize(a, Dialect::Oracle);
    if toks.len() > 2 && toks[1].is_op(a, "=>") {
        return (Some(toks[0].text(a).to_string()), a[toks[2].start..].trim().to_string());
    }
    (None, a.trim().to_string())
}

/// Coerce to the declared type's family.
/// The type a value is kept as: MySQL's BOOLEAN / BOOL is TINYINT(1)
/// (`TRUE` is stored and shown as 1).
fn dialect_type(d: Dialect, ty: &str) -> String {
    let t = ty.trim().to_ascii_uppercase();
    if d == Dialect::MySql && (t == "BOOLEAN" || t == "BOOL") { "TINYINT(1)".into() } else { ty.to_string() }
}

/// MySQL `?` placeholders → `:1`, `:2`… (outside quotes), as EXECUTE
/// IMMEDIATE's are.
fn question_marks(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let (mut n, mut quote) = (0, None::<char>);
    for c in text.chars() {
        match (c, quote) {
            ('\'' | '"' | '`', None) => quote = Some(c),
            (q, Some(open)) if q == open => quote = None,
            ('?', None) => {
                n += 1;
                out.push_str(&format!(":{n}"));
                continue;
            }
            _ => {}
        }
        out.push(c);
    }
    out
}

/// A PL/SQL type of the program's own.
#[derive(Clone, Debug, PartialEq)]
enum TypeDef {
    /// `TABLE OF x` (nested table) / `VARRAY(n) OF x`: elements from 1,
    /// NULL until a constructor gives it a value.
    Coll,
    /// `TABLE OF x INDEX BY …` (associative array): empty, keys of any value.
    Assoc,
    /// `RECORD (f1 t1, …)`: the fields, NULL.
    Record(Vec<String>),
}

/// `TYPE t IS …;` → its name (upper case) and what it is; None for what
/// the simulator keeps as text (REF CURSOR, OBJECT…).
fn parse_type(text: &str) -> Option<(String, TypeDef)> {
    let t = text.trim().trim_end_matches(';').trim();
    let up = t.to_ascii_uppercase();
    let rest = up.strip_prefix("TYPE ")?;
    let (name, def) = rest.split_once(" IS ").or_else(|| rest.split_once(" AS "))?;
    let name = name.trim().trim_matches('"').to_string();
    let def = def.trim();
    let def_type = if def.starts_with("RECORD") {
        let (o, c) = (t.find('(')?, t.rfind(')')?);
        let fields = split_top(&t[o + 1..c]).iter().filter_map(|f| f.split_whitespace().next().map(|n| n.trim_matches('"').to_ascii_uppercase())).collect();
        TypeDef::Record(fields)
    } else if def.starts_with("TABLE OF") {
        if def.contains(" INDEX BY ") { TypeDef::Assoc } else { TypeDef::Coll }
    } else if def.starts_with("VARRAY") || def.starts_with("VARYING ARRAY") {
        TypeDef::Coll
    } else {
        return None;
    };
    Some((name, def_type))
}

/// A key of an associative array as a value (`FIRST`, `NEXT`…).
fn key_value(k: &str) -> V {
    if k.parse::<f64>().is_ok() { V::Num(k.to_string()) } else { V::Str(k.to_string()) }
}

fn exc(name: &str, code: i64, message: &str) -> Raise {
    Exc { name: name.into(), code, message: message.into() }.into()
}

/// [`coerce`] with the dialect's rules: MySQL keeps a DECIMAL(p, s) to its
/// `s` places (`12.5` → `12.50`, as MySQL stores and shows it).
fn coerce_in(d: Dialect, ty: &str, v: V) -> V {
    let v = coerce(&dialect_type(d, ty), v);
    if d != Dialect::MySql {
        return v;
    }
    let t = ty.trim().to_ascii_uppercase();
    let scale = ["DECIMAL", "NUMERIC", "DEC", "FIXED"]
        .iter()
        .find_map(|k| t.strip_prefix(k))
        .and_then(|r| r.trim().strip_prefix('('))
        .and_then(|r| r.split_once(')'))
        .and_then(|(args, _)| args.split_once(','))
        .and_then(|(_, s)| s.trim().parse::<usize>().ok());
    match (v, scale) {
        (V::Num(n), Some(s)) => match n.parse::<f64>() {
            Ok(f) => V::Num(format!("{f:.s$}")),
            Err(_) => V::Num(n),
        },
        (v, _) => v,
    }
}

fn coerce(ty: &str, v: V) -> V {
    let t = ty.trim().to_ascii_uppercase();
    let numeric = ["NUMBER", "INTEGER", "INT", "PLS_INTEGER", "BINARY_INTEGER", "NATURAL", "POSITIVE", "DECIMAL", "NUMERIC", "FLOAT", "DOUBLE", "BIGINT", "SMALLINT", "TINYINT", "MEDIUMINT", "SIMPLE_INTEGER", "REAL"].iter().any(|n| t.starts_with(n));
    match v {
        V::Str(s) if numeric && s.trim().parse::<f64>().is_ok() => V::Num(s.trim().to_string()),
        V::Bool(b) if numeric => V::num(b as i32),
        other => other,
    }
}

/// `t alias` / `schema.t a` → alias (or None).
fn alias_of(table_part: &str, d: Dialect) -> Option<String> {
    let toks = lex::tokenize(table_part, d);
    let mut i = 1;
    while i + 1 < toks.len() && toks[i].is_op(table_part, ".") {
        i += 2;
    }
    if toks.get(i).is_some_and(|t| t.is(table_part, "AS")) {
        i += 1;
    }
    toks.get(i).filter(|t| matches!(t.kind, Tok::Word | Tok::QuotedId) && !["JOIN", "INNER", "LEFT", "RIGHT", "CROSS", "NATURAL", "STRAIGHT_JOIN"].iter().any(|w| t.is(table_part, w))).map(|t| t.text(table_part).to_string())
}

fn strip_returning(s: &str) -> String {
    let up = s.to_ascii_uppercase();
    match up.find(" RETURNING ").or_else(|| up.find(" RETURN ")) {
        Some(i) => s[..i].to_string(),
        None => s.to_string(),
    }
}

/// Renumber `:n` placeholders in order of appearance (after duplicating text).
fn renumber(sql: &str) -> String {
    let toks = lex::tokenize(sql, Dialect::Oracle);
    let mut out = String::new();
    let mut last = 0;
    let mut n = 0;
    for t in toks {
        if t.kind == Tok::Bind && t.text(sql)[1..].chars().all(|c| c.is_ascii_digit()) {
            n += 1;
            out.push_str(&sql[last..t.start]);
            out.push_str(&format!(":{n}"));
            last = t.end;
        }
    }
    out.push_str(&sql[last..]);
    out
}

/// The SQL with bound values written in, for display ("what would run").
pub fn render(sql: &str, binds: &[V], d: Dialect) -> String {
    let toks = lex::tokenize(sql, d);
    let mut out = String::new();
    let mut last = 0;
    for t in toks {
        if t.kind == Tok::Bind
            && let Ok(n) = t.text(sql)[1..].parse::<usize>()
            && let Some(v) = binds.get(n.wrapping_sub(1))
        {
            out.push_str(&sql[last..t.start]);
            out.push_str(&match v {
                V::Null => "NULL".into(),
                V::Num(s) => s.clone(),
                other => format!("'{}'", other.text().replace('\'', "''")),
            });
            last = t.end;
        }
    }
    out.push_str(&sql[last..]);
    out
}

fn preview(r: &Rows) -> Rows {
    Rows { columns: r.columns.clone(), rows: r.rows.iter().take(50).cloned().collect() }
}

fn one_line(s: &str, max: usize) -> String {
    let s: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() > max { format!("{}…", s.chars().take(max).collect::<String>()) } else { s }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    type QueryLog = Rc<RefCell<Vec<(String, Vec<V>)>>>;

    /// Scripted database: the first `(needle, rows)` whose needle occurs in
    /// the SQL answers it. Every query is logged.
    struct Fake {
        d: Dialect,
        answers: Vec<(&'static str, Rows)>,
        log: QueryLog,
        cols: Vec<(&'static str, Vec<&'static str>)>,
    }

    impl SimDb for Fake {
        fn dialect(&self) -> Dialect {
            self.d
        }
        fn query(&mut self, sql: &str, binds: &[V], _max: usize) -> Result<Rows, DbError> {
            self.log.borrow_mut().push((sql.to_string(), binds.to_vec()));
            let low = sql.to_ascii_lowercase();
            for (n, r) in &self.answers {
                if low.contains(&n.to_ascii_lowercase()) {
                    return Ok(r.clone());
                }
            }
            Err(DbError { code: Some("ORA-00942".into()), message: format!("no answer for: {sql}") })
        }
        fn columns(&mut self, table: &str) -> Result<Vec<String>, DbError> {
            Ok(self.cols.iter().find(|(t, _)| t.eq_ignore_ascii_case(table)).map(|(_, c)| c.iter().map(|s| s.to_ascii_uppercase()).collect()).unwrap_or_default())
        }
        fn source(&mut self, _o: Option<&str>, _n: &str) -> Result<Option<Source>, DbError> {
            Ok(None)
        }
        fn sequence_start(&mut self, _n: &str) -> Result<Option<i64>, DbError> {
            Ok(Some(1001))
        }
    }

    /// Records every pause (line) and event; steps into everything.
    #[derive(Default)]
    struct Rec {
        lines: Rc<RefCell<Vec<u32>>>,
        events: Rc<RefCell<Vec<Event>>>,
        bps: Vec<u32>,
        resume: Option<Resume>,
        watch: Option<(&'static str, Rc<RefCell<Vec<String>>>)>,
    }

    impl Control for Rec {
        fn breakpoint(&mut self, loc: &Loc) -> Bp {
            if self.bps.contains(&loc.line) { Bp::Yes } else { Bp::No }
        }
        fn pause(&mut self, _reason: &str, sim: &mut Sim) -> Resume {
            self.lines.borrow_mut().push(sim.loc().line);
            if let Some((e, out)) = &self.watch {
                out.borrow_mut().push(sim.evaluate(e).map(|v| v.display()).unwrap_or_else(|e| e));
            }
            self.resume.unwrap_or(Resume::StepIn)
        }
        fn event(&mut self, e: Event) {
            self.events.borrow_mut().push(e);
        }
    }

    fn rows(cols: &[&str], data: &[&[V]]) -> Rows {
        Rows { columns: cols.iter().map(|s| s.to_string()).collect(), rows: data.iter().map(|r| r.to_vec()).collect() }
    }

    const PKG: &str = r#"CREATE OR REPLACE PACKAGE BODY order_pkg AS
  g_calls NUMBER := 0;

  FUNCTION discount(p_total NUMBER) RETURN NUMBER IS
  BEGIN
    IF p_total > 100 THEN
      RETURN 10;
    END IF;
    RETURN 0;
  END;

  PROCEDURE place(p_customer IN NUMBER, p_id OUT NUMBER) IS
    v_status VARCHAR2(20);
    v_total  NUMBER := 0;
    v_disc   NUMBER;
  BEGIN
    g_calls := g_calls + 1;
    SELECT status INTO v_status FROM customers WHERE id = p_customer;
    IF v_status = 'BLOCKED' THEN
      RAISE_APPLICATION_ERROR(-20001, 'customer ' || p_customer || ' is blocked');
    END IF;
    FOR r IN (SELECT qty, price FROM cart WHERE customer_id = p_customer) LOOP
      v_total := v_total + r.qty * r.price;
    END LOOP;
    v_disc := discount(v_total);
    INSERT INTO orders (id, customer_id, total) VALUES (orders_seq.NEXTVAL, p_customer, v_total - v_disc)
      RETURNING id INTO p_id;
    UPDATE stock SET qty = qty - 1 WHERE product_id IN (SELECT product_id FROM cart WHERE customer_id = p_customer);
    DELETE FROM cart WHERE customer_id = p_customer;
    DBMS_OUTPUT.PUT_LINE('order ' || p_id || ' placed, ' || SQL%ROWCOUNT || ' cart rows');
    COMMIT;
  EXCEPTION
    WHEN NO_DATA_FOUND THEN
      p_id := -1;
  END;
END order_pkg;
"#;

    fn fake(log: QueryLog) -> Fake {
        Fake {
            d: Dialect::Oracle,
            log,
            cols: vec![("customers", vec!["id", "status"]), ("cart", vec!["customer_id", "product_id", "qty", "price"]), ("orders", vec!["id", "customer_id", "total"]), ("stock", vec!["product_id", "qty"])],
            answers: vec![
                ("FROM customers", rows(&["STATUS"], &[&[V::Str("ACTIVE".into())]])),
                ("SELECT qty, price FROM cart", rows(&["QTY", "PRICE"], &[&[V::num(2), V::num(30)], &[V::num(1), V::num(50)]])),
                // INSERT … VALUES preview: SELECT <values> FROM dual
                ("- :4 FROM dual", rows(&["A", "B", "C"], &[&[V::num(1001), V::num(7), V::num(110)]])),
                ("FROM stock", rows(&["PRODUCT_ID", "QTY", "→QTY"], &[&[V::num(1), V::num(5), V::num(4)], &[V::num(2), V::num(9), V::num(8)]])),
                ("SELECT * FROM cart", rows(&["CUSTOMER_ID", "PRODUCT_ID"], &[&[V::num(7), V::num(1)], &[V::num(7), V::num(2)]])),
            ],
        }
    }

    #[test]
    fn steps_a_package_procedure_reading_for_real_and_simulating_writes() {
        let log = Rc::new(RefCell::new(vec![]));
        let rec = Rec::default();
        let (lines, events) = (rec.lines.clone(), rec.events.clone());
        let mut sim = Sim::new(Box::new(fake(log.clone())), Box::new(rec));
        sim.load("ORDER_PKG", None, PKG.into()).unwrap();
        let out = sim.run("order_pkg.place", &[(None, "7".into()), (None, "NULL".into())]);
        assert_eq!(out.error, None, "{:?}", events.borrow());
        // OUT parameter from RETURNING id INTO p_id: the simulated sequence value.
        assert_eq!(out.out_params, [("P_ID".to_string(), V::num(1001))]);
        assert_eq!(out.pending_writes, 0, "committed");
        // Stepped through every statement, into discount() and back — and
        // the declarations that run code: the package's `g_calls NUMBER := 0`
        // (line 2, its first use) and `v_total NUMBER := 0` (14).
        let l = lines.borrow().clone();
        assert_eq!(l, [2, 14, 17, 18, 19, 22, 23, 23, 25, 6, 7, 26, 28, 29, 30, 31], "{l:?}");
        // Reads executed with the variable bound; the column `status` is not a variable.
        let log = log.borrow();
        let (q, b) = &log.iter().find(|(q, _)| q.contains("FROM customers")).unwrap();
        assert_eq!(q, "SELECT status FROM customers WHERE id = :1");
        assert_eq!(b, &[V::num(7)]);
        // No INSERT / UPDATE / DELETE ever reached the database.
        assert!(log.iter().all(|(q, _)| !q.trim_start().to_ascii_uppercase().starts_with("INSERT") && !q.to_ascii_uppercase().starts_with("UPDATE") && !q.to_ascii_uppercase().starts_with("DELETE")), "{log:?}");
        let ev = events.borrow();
        let writes: Vec<(String, Option<usize>)> = ev.iter().filter_map(|e| if let Event::Write { table, count, .. } = e { Some((table.clone(), *count)) } else { None }).collect();
        assert_eq!(writes, [("ORDERS".into(), Some(1)), ("STOCK".into(), Some(2)), ("CART".into(), Some(2))]);
        let Some(Event::Write { sql, preview, rows, reads, .. }) = ev.iter().find(|e| matches!(e, Event::Write { table, .. } if table == "STOCK")) else { panic!() };
        assert!(preview.contains("STOCK.*, (qty - 1) AS \"→QTY\""), "{preview}");
        assert!(sql.starts_with("UPDATE stock SET qty = qty - 1 WHERE product_id IN"), "{sql}");
        let Some(Event::Write { sql, .. }) = ev.iter().find(|e| matches!(e, Event::Write { table, .. } if table == "ORDERS")) else { panic!() };
        assert_eq!(sql, "INSERT INTO orders (id, customer_id, total) VALUES (1001, 7, 110 - 10)");
        assert_eq!(rows.rows.len(), 2);
        assert_eq!(reads, &["CART".to_string()]);
        let reads: Vec<Vec<String>> = ev.iter().filter_map(|e| if let Event::Read { tables, .. } = e { Some(tables.clone()) } else { None }).collect();
        assert_eq!(reads, [vec!["CUSTOMERS".to_string()], vec!["CART".to_string()]]);
        let out_text: Vec<&str> = ev.iter().filter_map(|e| if let Event::Output { text, .. } = e { Some(text.as_str()) } else { None }).collect();
        assert_eq!(out_text, ["order 1001 placed, 2 cart rows"]);
        assert!(ev.iter().any(|e| matches!(e, Event::Commit { writes: 3, .. })));
    }

    /// Runs `program` (one procedure, no database reads) to the end: its
    /// DBMS_OUTPUT lines and the error it ended with.
    fn run_plsql(program: &str, name: &str) -> (Vec<String>, Option<String>) {
        let rec = Rec { resume: Some(Resume::Continue), ..Default::default() };
        let events = rec.events.clone();
        let mut sim = Sim::new(Box::new(fake(Rc::new(RefCell::new(vec![])))), Box::new(rec));
        sim.stop_on_entry(false);
        sim.load(name, None, program.into()).unwrap();
        let out = sim.run(name, &[]);
        let lines = events.borrow().iter().filter_map(|e| if let Event::Output { text, .. } = e { Some(text.clone()) } else { None }).collect();
        (lines, out.error)
    }

    #[test]
    fn plsql_collections_and_records_of_the_programs_own_types() {
        // Purpose: PL/SQL's own types work as in Oracle — a nested table from
        // its constructor, an index-by table, a RECORD type — with their
        // elements, attributes and methods, without asking the database.
        // Input: the procedure below. Expected: the DBMS_OUTPUT lines noted
        // on each line, then ORA-06533 for an element past the end.
        let program = "CREATE OR REPLACE PROCEDURE coll_demo IS
  TYPE num_list IS TABLE OF NUMBER;
  TYPE price_map IS TABLE OF NUMBER INDEX BY VARCHAR2(20);
  TYPE pair IS RECORD (k VARCHAR2(10), v NUMBER);
  v_items  num_list := num_list(10, 20, 30);
  v_prices price_map;
  v_p      pair;
BEGIN
  v_items(2) := 25;
  v_items.EXTEND;
  v_items(4) := 40;
  v_items.TRIM;
  DBMS_OUTPUT.PUT_LINE(v_items(1) + v_items(2) + v_items(3));
  DBMS_OUTPUT.PUT_LINE(v_items.COUNT);
  DBMS_OUTPUT.PUT_LINE(v_items.LAST);
  v_prices('tea') := 4;
  v_prices('coffee') := 6;
  DBMS_OUTPUT.PUT_LINE(v_prices.FIRST);
  DBMS_OUTPUT.PUT_LINE(v_prices.NEXT('coffee'));
  v_prices.DELETE('coffee');
  DBMS_OUTPUT.PUT_LINE(v_prices.COUNT);
  v_p.k := 'tea';
  v_p.v := v_prices('tea');
  DBMS_OUTPUT.PUT_LINE(v_p.v);
  IF v_items.EXISTS(5) THEN
    DBMS_OUTPUT.PUT_LINE('yes');
  ELSE
    DBMS_OUTPUT.PUT_LINE('no');
  END IF;
  BEGIN
    DBMS_OUTPUT.PUT_LINE(v_prices('milk'));
  EXCEPTION
    WHEN NO_DATA_FOUND THEN
      DBMS_OUTPUT.PUT_LINE('no milk');
  END;
  DBMS_OUTPUT.PUT_LINE(v_items(9));
END;";
        let (lines, error) = run_plsql(program, "COLL_DEMO");
        // 10 + 25 + 30; three left after EXTEND then TRIM; keys sorted.
        assert_eq!(lines, ["65", "3", "3", "coffee", "tea", "1", "4", "no", "no milk"]);
        assert!(error.as_deref().is_some_and(|e| e.contains("SUBSCRIPT_BEYOND_COUNT")), "{error:?}");

        // A nested table used before its constructor: ORA-06531.
        let program = "CREATE OR REPLACE PROCEDURE null_coll IS
  TYPE num_list IS TABLE OF NUMBER;
  v_none num_list;
BEGIN
  v_none(1) := 1;
END;";
        let (_, error) = run_plsql(program, "NULL_COLL");
        assert!(error.as_deref().is_some_and(|e| e.contains("COLLECTION_IS_NULL")), "{error:?}");
    }

    #[test]
    fn breakpoints_continue_and_watch_expressions() {
        let log = Rc::new(RefCell::new(vec![]));
        let watched = Rc::new(RefCell::new(vec![]));
        let rec = Rec { bps: vec![23], resume: Some(Resume::Continue), watch: Some(("v_total", watched.clone())), ..Default::default() };
        let lines = rec.lines.clone();
        let mut sim = Sim::new(Box::new(fake(log)), Box::new(rec));
        sim.stop_on_entry(false);
        sim.load("ORDER_PKG", None, PKG.into()).unwrap();
        let out = sim.run("ORDER_PKG.PLACE", &[(Some("p_customer".into()), "7".into())]);
        assert_eq!(out.error, None);
        // The loop body line, once per cart row.
        assert_eq!(*lines.borrow(), [23, 23]);
        assert_eq!(*watched.borrow(), ["0", "60"]);
    }

    #[test]
    fn no_data_found_goes_to_the_handler() {
        let log = Rc::new(RefCell::new(vec![]));
        let mut db = fake(log);
        db.answers[0].1 = rows(&["STATUS"], &[]);
        let rec = Rec { resume: Some(Resume::Continue), ..Default::default() };
        let events = rec.events.clone();
        let mut sim = Sim::new(Box::new(db), Box::new(rec));
        sim.load("ORDER_PKG", None, PKG.into()).unwrap();
        let out = sim.run("ORDER_PKG.PLACE", &[(None, "7".into()), (None, "NULL".into())]);
        assert_eq!(out.error, None);
        assert_eq!(out.out_params, [("P_ID".to_string(), V::num(-1))]);
        assert!(!events.borrow().iter().any(|e| matches!(e, Event::Write { .. })));
    }

    #[test]
    fn raise_application_error_is_unhandled() {
        let log = Rc::new(RefCell::new(vec![]));
        let mut db = fake(log);
        db.answers[0].1 = rows(&["STATUS"], &[&[V::Str("BLOCKED".into())]]);
        let rec = Rec { resume: Some(Resume::Continue), ..Default::default() };
        let mut sim = Sim::new(Box::new(db), Box::new(rec));
        sim.load("ORDER_PKG", None, PKG.into()).unwrap();
        let out = sim.run("ORDER_PKG.PLACE", &[(None, "7".into()), (None, "NULL".into())]);
        assert_eq!(out.error.as_deref(), Some("unhandled exception ORA-20001: ORA-20001: customer 7 is blocked"));
    }

    #[test]
    fn stop_ends_the_run() {
        let log = Rc::new(RefCell::new(vec![]));
        let rec = Rec { resume: Some(Resume::Stop), ..Default::default() };
        let mut sim = Sim::new(Box::new(fake(log.clone())), Box::new(rec));
        sim.load("ORDER_PKG", None, PKG.into()).unwrap();
        let out = sim.run("ORDER_PKG.PLACE", &[(None, "7".into()), (None, "NULL".into())]);
        assert_eq!(out.error.as_deref(), Some("stopped by the user"));
        assert!(log.borrow().is_empty(), "stopped before the first statement ran");
    }

    #[test]
    fn mysql_cursor_loop_with_continue_handler() {
        let src = r#"CREATE PROCEDURE ship(IN p_order INT, OUT p_count INT)
BEGIN
  DECLARE done INT DEFAULT FALSE;
  DECLARE v_product, v_qty INT;
  DECLARE cur CURSOR FOR SELECT product_id, qty FROM order_lines WHERE order_id = p_order;
  DECLARE CONTINUE HANDLER FOR NOT FOUND SET done = TRUE;
  SET p_count = 0;
  OPEN cur;
  read_loop: LOOP
    FETCH cur INTO v_product, v_qty;
    IF done THEN
      LEAVE read_loop;
    END IF;
    UPDATE stock SET qty = qty - v_qty WHERE product_id = v_product;
    SET p_count = p_count + 1;
  END LOOP read_loop;
  CLOSE cur;
END"#;
        let log = Rc::new(RefCell::new(vec![]));
        let db = Fake {
            d: Dialect::MySql,
            log: log.clone(),
            cols: vec![("order_lines", vec!["order_id", "product_id", "qty"]), ("stock", vec!["product_id", "qty"])],
            answers: vec![
                ("FROM order_lines", rows(&["product_id", "qty"], &[&[V::num(1), V::num(2)], &[V::num(3), V::num(1)]])),
                ("FROM stock", rows(&["product_id", "qty", "→QTY"], &[&[V::num(1), V::num(10), V::num(8)]])),
            ],
        };
        let rec = Rec { resume: Some(Resume::Continue), ..Default::default() };
        let events = rec.events.clone();
        let mut sim = Sim::new(Box::new(db), Box::new(rec));
        sim.load("ship", None, src.into()).unwrap();
        let out = sim.run("ship", &[(None, "42".into()), (None, "@c".into())]);
        assert_eq!(out.error, None, "{:?}", events.borrow());
        assert_eq!(out.out_params, [("P_COUNT".to_string(), V::num(2))]);
        let writes = events.borrow().iter().filter(|e| matches!(e, Event::Write { .. })).count();
        assert_eq!(writes, 2);
        let log = log.borrow();
        assert!(log.iter().any(|(q, b)| q.contains("WHERE order_id = :1") && b == &[V::num(42)]), "{log:?}");
        assert!(log.iter().any(|(q, b)| q.contains("`→QTY`") && q.contains("WHERE product_id = :2") && b == &[V::num(2), V::num(1)]), "{log:?}");
    }
}
