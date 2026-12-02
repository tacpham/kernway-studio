//! Every programming language the code index reads, beyond the ones kernway
//! has its own outline parser for: their file extensions, comment markers and
//! declaration keywords — enough for symbols, uses, comments and search.
//!
//! The index must work on any project (PHP, Ruby, Scala, Dart, Lua, Elixir…),
//! not only on the languages the editor highlights. A table, not a parser per
//! language: declarations in these languages start with a keyword (`def`,
//! `class`, `function`, `defmodule`, `proc`…) followed by the name, plus a few
//! shapes without one (Lua `name = function`, R `name <- function`, Erlang
//! `name(…) ->`, Haskell `name ::`). Where a declaration ends is told by the
//! next declaration at the same or a lower indentation.

use crate::outline::Sym;

/// How a language writes comments and declarations.
pub struct Style {
    pub name: &'static str,
    /// Line comment markers (`//`, `#`, `--`…).
    pub line: &'static [&'static str],
    /// Block comment open / close (`/*` `*/`, `(*` `*)`, `{-` `-}`…).
    pub block: Option<(&'static str, &'static str)>,
    /// Keywords that start a declaration, the name after them.
    pub decl: &'static [&'static str],
    /// Words allowed before the keyword (`public static`, `export default`…).
    pub modifiers: &'static [&'static str],
    /// Declarations without a keyword in front.
    pub shapes: &'static [Shape],
}

#[derive(Clone, Copy)]
pub enum Shape {
    /// `name = function` / `local name = function` / `M.name = function` (Lua, JS-like).
    AssignFunction,
    /// `name <- function(` (R).
    ArrowFunction,
    /// `name(…) ->` at the start of a line (Erlang).
    ClauseArrow,
    /// `name ::` at the start of a line (Haskell, Elm, PureScript type signatures).
    TypeSignature,
    /// `ReturnType name(args) {` (C-like languages without a function keyword: Dart, Java-likes).
    CStyleFunction,
    /// `:label` (batch files).
    Label,
}

const C_MOD: &[&str] = &["public", "private", "protected", "internal", "static", "final", "abstract", "override", "open", "sealed", "async", "export", "default", "inline", "external", "const", "pub", "extern", "unsafe", "virtual", "partial", "readonly", "lazy", "implicit", "case", "data", "inner"];

/// The style of a file extension the index reads with this table.
pub fn style(ext: &str) -> Option<&'static Style> {
    let e = ext.to_ascii_lowercase();
    STYLES.iter().find(|(exts, _)| exts.split('|').any(|x| x == e)).map(|(_, s)| s)
}

/// Is this extension a language of the table?
pub fn known(ext: &str) -> bool {
    style(ext).is_some()
}

static STYLES: &[(&str, Style)] = &[
    ("php|phtml|php3|php4|php5|phps", Style { name: "PHP", line: &["//", "#"], block: Some(("/*", "*/")), decl: &["function", "class", "interface", "trait", "enum", "namespace"], modifiers: &["public", "private", "protected", "static", "final", "abstract", "readonly"], shapes: &[] }),
    ("rb|rake|gemspec|ru|erb", Style { name: "Ruby", line: &["#"], block: Some(("=begin", "=end")), decl: &["def", "class", "module"], modifiers: &["private", "protected", "public"], shapes: &[] }),
    ("cr", Style { name: "Crystal", line: &["#"], block: None, decl: &["def", "class", "module", "struct", "enum", "macro", "lib"], modifiers: &["private", "protected", "abstract"], shapes: &[] }),
    ("scala|sc|sbt", Style { name: "Scala", line: &["//"], block: Some(("/*", "*/")), decl: &["def", "class", "object", "trait", "enum", "given", "type", "val", "var"], modifiers: C_MOD, shapes: &[] }),
    ("dart", Style { name: "Dart", line: &["//", "///"], block: Some(("/*", "*/")), decl: &["class", "mixin", "extension", "enum", "typedef"], modifiers: &["abstract", "base", "final", "sealed", "interface", "static", "external", "factory"], shapes: &[Shape::CStyleFunction] }),
    ("lua", Style { name: "Lua", line: &["--"], block: Some(("--[[", "]]")), decl: &["function"], modifiers: &["local"], shapes: &[Shape::AssignFunction] }),
    ("ex|exs|heex", Style { name: "Elixir", line: &["#"], block: None, decl: &["defmodule", "def", "defp", "defmacro", "defmacrop", "defprotocol", "defimpl", "defstruct", "defguard"], modifiers: &[], shapes: &[] }),
    ("erl|hrl", Style { name: "Erlang", line: &["%"], block: None, decl: &["-module", "-record", "-type"], modifiers: &[], shapes: &[Shape::ClauseArrow] }),
    ("hs|lhs", Style { name: "Haskell", line: &["--"], block: Some(("{-", "-}")), decl: &["data", "newtype", "class", "instance", "type", "module"], modifiers: &[], shapes: &[Shape::TypeSignature] }),
    ("elm", Style { name: "Elm", line: &["--"], block: Some(("{-", "-}")), decl: &["type", "module", "port"], modifiers: &["alias"], shapes: &[Shape::TypeSignature] }),
    ("purs", Style { name: "PureScript", line: &["--"], block: Some(("{-", "-}")), decl: &["data", "newtype", "class", "instance", "type", "module"], modifiers: &[], shapes: &[Shape::TypeSignature] }),
    ("ml|mli", Style { name: "OCaml", line: &[], block: Some(("(*", "*)")), decl: &["let", "type", "module", "class", "exception", "val"], modifiers: &["rec"], shapes: &[] }),
    ("fs|fsi|fsx", Style { name: "F#", line: &["//"], block: Some(("(*", "*)")), decl: &["let", "type", "module", "member", "exception"], modifiers: &["rec", "private", "internal", "inline", "static", "abstract", "override", "mutable"], shapes: &[] }),
    ("clj|cljs|cljc|edn", Style { name: "Clojure", line: &[";"], block: None, decl: &["(defn", "(defn-", "(def", "(defmacro", "(defprotocol", "(defrecord", "(deftype", "(defmulti", "(ns"], modifiers: &[], shapes: &[] }),
    ("lisp|lsp|cl|el|scm|ss|rkt", Style { name: "Lisp", line: &[";"], block: None, decl: &["(defun", "(defmacro", "(defvar", "(defparameter", "(defclass", "(define", "(defstruct"], modifiers: &[], shapes: &[] }),
    ("pl|pm|t", Style { name: "Perl", line: &["#"], block: Some(("=pod", "=cut")), decl: &["sub", "package"], modifiers: &["my", "our"], shapes: &[] }),
    ("r", Style { name: "R", line: &["#"], block: None, decl: &["setClass", "setGeneric", "setMethod"], modifiers: &[], shapes: &[Shape::ArrowFunction] }),
    ("jl", Style { name: "Julia", line: &["#"], block: Some(("#=", "=#")), decl: &["function", "struct", "module", "macro", "abstract type", "primitive type"], modifiers: &["mutable", "Base."], shapes: &[] }),
    ("nim|nims", Style { name: "Nim", line: &["#"], block: Some(("#[", "]#")), decl: &["proc", "func", "method", "iterator", "macro", "template", "type", "converter"], modifiers: &[], shapes: &[] }),
    ("zig", Style { name: "Zig", line: &["//"], block: None, decl: &["fn", "test"], modifiers: &["pub", "export", "extern", "inline"], shapes: &[] }),
    ("v", Style { name: "V", line: &["//"], block: Some(("/*", "*/")), decl: &["fn", "struct", "enum", "interface", "type", "module"], modifiers: &["pub", "mut"], shapes: &[] }),
    ("d", Style { name: "D", line: &["//"], block: Some(("/*", "*/")), decl: &["class", "struct", "interface", "enum", "module", "template", "union"], modifiers: C_MOD, shapes: &[Shape::CStyleFunction] }),
    ("sol", Style { name: "Solidity", line: &["//"], block: Some(("/*", "*/")), decl: &["contract", "interface", "library", "function", "modifier", "event", "struct", "enum", "error"], modifiers: &["abstract"], shapes: &[] }),
    ("vue|svelte|astro", Style { name: "Vue / Svelte", line: &["//"], block: Some(("/*", "*/")), decl: &["function", "class", "const", "let"], modifiers: &["export", "async", "default"], shapes: &[Shape::AssignFunction] }),
    ("ps1|psm1|psd1", Style { name: "PowerShell", line: &["#"], block: Some(("<#", "#>")), decl: &["function", "filter", "class", "enum", "workflow", "configuration"], modifiers: &[], shapes: &[] }),
    ("bat|cmd", Style { name: "Batch", line: &["REM", "rem", "::"], block: None, decl: &[], modifiers: &[], shapes: &[Shape::Label] }),
    ("vb|vbs|bas|cls|frm", Style { name: "Visual Basic", line: &["'", "REM"], block: None, decl: &["Function", "Sub", "Class", "Module", "Property", "Structure", "Interface", "Enum"], modifiers: &["Public", "Private", "Friend", "Protected", "Shared", "Overrides", "Overridable", "Partial", "Async", "Static"], shapes: &[] }),
    ("pas|pp|dpr|lpr", Style { name: "Pascal", line: &["//"], block: Some(("{", "}")), decl: &["procedure", "function", "constructor", "destructor", "unit", "program"], modifiers: &["class"], shapes: &[] }),
    ("f|for|f77|f90|f95|f03|f08", Style { name: "Fortran", line: &["!"], block: None, decl: &["subroutine", "function", "module", "program", "type"], modifiers: &["pure", "elemental", "recursive", "integer", "real", "logical", "double precision"], shapes: &[] }),
    ("cob|cbl|cpy", Style { name: "COBOL", line: &["*>"], block: None, decl: &["PROGRAM-ID.", "SECTION.", "PARAGRAPH."], modifiers: &[], shapes: &[] }),
    ("gd", Style { name: "GDScript", line: &["#"], block: None, decl: &["func", "class", "class_name", "signal", "enum"], modifiers: &["static"], shapes: &[] }),
    ("tf|tfvars|hcl", Style { name: "Terraform / HCL", line: &["#", "//"], block: Some(("/*", "*/")), decl: &["resource", "data", "module", "variable", "output", "provider", "locals"], modifiers: &[], shapes: &[] }),
    ("proto", Style { name: "Protocol Buffers", line: &["//"], block: Some(("/*", "*/")), decl: &["message", "service", "enum", "rpc", "oneof"], modifiers: &[], shapes: &[] }),
    ("thrift", Style { name: "Thrift", line: &["//", "#"], block: Some(("/*", "*/")), decl: &["struct", "service", "enum", "exception", "union", "typedef"], modifiers: &[], shapes: &[] }),
    ("graphql|gql", Style { name: "GraphQL", line: &["#"], block: None, decl: &["type", "input", "enum", "interface", "union", "scalar", "query", "mutation", "subscription", "fragment", "schema", "directive"], modifiers: &["extend"], shapes: &[] }),
    ("cmake", Style { name: "CMake", line: &["#"], block: None, decl: &["function(", "macro("], modifiers: &[], shapes: &[] }),
    ("mk|mak", Style { name: "Make", line: &["#"], block: None, decl: &["define"], modifiers: &[], shapes: &[] }),
    ("groovy|gvy|gy|gsh|jenkinsfile", Style { name: "Groovy", line: &["//"], block: Some(("/*", "*/")), decl: &["def", "class", "interface", "trait", "enum"], modifiers: C_MOD, shapes: &[Shape::CStyleFunction] }),
    ("m", Style { name: "Objective-C / MATLAB", line: &["//", "%"], block: Some(("/*", "*/")), decl: &["@interface", "@implementation", "@protocol", "function", "classdef"], modifiers: &[], shapes: &[] }),
    ("ada|adb|ads", Style { name: "Ada", line: &["--"], block: None, decl: &["procedure", "function", "package", "task", "type"], modifiers: &["overriding", "not overriding"], shapes: &[] }),
    ("tcl", Style { name: "Tcl", line: &["#"], block: None, decl: &["proc", "namespace eval"], modifiers: &[], shapes: &[] }),
    ("awk", Style { name: "AWK", line: &["#"], block: None, decl: &["function"], modifiers: &[], shapes: &[] }),
    ("fish", Style { name: "fish", line: &["#"], block: None, decl: &["function"], modifiers: &[], shapes: &[] }),
    ("nix", Style { name: "Nix", line: &["#"], block: Some(("/*", "*/")), decl: &[], modifiers: &[], shapes: &[Shape::AssignFunction] }),
    ("hx", Style { name: "Haxe", line: &["//"], block: Some(("/*", "*/")), decl: &["function", "class", "interface", "enum", "typedef", "abstract"], modifiers: C_MOD, shapes: &[] }),
    ("cu|cuh|metal|glsl|hlsl|vert|frag|wgsl", Style { name: "Shaders / CUDA", line: &["//"], block: Some(("/*", "*/")), decl: &["struct", "fn", "class"], modifiers: &["__global__", "__device__", "kernel", "inline", "static"], shapes: &[Shape::CStyleFunction] }),
];

/// Words that look like a C-style function's name but are statements.
const NOT_A_NAME: &[&str] = &["if", "for", "while", "switch", "catch", "return", "else", "do", "try", "new", "throw", "sizeof", "await", "case", "when", "foreach", "using", "lock", "synchronized", "assert"];

/// The identifier `s` starts with. `dash`: names may hold `-` (PowerShell
/// `Get-Item`, Lisp `make-cart`).
fn ident_at(s: &str, dash: bool) -> Option<&str> {
    let s = s.trim_start();
    let end = s.find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '?' || c == '!' || dash && c == '-')).unwrap_or(s.len());
    let w = &s[..end];
    (!w.is_empty() && !w.starts_with(|c: char| c.is_ascii_digit())).then_some(w)
}

/// The name a declaration line declares, if it is one.
fn declares(line: &str, st: &Style) -> Option<(String, &'static str)> {
    let dash = matches!(st.name, "PowerShell" | "Clojure" | "Lisp" | "COBOL");
    let ident_at = |s| ident_at(s, dash);
    let t = line.trim_start();
    if t.is_empty() || st.line.iter().any(|m| t.starts_with(m)) {
        return None;
    }
    // Modifiers, then a keyword, then the name.
    let mut rest = t;
    loop {
        let before = rest;
        for m in st.modifiers {
            if let Some(r) = rest.strip_prefix(m)
                && (r.starts_with(' ') || m.ends_with('.'))
            {
                rest = r.trim_start();
            }
        }
        if rest == before {
            break;
        }
    }
    for k in st.decl {
        if let Some(r) = rest.strip_prefix(k) {
            // Erlang attributes take their name in parentheses: `-module(cart).`
            let after_kw_ok = k.ends_with('(') || k.ends_with('.') || r.starts_with(' ') || r.starts_with('\t') || k.starts_with('-') && r.starts_with('(');
            let r = if k.starts_with('-') { r.trim_start_matches('(') } else { r };
            if !after_kw_ok {
                continue;
            }
            let mut r = r.trim_start();
            // Terraform / HCL: `resource "aws_s3_bucket" "logs"` → logs; `variable "region"` → region.
            if r.starts_with('"') {
                let quoted: Vec<&str> = r.split('"').skip(1).step_by(2).take(2).collect();
                if let Some(n) = quoted.last() {
                    return Some((n.to_string(), kind_of(k)));
                }
            }
            // `def self.name`, `function Module.name`, `fn (r Recv) name` → name.
            if let Some(dot) = r.find(['.', ':']).filter(|&d| d < r.find([' ', '(', ')', '{', '<', '[', ',']).unwrap_or(r.len()) && !r[..d].contains(' ')) {
                r = &r[dot + 1..].trim_start_matches(':');
            }
            if let Some(n) = ident_at(r).filter(|n| !NOT_A_NAME.contains(n)) {
                return Some((n.to_string(), kind_of(k)));
            }
        }
    }
    for shape in st.shapes {
        match shape {
            Shape::AssignFunction => {
                // `local name = function`, `M.name = function(`, `name = async () =>`.
                if let Some(eq) = t.find('=') {
                    let (lhs, rhs) = (t[..eq].trim(), t[eq + 1..].trim_start());
                    if rhs.starts_with("function") || rhs.contains("=>") && rhs.starts_with(['(', 'a']) {
                        let name = lhs.trim_start_matches("local ").trim_start_matches("const ").trim_start_matches("let ").rsplit(['.', ':']).next().unwrap_or("");
                        if let Some(n) = ident_at(name).filter(|n| n.len() == name.len()) {
                            return Some((n.to_string(), "function"));
                        }
                    }
                }
            }
            Shape::ArrowFunction => {
                if let Some(i) = t.find("<- function").or_else(|| t.find("<-function")) {
                    let n = t[..i].trim();
                    if ident_at(n).is_some_and(|x| x.len() == n.len()) || n.contains('.') {
                        return Some((n.to_string(), "function"));
                    }
                }
            }
            Shape::ClauseArrow => {
                if !line.starts_with([' ', '\t']) && t.contains("->") {
                    let n = ident_at(t)?;
                    if t[n.len()..].starts_with('(') {
                        return Some((n.to_string(), "function"));
                    }
                }
            }
            Shape::TypeSignature => {
                if !line.starts_with([' ', '\t'])
                    && let Some(n) = ident_at(t)
                    && t[n.len()..].trim_start().starts_with("::")
                {
                    return Some((n.to_string(), "function"));
                }
            }
            Shape::CStyleFunction => {
                // `Type name(args) {` or `Future<void> name(…) async {` — a type, then the name, then `(`.
                let open = t.find('(')?;
                let head = t[..open].trim_end();
                let name = head.rsplit([' ', '\t', '*', '&', '>']).next()?;
                let ty = head[..head.len() - name.len()].trim();
                let tail = t[open..].trim_end();
                let opens = tail.ends_with('{') || tail.ends_with("=>") || tail.ends_with("async {") || tail.ends_with(')') && !tail.ends_with(");");
                if !ty.is_empty() && !ty.ends_with('=') && !ty.contains(['(', '=', ',', '.']) && opens
                    && let Some(n) = ident_at(name).filter(|n| n.len() == name.len() && !NOT_A_NAME.contains(n) && !NOT_A_NAME.contains(&ty))
                {
                    return Some((n.to_string(), "function"));
                }
            }
            Shape::Label => {
                if let Some(l) = t.strip_prefix(':').filter(|l| !l.starts_with(':'))
                    && let Some(n) = ident_at(l)
                {
                    return Some((n.to_string(), "function"));
                }
            }
        }
    }
    None
}

fn kind_of(keyword: &str) -> &'static str {
    let k = keyword.trim_start_matches(['(', '-', '@']).trim_end_matches(['(', '.']).to_ascii_lowercase();
    match k.as_str() {
        "class" | "object" | "struct" | "record" | "data" | "newtype" | "defstruct" | "defrecord" | "deftype" | "contract" | "message" | "@implementation" | "@interface" | "classdef" | "class_name" => "class",
        "interface" | "trait" | "protocol" | "mixin" | "defprotocol" | "@protocol" => "interface",
        "module" | "defmodule" | "namespace" | "package" | "unit" | "program" | "ns" | "library" | "lib" | "program-id" => "module",
        "enum" => "enum",
        "type" | "typedef" | "alias" | "input" | "union" | "scalar" => "type",
        _ => "function",
    }
}

/// The declarations of a file in a table language, with their extent.
pub fn symbols(text: &str, st: &Style) -> Vec<Sym> {
    let lines: Vec<&str> = text.lines().collect();
    let indent = |l: &str| l.len() - l.trim_start().len();
    let mut found: Vec<(usize, usize, String, &'static str)> = vec![]; // (line, indent, name, kind)
    let mut in_block = false;
    for (i, l) in lines.iter().enumerate() {
        if let Some((open, close)) = st.block {
            let t = l.trim_start();
            if in_block {
                if t.contains(close) {
                    in_block = false;
                }
                continue;
            }
            if t.starts_with(open) && !t[open.len()..].contains(close) {
                in_block = true;
                continue;
            }
        }
        if let Some((name, kind)) = declares(l, st) {
            found.push((i, indent(l), name, kind));
        }
    }
    // Depth by indentation; a declaration ends before the next one at its level or above.
    let mut out = vec![];
    let mut stack: Vec<usize> = vec![];
    for (n, (line, ind, name, kind)) in found.iter().enumerate() {
        while stack.last().is_some_and(|&top| top >= *ind) {
            stack.pop();
        }
        let depth = stack.len();
        stack.push(*ind);
        let next = found[n + 1..].iter().find(|(_, i2, ..)| i2 <= ind).map(|(l2, ..)| *l2).unwrap_or(lines.len());
        let mut end = next.saturating_sub(1).max(*line);
        while end > *line && lines[end].trim().is_empty() {
            end -= 1;
        }
        let col = lines[*line].find(name.as_str()).unwrap_or(0);
        out.push(Sym { name: name.clone(), kind, detail: String::new(), depth, start_line: *line, end_line: end, line: *line, col });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(ext: &str, src: &str) -> Vec<(String, &'static str, usize)> {
        symbols(src, style(ext).unwrap()).into_iter().map(|s| (s.name, s.kind, s.depth)).collect()
    }

    /// Purpose: the index reads the declarations of every common language,
    /// not only those with a built-in parser. Input: a small real-looking file
    /// per language. Expected: its classes / modules and functions by name,
    /// nested ones one level deeper; statements (`if (…) {`) never taken for
    /// functions.
    #[test]
    fn declarations_of_many_languages() {
        assert_eq!(
            names("php", "<?php\nnamespace App;\n\nfinal class Invoice {\n    public static function total(array $lines): int {\n        if ($x) {}\n    }\n}\nfunction helper() {}\n"),
            vec![("App".into(), "module", 0), ("Invoice".into(), "class", 0), ("total".into(), "function", 1), ("helper".into(), "function", 0)]
        );
        assert_eq!(
            names("rb", "module Billing\n  class Invoice\n    def total\n    end\n\n    def self.build(x)\n    end\n  end\nend\n"),
            vec![("Billing".into(), "module", 0), ("Invoice".into(), "class", 1), ("total".into(), "function", 2), ("build".into(), "function", 2)]
        );
        assert_eq!(
            names("scala", "object Main {\n  case class Line(n: Int)\n  def total(ls: List[Line]): Int = ls.map(_.n).sum\n}\n"),
            vec![("Main".into(), "class", 0), ("Line".into(), "class", 1), ("total".into(), "function", 1)]
        );
        assert_eq!(
            names("dart", "class Cart {\n  int total(List<int> xs) {\n    if (xs.isEmpty) {\n      return 0;\n    }\n  }\n  Future<void> save() async {\n  }\n}\n"),
            vec![("Cart".into(), "class", 0), ("total".into(), "function", 1), ("save".into(), "function", 1)]
        );
        assert_eq!(
            names("lua", "local M = {}\n\nfunction M.total(lines)\nend\n\nlocal function helper()\nend\n\nM.reset = function() end\n"),
            vec![("total".into(), "function", 0), ("helper".into(), "function", 0), ("reset".into(), "function", 0)]
        );
        assert_eq!(
            names("ex", "defmodule Shop.Cart do\n  def total(items), do: Enum.sum(items)\n  defp round(x), do: x\nend\n"),
            vec![("Cart".into(), "module", 0), ("total".into(), "function", 1), ("round".into(), "function", 1)]
        );
        assert_eq!(names("erl", "-module(cart).\ntotal(Items) ->\n    lists:sum(Items).\n"), vec![("cart".into(), "module", 0), ("total".into(), "function", 0)]);
        assert_eq!(names("hs", "module Cart where\n\ntotal :: [Int] -> Int\ntotal = sum\n"), vec![("Cart".into(), "module", 0), ("total".into(), "function", 0)]);
        assert_eq!(names("r", "total <- function(x) {\n  sum(x)\n}\n"), vec![("total".into(), "function", 0)]);
        assert_eq!(names("tf", "resource \"aws_s3_bucket\" \"logs\" {\n}\nvariable \"region\" {}\n"), vec![("logs".into(), "function", 0), ("region".into(), "function", 0)]);
        assert_eq!(names("ps1", "function Get-Total {\n}\n"), vec![("Get-Total".into(), "function", 0)]);
    }

    /// Purpose: a declaration's extent is known (the code graph says which
    /// function a use is in). Input: Ruby methods. Expected: each ends before
    /// the next one, blank lines left out.
    #[test]
    fn a_declaration_ends_before_the_next_at_its_level() {
        let s = symbols("class A\n  def one\n    x\n  end\n\n  def two\n  end\nend\n", style("rb").unwrap());
        assert_eq!((s[1].start_line, s[1].end_line), (1, 3));
        assert_eq!((s[0].start_line, s[0].end_line), (0, 7));
    }
}

