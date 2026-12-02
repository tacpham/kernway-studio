//! The syntax tree of a PowerShell script, as [`super::parse`] builds it and
//! [`super::engine`] walks it.
//!
//! Only what the simulator runs is modelled: statements carry their 1-based
//! source line (for breakpoints and stepping); expressions are evaluated
//! in place, so they need no positions of their own.

use crate::core::Val;
use std::sync::Arc;

/// A script block: the whole script, a function body, or `{ … }` in code.
#[derive(Clone, Debug, Default)]
pub struct Block {
    /// `param(...)` at the start of the block (or `function f($a, $b)`).
    pub params: Vec<Param>,
    /// The statements (for a block without `begin` / `process` / `end`).
    pub body: Vec<Stmt>,
    /// `begin { }`, `process { }`, `end { }` when the block uses them.
    pub named: Option<Named>,
    /// The source text between the braces (shown for a script block value).
    pub text: String,
    /// The line the block starts on.
    pub line: u32,
}

#[derive(Clone, Debug, Default)]
pub struct Named {
    pub begin: Vec<Stmt>,
    pub process: Vec<Stmt>,
    pub end: Vec<Stmt>,
}

/// One declared parameter: `[Parameter(Mandatory)][int]$Count = 3`.
#[derive(Clone, Debug)]
pub struct Param {
    pub name: String,
    /// `[int]`, `[string[]]`, `[switch]`… (lower-case, without brackets).
    pub ty: Option<String>,
    pub default: Option<Expr>,
    pub mandatory: bool,
    /// `[Parameter(ValueFromPipeline)]`: bound to each pipeline item.
    pub from_pipeline: bool,
    /// `[Parameter(Position = n)]`, when given.
    pub position: Option<usize>,
}

impl Param {
    pub fn is_switch(&self) -> bool {
        self.ty.as_deref() == Some("switch")
    }
}

/// A function definition.
#[derive(Clone, Debug)]
pub struct FuncDef {
    pub name: String,
    pub body: Arc<Block>,
}

/// A statement and the line it starts on.
#[derive(Clone, Debug)]
pub struct Stmt {
    pub line: u32,
    pub kind: S,
}

#[derive(Clone, Debug)]
pub enum S {
    /// A pipeline, maybe chained with `&&` / `||` (PowerShell 7).
    Pipe(Pipeline, Vec<(bool, Pipeline)>),
    /// `$x = …`, `$a.b += …`, `$a, $b = …`.
    Assign { target: Expr, op: AssignOp, value: Box<Stmt> },
    If { arms: Vec<(Pipeline, Vec<Stmt>)>, otherwise: Option<Vec<Stmt>> },
    Switch { mode: SwitchMode, case_sensitive: bool, subject: Pipeline, cases: Vec<(Expr, Vec<Stmt>)>, default: Option<Vec<Stmt>>, label: Option<String> },
    Foreach { label: Option<String>, var: String, iter: Pipeline, body: Vec<Stmt> },
    For { label: Option<String>, init: Option<Box<Stmt>>, cond: Option<Pipeline>, step: Option<Box<Stmt>>, body: Vec<Stmt> },
    While { label: Option<String>, cond: Pipeline, body: Vec<Stmt> },
    /// `do { } while (…)` (`until == false`) or `do { } until (…)`.
    Do { label: Option<String>, body: Vec<Stmt>, cond: Pipeline, until: bool },
    Function(Arc<FuncDef>),
    Return(Option<Pipeline>),
    Break(Option<String>),
    Continue(Option<String>),
    Throw(Option<Pipeline>),
    Exit(Option<Pipeline>),
    Try { body: Vec<Stmt>, catches: Vec<(Vec<String>, Vec<Stmt>)>, finally: Option<Vec<Stmt>> },
    /// `{ … }` blocks used as statements (e.g. a bare nested block) run in place.
    Nop,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SwitchMode {
    Exact,
    Wildcard,
    Regex,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AssignOp {
    Set,
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    /// `??=`
    Coalesce,
}

/// `a | b | c`.
#[derive(Clone, Debug)]
pub struct Pipeline {
    pub elems: Vec<Elem>,
}

/// One element of a pipeline: an expression (only first) or a command.
#[derive(Clone, Debug)]
pub enum Elem {
    Expr(Expr, Vec<Redir>),
    Cmd(Command),
}

/// `Get-Item -Path $p -Force`, `& $exe a b`, `. ./lib.ps1`, `git status`.
#[derive(Clone, Debug)]
pub struct Command {
    pub name: CmdName,
    /// `.` (dot-source: runs in the caller's scope) instead of `&`.
    pub dot: bool,
    pub args: Vec<Arg>,
    pub redirs: Vec<Redir>,
}

#[derive(Clone, Debug)]
pub enum CmdName {
    /// A bare name: `Get-ChildItem`, `git`, `./build.ps1`.
    Word(String),
    /// `& $cmd` / `& { … }` / `& "C:\x y\tool.exe"`.
    Expr(Expr),
}

#[derive(Clone, Debug)]
pub enum Arg {
    /// `-Name` (`None`) or `-Name:value`.
    Param(String, Option<Expr>),
    Value(Expr),
    /// `@params`.
    Splat(String),
}

/// `> file`, `>> file`, `2> $null`, `2>&1`, `*> file`.
#[derive(Clone, Debug)]
pub struct Redir {
    /// 1 (output), 2 (errors), 0 for `*` (all).
    pub stream: u8,
    pub append: bool,
    /// None: `2>&1` (merge into output).
    pub target: Option<Expr>,
}

/// A variable reference: `$x`, `$script:x`, `$env:PATH`, `${a b}`.
#[derive(Clone, Debug, PartialEq)]
pub struct VarRef {
    /// "" (normal), "script", "global", "local", "private", "env", "using", "variable".
    pub scope: String,
    pub name: String,
}

#[derive(Clone, Debug)]
pub enum StrPart {
    Lit(String),
    Var(VarRef),
    Sub(Vec<Stmt>),
}

#[derive(Clone, Debug)]
pub enum Expr {
    Const(Val),
    Var(VarRef),
    /// A `"double-quoted"` (or bare argument) string with `$var` / `$(…)` inside.
    Str(Vec<StrPart>),
    /// `a, b, c`.
    Array(Vec<Expr>),
    /// `@( … )`: always an array.
    ArraySub(Vec<Stmt>),
    /// `$( … )`.
    SubExpr(Vec<Stmt>),
    /// `( pipeline )` or `( $x = 1 )`.
    Paren(Box<Stmt>),
    /// `@{ a = 1; b = … }` (`ordered`: `[ordered]@{}`).
    Hash(Vec<(Expr, Stmt)>),
    ScriptBlock(Arc<Block>),
    Unary(Un, Box<Expr>),
    Binary(Bin, Box<Expr>, Box<Expr>),
    /// `[int]$x`.
    Cast(String, Box<Expr>),
    /// `[string]` on its own (for `-is`, `-as`, `::`).
    Type(String),
    /// `$x.Name`, `$x.$name`; `stat`: `[Type]::Name`.
    Member { target: Box<Expr>, name: Box<Expr>, stat: bool },
    /// `$x.Name(args)`, `[Type]::Name(args)`.
    Call { target: Box<Expr>, name: String, args: Vec<Expr>, stat: bool },
    Index(Box<Expr>, Box<Expr>),
    Range(Box<Expr>, Box<Expr>),
    /// `$x++` / `$x--` (post) and `++$x` / `--$x` (pre).
    IncDec { target: Box<Expr>, delta: i64, post: bool },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Un {
    Not,
    Neg,
    Plus,
    BNot,
    /// Unary `-split` / `-join`.
    Split,
    Join,
    /// `,x`: a one-element array.
    Comma,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Bin {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    And,
    Or,
    Xor,
    BAnd,
    BOr,
    BXor,
    Shl,
    Shr,
    Format,
    /// `??`
    Coalesce,
    /// A comparison-style operator by its name without `-` and case
    /// prefix (`eq`, `like`, `match`, `replace`…) and its case sensitivity.
    Cmp(String, bool),
}
