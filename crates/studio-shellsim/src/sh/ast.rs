//! The tree of a sh / bash script: commands with their lines, words with
//! their quoting kept (it decides splitting and globbing).

use std::sync::Arc;

/// A piece of a word.
#[derive(Clone, Debug, PartialEq)]
pub enum Part {
    /// Unquoted text: split / globbed / tilde-expanded.
    Lit(String),
    /// `'…'`, `$'…'` or a `\x` escape: taken as is.
    Quoted(String),
    /// `"…"`: its parts expand, without splitting or globbing.
    Double(Vec<Part>),
    /// `$x`, `${x…}`.
    Param(Box<Param>),
    /// `$(…)` / `` `…` ``.
    Command(Arc<Vec<Cmd>>),
    /// `$((…))`: the expression text (expanded, then evaluated).
    Arith(String),
}

/// `${name…}`.
#[derive(Clone, Debug, PartialEq)]
pub struct Param {
    pub name: String,
    /// `${a[i]}` / `${a[@]}`.
    pub index: Option<Word>,
    /// `${#x}`.
    pub length: bool,
    /// `${!x}` (indirect) / `${!a[@]}` (keys).
    pub indirect: bool,
    /// `:-`, `-`, `:=`, `=`, `:?`, `?`, `:+`, `+`, `#`, `##`, `%`, `%%`, `/`, `//`, `/#`, `/%`, `^`, `^^`, `,`, `,,`, `:` (substring).
    pub op: Option<String>,
    pub arg: Option<Word>,
    /// `${x/p/r}`'s replacement; `${x:o:l}`'s length.
    pub arg2: Option<Word>,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Word {
    pub parts: Vec<Part>,
}

impl Word {
    pub fn lit(s: &str) -> Word {
        Word { parts: vec![Part::Lit(s.into())] }
    }
    /// The word as plain text when it has no expansions (keywords, names).
    pub fn plain(&self) -> Option<String> {
        let mut s = String::new();
        for p in &self.parts {
            match p {
                Part::Lit(t) | Part::Quoted(t) => s.push_str(t),
                _ => return None,
            }
        }
        Some(s)
    }
    /// Unquoted and plain (a reserved word can only be that).
    pub fn bare(&self) -> Option<&str> {
        match self.parts.as_slice() {
            [Part::Lit(t)] => Some(t),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum RedirOp {
    /// `>` / `>|`
    Out,
    /// `>>`
    Append,
    /// `<`
    In,
    /// `<<` / `<<-`: the body (expanded when the delimiter was not quoted).
    Here { body: Word },
    /// `<<<`
    HereString,
    /// `>&N` / `<&N` / `>&-`
    Dup,
    /// `&>` / `&>>`
    Both { append: bool },
    /// `<>`
    ReadWrite,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Redir {
    /// The file descriptor (default 1 for output, 0 for input).
    pub fd: Option<u32>,
    pub op: RedirOp,
    pub target: Word,
}

/// `x=1`, `a=(1 2)`, `a[i]=1`, `x+=1`.
#[derive(Clone, Debug, PartialEq)]
pub struct Assign {
    pub name: String,
    pub index: Option<Word>,
    pub append: bool,
    pub value: AssignValue,
}

#[derive(Clone, Debug, PartialEq)]
pub enum AssignValue {
    Scalar(Word),
    /// `(a b [k]=v)`: items, an item with `[k]=` for keyed ones.
    Array(Vec<(Option<Word>, Word)>),
}

/// `[[ … ]]` before expansion: words and operators.
#[derive(Clone, Debug, PartialEq)]
pub enum CondTok {
    Word(Word),
    /// `&&`, `||`, `!`, `(`, `)`.
    Op(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Cmd {
    Simple { line: u32, assigns: Vec<Assign>, words: Vec<Word>, redirs: Vec<Redir> },
    /// `a | b | c`, `! a`.
    Pipeline { line: u32, negate: bool, cmds: Vec<Cmd> },
    /// `a && b || c`: (`true` = `&&`, command).
    AndOr { line: u32, first: Box<Cmd>, rest: Vec<(bool, Cmd)> },
    If { line: u32, branches: Vec<(Vec<Cmd>, Vec<Cmd>)>, otherwise: Option<Vec<Cmd>>, redirs: Vec<Redir> },
    While { line: u32, until: bool, cond: Vec<Cmd>, body: Vec<Cmd>, redirs: Vec<Redir> },
    For { line: u32, var: String, items: Option<Vec<Word>>, body: Vec<Cmd>, redirs: Vec<Redir> },
    /// `for ((init; cond; step))`.
    ForArith { line: u32, init: String, cond: String, step: String, body: Vec<Cmd>, redirs: Vec<Redir> },
    /// `case w in p1|p2) …;; esac` — arms: patterns, body, `;&` / `;;&` go on.
    Case { line: u32, word: Word, arms: Vec<(Vec<Word>, Vec<Cmd>, bool)>, redirs: Vec<Redir> },
    /// `{ …; }`
    Group { line: u32, body: Vec<Cmd>, redirs: Vec<Redir> },
    /// `( … )`
    Subshell { line: u32, body: Vec<Cmd>, redirs: Vec<Redir> },
    Function { line: u32, name: String, body: Arc<Cmd> },
    /// `(( expr ))`
    Arith { line: u32, expr: String },
    /// `[[ … ]]`
    Cond { line: u32, toks: Vec<CondTok> },
    /// `cmd &`
    Background { line: u32, cmd: Box<Cmd> },
}

impl Cmd {
    pub fn line(&self) -> u32 {
        match self {
            Cmd::Simple { line, .. }
            | Cmd::Pipeline { line, .. }
            | Cmd::AndOr { line, .. }
            | Cmd::If { line, .. }
            | Cmd::While { line, .. }
            | Cmd::For { line, .. }
            | Cmd::ForArith { line, .. }
            | Cmd::Case { line, .. }
            | Cmd::Group { line, .. }
            | Cmd::Subshell { line, .. }
            | Cmd::Function { line, .. }
            | Cmd::Arith { line, .. }
            | Cmd::Cond { line, .. }
            | Cmd::Background { line, .. } => *line,
        }
    }
}
