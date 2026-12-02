//! The program tree the simulator walks: units (package body, procedure,
//! function, anonymous block, plain script), their declarations and
//! statements. Expressions and SQL are kept as **source text**: the database
//! evaluates them (see `eval.rs`), so the tree only needs control flow,
//! names and lines.

pub use super::lex::Dialect;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnitKind {
    PackageSpec,
    PackageBody,
    Procedure,
    Function,
    Trigger,
    /// `DECLARE … BEGIN … END;` / `BEGIN … END;`
    Anonymous,
    /// Loose SQL statements (a `.sql` script).
    Script,
}

#[derive(Clone, Debug)]
pub struct Unit {
    pub kind: UnitKind,
    pub owner: Option<String>,
    /// Package / procedure / function name (as the database stores it).
    pub name: String,
    /// Package-level declarations (globals), or the anonymous block's.
    pub decls: Vec<Decl>,
    /// Subprograms (package members, or the standalone one).
    pub subs: Vec<Sub>,
    /// Package initialisation section, anonymous block body, script statements.
    pub body: Option<Block>,
    pub line: u32,
    pub end_line: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubKind {
    Procedure,
    Function,
}

#[derive(Clone, Debug)]
pub struct Sub {
    pub kind: SubKind,
    pub name: String,
    pub params: Vec<Param>,
    /// Function return type.
    pub returns: Option<String>,
    /// `None` = a forward declaration / spec entry.
    pub block: Option<Block>,
    pub line: u32,
    pub end_line: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Mode {
    #[default]
    In,
    Out,
    InOut,
}

#[derive(Clone, Debug)]
pub struct Param {
    pub name: String,
    pub mode: Mode,
    pub ty: String,
    pub default: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct Block {
    pub label: Option<String>,
    pub decls: Vec<Decl>,
    pub body: Vec<Stmt>,
    /// Oracle `EXCEPTION WHEN …` section.
    pub handlers: Vec<Handler>,
    pub line: u32,
    pub end_line: u32,
}

#[derive(Clone, Debug)]
pub struct Handler {
    /// Upper-case condition names (`NO_DATA_FOUND`, `OTHERS`, a user
    /// exception, MySQL `NOT FOUND` / `SQLEXCEPTION` / `SQLSTATE '…'` / error code).
    pub conditions: Vec<String>,
    pub body: Vec<Stmt>,
    /// MySQL `DECLARE CONTINUE HANDLER`: resume after the failing statement.
    pub continue_: bool,
    pub line: u32,
}

#[derive(Clone, Debug)]
pub enum Decl {
    Var { name: String, ty: String, constant: bool, default: Option<String>, line: u32 },
    Cursor { name: String, params: Vec<Param>, query: String, line: u32 },
    Exception { name: String, line: u32 },
    /// TYPE / SUBTYPE / PRAGMA / CONDITION… — kept for display only.
    Other { text: String, line: u32 },
    /// Nested (local) subprogram.
    Sub(Sub),
    /// MySQL `DECLARE … HANDLER FOR …`.
    Handler(Handler),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verb {
    Select,
    Insert,
    Update,
    Delete,
    Merge,
    /// MySQL REPLACE INTO.
    Replace,
    /// Anything else (DDL, LOCK TABLE, SET TRANSACTION…).
    Other,
}

impl Verb {
    pub fn writes(self) -> bool {
        matches!(self, Verb::Insert | Verb::Update | Verb::Delete | Verb::Merge | Verb::Replace)
    }
}

#[derive(Clone, Debug)]
pub struct Sql {
    pub verb: Verb,
    /// The statement as written (no trailing `;`).
    pub text: String,
    /// The statement without its `INTO targets` / `RETURNING … INTO …` clause:
    /// what is sent to the database.
    pub query: String,
    /// `SELECT … INTO a, b` / `RETURNING … INTO a, b` targets.
    pub into: Vec<String>,
    /// `BULK COLLECT INTO`.
    pub bulk: bool,
    /// `RETURNING x, y` expressions of a DML statement.
    pub returning: Vec<String>,
}

#[derive(Clone, Debug)]
pub enum CursorSource {
    Query(String),
    Cursor { name: String, args: Vec<String> },
}

#[derive(Clone, Debug)]
pub struct Stmt {
    pub line: u32,
    pub end_line: u32,
    pub kind: StmtKind,
}

#[derive(Clone, Debug)]
pub enum StmtKind {
    Null,
    /// `x := e;` — or MySQL `SET a = e, b = f;` (several pairs).
    Assign(Vec<(String, String)>),
    Sql(Sql),
    If { arms: Vec<(String, Vec<Stmt>)>, els: Option<Vec<Stmt>> },
    Case { selector: Option<String>, arms: Vec<(String, Vec<Stmt>)>, els: Option<Vec<Stmt>> },
    Loop { label: Option<String>, body: Vec<Stmt> },
    While { label: Option<String>, cond: String, body: Vec<Stmt> },
    /// `FOR i IN lo .. hi LOOP`, and `FORALL i IN lo .. hi stmt` (`forall`:
    /// SQL%ROWCOUNT afterwards is the total over every element).
    ForNum { label: Option<String>, var: String, reverse: bool, lo: String, hi: String, body: Vec<Stmt>, forall: bool },
    ForQuery { label: Option<String>, var: String, source: CursorSource, body: Vec<Stmt> },
    /// MySQL `REPEAT … UNTIL cond END REPEAT`.
    Repeat { label: Option<String>, body: Vec<Stmt>, until: String },
    /// `EXIT [label] [WHEN c]` / MySQL `LEAVE label`.
    Exit { label: Option<String>, when: Option<String> },
    /// `CONTINUE [label] [WHEN c]` / MySQL `ITERATE label`.
    Continue { label: Option<String>, when: Option<String> },
    Return(Option<String>),
    /// Procedure call: name and arguments (`name => value` keeps the name).
    Call { name: String, args: Vec<(Option<String>, String)> },
    /// `RAISE [name]`; MySQL `SIGNAL` (text kept as the name).
    Raise(Option<String>),
    Open { cursor: String, args: Vec<String>, query: Option<String> },
    /// `FETCH c [BULK COLLECT] INTO … [LIMIT n]`.
    Fetch { cursor: String, into: Vec<String>, bulk: bool, limit: Option<String> },
    Close { cursor: String },
    Commit,
    Rollback,
    Savepoint(String),
    /// `ROLLBACK TO [SAVEPOINT] name`.
    RollbackTo(String),
    ExecImmediate { sql: String, into: Vec<String>, using: Vec<String> },
    /// MySQL `PREPARE name FROM expr` (the text is an expression: '…' or @v).
    Prepare { name: String, sql: String },
    /// MySQL `EXECUTE name [USING @a, @b]`.
    ExecPrepared { name: String, using: Vec<String> },
    /// MySQL `GET [CURRENT|STACKED] DIAGNOSTICS …` (the text after DIAGNOSTICS).
    GetDiagnostics(String),
    /// MySQL `DEALLOCATE PREPARE name` / `DROP PREPARE name`.
    Deallocate { name: String },
    Block(Block),
    Other(String),
}

impl Unit {
    /// Find a subprogram by name (case-insensitive), with its body.
    pub fn sub(&self, name: &str) -> Option<&Sub> {
        self.subs.iter().find(|s| s.block.is_some() && s.name.eq_ignore_ascii_case(name))
    }
}

/// Visit every statement (depth-first), including nested blocks, loop bodies,
/// handlers and local subprograms.
pub fn walk<'a>(stmts: &'a [Stmt], f: &mut dyn FnMut(&'a Stmt)) {
    for s in stmts {
        f(s);
        match &s.kind {
            StmtKind::If { arms, els } | StmtKind::Case { arms, els, .. } => {
                for (_, b) in arms {
                    walk(b, f);
                }
                if let Some(e) = els {
                    walk(e, f);
                }
            }
            StmtKind::Loop { body, .. }
            | StmtKind::While { body, .. }
            | StmtKind::ForNum { body, .. }
            | StmtKind::ForQuery { body, .. }
            | StmtKind::Repeat { body, .. } => walk(body, f),
            StmtKind::Block(b) => walk_block(b, f),
            _ => {}
        }
    }
}

pub fn walk_block<'a>(b: &'a Block, f: &mut dyn FnMut(&'a Stmt)) {
    for d in &b.decls {
        match d {
            Decl::Sub(s) => {
                if let Some(b) = &s.block {
                    walk_block(b, f)
                }
            }
            Decl::Handler(h) => walk(&h.body, f),
            _ => {}
        }
    }
    walk(&b.body, f);
    for h in &b.handlers {
        walk(&h.body, f);
    }
}
