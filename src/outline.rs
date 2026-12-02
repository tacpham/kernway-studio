//! A file's structure (IntelliJ's File Structure ⌘F12 and breadcrumbs):
//! its classes, functions, fields… as a tree.
//!
//! From the language server (`textDocument/documentSymbol`, hierarchical or
//! flat), or — for files without one (shell, PowerShell, SQL, Markdown,
//! YAML, Dockerfile, a server not installed yet) — kernway's own outline:
//! the declarations each language writes on a line of their own.

use crate::highlight::Lang;
use serde_json::Value as J;

#[derive(Clone, Debug, PartialEq)]
pub struct Sym {
    pub name: String,
    /// IntelliJ's word for it: class, method, function, field…
    pub kind: &'static str,
    pub detail: String,
    pub depth: usize,
    /// Where it is: the whole declaration (lines), and where its name is.
    pub start_line: usize,
    pub end_line: usize,
    pub line: usize,
    pub col: usize,
}

/// LSP SymbolKind → IntelliJ's word.
pub fn kind_name(k: u64) -> &'static str {
    match k {
        1 => "file",
        2 => "module",
        3 => "namespace",
        4 => "package",
        5 => "class",
        6 => "method",
        7 => "property",
        8 => "field",
        9 => "constructor",
        10 => "enum",
        11 => "interface",
        12 => "function",
        13 => "variable",
        14 => "constant",
        15 => "string",
        19 => "object",
        20 => "key",
        22 => "enum member",
        23 => "struct",
        24 => "event",
        25 => "operator",
        26 => "type parameter",
        _ => "symbol",
    }
}

/// A `documentSymbol` answer as a flat tree (parents before their children).
/// Positions are the server's (UTF-16 columns are close enough for a jump).
pub fn from_lsp(v: &J) -> Vec<Sym> {
    let mut out = vec![];
    let Some(items) = v.as_array() else { return out };
    // SymbolInformation[] (flat, with `location`): nest by containment.
    if items.first().is_some_and(|i| i.get("location").is_some()) {
        let mut flat: Vec<Sym> = items
            .iter()
            .map(|i| {
                let r = &i["location"]["range"];
                let (sl, el) = (r["start"]["line"].as_u64().unwrap_or(0) as usize, r["end"]["line"].as_u64().unwrap_or(0) as usize);
                Sym { name: i["name"].as_str().unwrap_or("").into(), kind: kind_name(i["kind"].as_u64().unwrap_or(0)), detail: i["containerName"].as_str().unwrap_or("").into(), depth: 0, start_line: sl, end_line: el, line: sl, col: r["start"]["character"].as_u64().unwrap_or(0) as usize }
            })
            .collect();
        flat.sort_by_key(|s| (s.start_line, std::cmp::Reverse(s.end_line)));
        let mut stack: Vec<usize> = vec![];
        for s in &mut flat {
            while stack.last().is_some_and(|&e| e < s.end_line || e < s.start_line) {
                stack.pop();
            }
            s.depth = stack.len();
            stack.push(s.end_line);
        }
        return flat;
    }
    fn walk(items: &[J], depth: usize, out: &mut Vec<Sym>) {
        for i in items {
            let r = &i["range"];
            let sel = if i["selectionRange"].is_object() { &i["selectionRange"] } else { r };
            out.push(Sym {
                name: i["name"].as_str().unwrap_or("").into(),
                kind: kind_name(i["kind"].as_u64().unwrap_or(0)),
                detail: i["detail"].as_str().unwrap_or("").into(),
                depth,
                start_line: r["start"]["line"].as_u64().unwrap_or(0) as usize,
                end_line: r["end"]["line"].as_u64().unwrap_or(0) as usize,
                line: sel["start"]["line"].as_u64().unwrap_or(0) as usize,
                col: sel["start"]["character"].as_u64().unwrap_or(0) as usize,
            });
            if let Some(c) = i["children"].as_array() {
                walk(c, depth + 1, out);
            }
        }
    }
    walk(items, 0, &mut out);
    out
}

fn indent(l: &str) -> usize {
    l.chars().take_while(|c| *c == ' ' || *c == '\t').map(|c| if c == '\t' { 4 } else { 1 }).sum()
}

/// The name after `word ` on a line (`function deploy {` → deploy).
fn after<'a>(t: &'a str, word: &str) -> Option<&'a str> {
    let rest = t.strip_prefix(word)?.strip_prefix(' ')?.trim_start();
    let end = rest.find(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | ':' | '$'))).unwrap_or(rest.len());
    (end > 0).then(|| &rest[..end])
}

/// kernway's own outline, for files without a language server.
pub fn builtin(text: &str, lang: Lang, powershell: bool) -> Vec<Sym> {
    let lines: Vec<&str> = text.lines().collect();
    let mut out: Vec<Sym> = vec![];
    let push = |out: &mut Vec<Sym>, name: &str, kind: &'static str, depth: usize, l: usize, col: usize| out.push(Sym { name: name.into(), kind, detail: String::new(), depth, start_line: l, end_line: l, line: l, col });
    match lang {
        Lang::Markdown => {
            let mut fence = false;
            for (l, line) in lines.iter().enumerate() {
                if line.trim_start().starts_with("```") {
                    fence = !fence;
                }
                if fence {
                    continue;
                }
                let n = line.chars().take_while(|c| *c == '#').count();
                if (1..=6).contains(&n) && line[n..].starts_with(' ') {
                    push(&mut out, line[n..].trim(), "heading", n - 1, l, n + 1);
                }
            }
        }
        Lang::Yaml => {
            for (l, line) in lines.iter().enumerate() {
                let t = line.trim_start();
                if t.starts_with('#') || t.starts_with('-') || t.is_empty() {
                    continue;
                }
                let ind = indent(line);
                // The keys that open a block (`web:`), not the values (`image: x`).
                if ind <= 4
                    && let Some((k, v)) = t.split_once(':')
                    && !k.contains(' ')
                    && (v.trim().is_empty() || v.trim_start().starts_with('#'))
                {
                    push(&mut out, k.trim_matches(['"', '\'']), "key", ind / 2, l, ind);
                }
            }
        }
        Lang::Dockerfile => {
            for (l, line) in lines.iter().enumerate() {
                let t = line.trim();
                if t.len() > 5 && t[..5].eq_ignore_ascii_case("FROM ") {
                    let name = t.to_ascii_lowercase().find(" as ").map(|i| t[i + 4..].trim().to_string()).unwrap_or_else(|| t[5..].trim().to_string());
                    push(&mut out, &name, "stage", 0, l, 0);
                }
            }
        }
        Lang::Sql => {
            for (l, line) in lines.iter().enumerate() {
                let up = line.trim_start().to_ascii_uppercase();
                let up = up.replace("CREATE OR REPLACE ", "CREATE ").replace(" IF NOT EXISTS", "");
                for (kw, kind) in [("TABLE", "table"), ("VIEW", "view"), ("PROCEDURE", "procedure"), ("FUNCTION", "function"), ("PACKAGE BODY", "package body"), ("PACKAGE", "package"), ("TRIGGER", "trigger"), ("INDEX", "index"), ("SEQUENCE", "sequence"), ("TYPE", "type")] {
                    let pre = format!("CREATE {kw} ");
                    if let Some(rest) = up.strip_prefix(&pre) {
                        let at = line.to_ascii_uppercase().find(rest.trim()).unwrap_or(0);
                        let name: String = line[at..].chars().take_while(|c| c.is_alphanumeric() || matches!(c, '_' | '.' | '"' | '`' | '[' | ']')).collect();
                        push(&mut out, name.trim_matches(['"', '`', '[', ']']), kind, 0, l, at);
                        break;
                    }
                }
            }
        }
        Lang::Shell if powershell => {
            for (l, line) in lines.iter().enumerate() {
                let t = line.trim_start();
                let low = t.to_ascii_lowercase();
                for (kw, kind) in [("function", "function"), ("filter", "function"), ("class", "class"), ("enum", "enum"), ("workflow", "function")] {
                    if low.starts_with(kw)
                        && let Some(n) = after(t, &t[..kw.len()])
                    {
                        push(&mut out, n, kind, usize::from(indent(line) > 0), l, line.len() - t.len());
                        break;
                    }
                }
            }
        }
        Lang::Shell => {
            for (l, line) in lines.iter().enumerate() {
                let t = line.trim_start();
                let name = after(t, "function").map(|n| n.trim_end_matches("()")).or_else(|| t.split_once("()").map(|(n, _)| n.trim()).filter(|n| !n.is_empty() && n.chars().all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | ':' | '.'))));
                if let Some(n) = name {
                    push(&mut out, n, "function", 0, l, line.len() - t.len());
                }
            }
        }
        _ => {
            // Any C-like / Python / Go / Rust… file whose server is not running yet:
            // its declarations, nested by indentation.
            let kws: &[(&str, &'static str)] = &[
                ("class", "class"), ("interface", "interface"), ("enum", "enum"), ("struct", "struct"), ("trait", "interface"), ("impl", "class"), ("object", "class"), ("record", "class"), ("namespace", "namespace"), ("module", "module"), ("mod", "module"),
                ("def", "function"), ("fn", "function"), ("fun", "function"), ("func", "function"), ("function", "function"), ("sub", "function"), ("type", "class"), ("protocol", "interface"), ("extension", "class"),
            ];
            let mods = ["pub", "pub(crate)", "public", "private", "protected", "internal", "static", "final", "abstract", "async", "export", "default", "open", "override", "sealed", "data", "inline", "unsafe", "extern", "const", "virtual", "partial", "fileprivate"];
            // The indentations of the classes still open, innermost last (their
            // members are one level in). A class ends at the first line at its own
            // indentation or left of it (its `}`, the next declaration): without
            // that, a nested class read earlier would take the outer class's
            // methods' locals as its fields.
            let mut classes: Vec<usize> = vec![];
            for (l, line) in lines.iter().enumerate() {
                let t = line.trim_start();
                if t.is_empty() || t.starts_with("//") || t.starts_with('#') && lang != Lang::Python || t.starts_with('*') {
                    continue;
                }
                // `{` alone on its line (C#'s style) opens the class above, it does not close it.
                if t != "{" {
                    while classes.last().is_some_and(|&ci| indent(line) <= ci) {
                        classes.pop();
                    }
                }
                let mut words = t.split_whitespace().peekable();
                while words.peek().is_some_and(|w| mods.contains(w) || w.starts_with('@')) {
                    words.next();
                }
                let Some(w) = words.next() else { continue };
                let Some(&(_, kind)) = kws.iter().find(|(k, _)| *k == w) else {
                    // Java, C#, Kotlin, TypeScript…: members without a keyword of their own.
                    // Only right inside a class (locals of a method are deeper).
                    if classes.last().is_some_and(|&ci| indent(line) == ci + 4)
                        && let Some((name, kind)) = member(t, lang)
                    {
                        let col = line.find(&name).unwrap_or(0);
                        push(&mut out, &name, kind, indent(line) / 4, l, col);
                    }
                    continue;
                };
                let Some(n) = words.next() else { continue };
                let name: String = n.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
                if name.is_empty() {
                    continue;
                }
                let col = line.find(&name).unwrap_or(0);
                if matches!(kind, "class" | "interface" | "enum" | "struct") {
                    classes.push(indent(line));
                }
                push(&mut out, &name, kind, indent(line) / 4, l, col);
            }
        }
    }
    // Each one lasts until the next at its depth or above.
    let n = lines.len().saturating_sub(1);
    for i in 0..out.len() {
        let d = out[i].depth;
        out[i].end_line = out[i + 1..].iter().find(|s| s.depth <= d).map(|s| s.start_line.saturating_sub(1)).unwrap_or(n).max(out[i].start_line);
    }
    // Code: a declaration also ends at its body's end — the first line after it
    // at its own indentation or left of it (its `}` / `end` belongs to it). So
    // the top-level code after a script's last function, or Python's
    // `if __name__ == "__main__":`, is not inside that function.
    if !matches!(lang, Lang::Markdown | Lang::Yaml | Lang::Dockerfile | Lang::Sql) {
        for s in &mut out {
            let ind = indent(lines[s.start_line]);
            for (l, line) in lines.iter().enumerate().take(s.end_line + 1).skip(s.start_line + 1) {
                let t = line.trim();
                if t.is_empty() || t.starts_with("//") || t.starts_with('#') || t.starts_with('*') || t == "{" || t == "(" {
                    continue;
                }
                if indent(line) > ind {
                    continue;
                }
                // Back at its indentation: a closing line is its last, anything else follows it.
                let closes = t.starts_with('}') || t.starts_with(')') || t == "end" || t.starts_with("end ") || t == "fi" || t == "done";
                s.end_line = if closes { l } else { l.saturating_sub(1).max(s.start_line) };
                break;
            }
        }
    }
    out
}

/// A class member declared without a keyword of its own (C-like languages):
/// `public Order place(Req r) {` → (place, method), `private final Http http;`
/// → (http, field). Statements (`return x;`, `foo(1);`, `if (…) {`) are not.
fn member(t: &str, lang: Lang) -> Option<(String, &'static str)> {
    if !matches!(lang, Lang::Java | Lang::CSharp | Lang::Kotlin | Lang::TypeScript | Lang::JavaScript | Lang::Swift | Lang::C) {
        return None;
    }
    const NOT: &[&str] = &["if", "for", "while", "switch", "catch", "return", "new", "else", "do", "try", "synchronized", "throw", "import", "package", "using", "case", "default", "break", "continue", "super", "this", "await", "yield", "assert", "var", "let", "const", "val"];
    let first = t.split(|c: char| !c.is_alphanumeric() && c != '_').next().unwrap_or("");
    if t.is_empty() || t.starts_with('@') || t.starts_with('}') || NOT.contains(&first) || t.starts_with("//") {
        return None;
    }
    let id = |s: &str| -> Option<String> {
        let n: String = s.trim_end().chars().rev().take_while(|c| c.is_alphanumeric() || *c == '_').collect::<String>().chars().rev().collect();
        (!n.is_empty() && !n.chars().next().is_some_and(|c| c.is_ascii_digit())).then_some(n)
    };
    // `= new Foo()`: the `(` belongs to the value; it is a field.
    let open = t.find('(').filter(|&o| t.find('=').is_none_or(|e| o < e));
    if let Some(open) = open {
        let head = &t[..open];
        // A declaration: something before the name (a type, a modifier), no `=`, `.`, `!` in it;
        // and it opens a body (`{`), or is an abstract / interface one (`;`), or continues.
        let words = head.split_whitespace().count();
        let decl = !head.contains(['=', '.', '!', '<']) || head.contains('>') && !head.contains('=');
        let ends = t.trim_end().ends_with('{') || t.trim_end().ends_with(',') || t.trim_end().ends_with('(') || (t.trim_end().ends_with(';') && words >= 2) || t.trim_end().ends_with(')') || t.contains(" throws ");
        if decl && ends && (words >= 2 || matches!(lang, Lang::TypeScript | Lang::JavaScript) && t.trim_end().ends_with('{')) {
            return id(head).map(|n| (n, "method"));
        }
        return None;
    }
    // A field: `<modifiers> Type name [= …];` at a class's level.
    let decl = t.split('=').next().unwrap_or(t).trim_end_matches(';');
    if (t.trim_end().ends_with(';') || matches!(lang, Lang::Kotlin | Lang::Swift | Lang::TypeScript)) && decl.split_whitespace().count() >= 2 && !decl.contains(['.', '[', '"']) {
        return id(decl.split(':').next().unwrap_or(decl)).map(|n| (n, "field"));
    }
    None
}

/// The symbols containing `line`, outermost first (breadcrumbs).
pub fn path_at(syms: &[Sym], line: usize) -> Vec<&Sym> {
    let mut v: Vec<&Sym> = syms.iter().filter(|s| s.start_line <= line && line <= s.end_line).collect();
    v.sort_by_key(|s| (s.depth, std::cmp::Reverse(s.end_line - s.start_line)));
    // One per depth (the innermost wins on ties).
    let mut out: Vec<&Sym> = vec![];
    for s in v {
        if out.last().is_none_or(|p| s.depth > p.depth) {
            out.push(s);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn hierarchical_and_flat_answers() {
        let h = json!([{ "name": "Order", "kind": 5, "range": { "start": { "line": 0, "character": 0 }, "end": { "line": 9, "character": 1 } }, "selectionRange": { "start": { "line": 0, "character": 6 }, "end": { "line": 0, "character": 11 } },
                         "children": [{ "name": "total", "kind": 6, "detail": "() -> f64", "range": { "start": { "line": 2, "character": 4 }, "end": { "line": 4, "character": 5 } }, "selectionRange": { "start": { "line": 2, "character": 8 }, "end": { "line": 2, "character": 13 } } }] }]);
        let v = from_lsp(&h);
        assert_eq!(v.iter().map(|s| (s.name.as_str(), s.kind, s.depth, s.line, s.col)).collect::<Vec<_>>(), [("Order", "class", 0, 0, 6), ("total", "method", 1, 2, 8)]);
        assert_eq!(path_at(&v, 3).iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["Order", "total"]);
        assert_eq!(path_at(&v, 7).iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["Order"]);
        let f = json!([{ "name": "A", "kind": 5, "location": { "uri": "file:///a", "range": { "start": { "line": 0, "character": 0 }, "end": { "line": 5, "character": 0 } } } },
                       { "name": "f", "kind": 12, "location": { "uri": "file:///a", "range": { "start": { "line": 1, "character": 2 }, "end": { "line": 2, "character": 0 } } } },
                       { "name": "B", "kind": 5, "location": { "uri": "file:///a", "range": { "start": { "line": 6, "character": 0 }, "end": { "line": 8, "character": 0 } } } }]);
        assert_eq!(from_lsp(&f).iter().map(|s| (s.name.as_str(), s.depth)).collect::<Vec<_>>(), [("A", 0), ("f", 1), ("B", 0)]);
    }

    /// Purpose: a nested class must end where it ends. Input: Java with a
    /// nested class before the outer class's methods (the language matrix's
    /// Shop.java shape). Expected: the methods belong to the outer class, the
    /// nested class holds only its own fields, a method's locals are not
    /// fields, and the breadcrumb inside `main` is Shop › main (it said
    /// Shop › Address › task).
    #[test]
    fn a_nested_class_ends_before_the_outer_class_methods() {
        let java = "public class Shop {\n    static class Address {\n        String city = \"Hanoi\";\n    }\n\n    static int total(List<Integer> items) {\n        int sum = 0;\n        return sum;\n    }\n\n    public static void main(String[] args) {\n        int count = 3;\n        Runnable task = () -> run();\n        System.out.println(count);\n    }\n}\n";
        let v = builtin(java, Lang::Java, false);
        let names = v.iter().map(|s| format!("{}{} {}", "  ".repeat(s.depth), s.kind, s.name)).collect::<Vec<_>>();
        assert_eq!(names, ["class Shop", "  class Address", "    field city", "  method total", "  method main"]);
        assert_eq!(path_at(&v, 13).iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["Shop", "main"]);
        // A script's code after its last function is outside it (the breadcrumb said `total`).
        let sh = "#!/bin/bash\ntotal() {\n  local sum=0\n  echo $sum\n}\n\ncount=3\necho start\n";
        let v = builtin(sh, Lang::Shell, false);
        assert_eq!((v[0].start_line, v[0].end_line), (1, 4), "total() ends at its brace");
        assert!(path_at(&v, 7).is_empty(), "top-level code is in no function");
        let py = "def total(items):\n    s = 0\n    return s\n\nif __name__ == \"__main__\":\n    total([1])\n";
        let v = builtin(py, Lang::Python, false);
        assert_eq!(v[0].end_line, 3, "a Python function ends before the next top-level line");
        assert!(path_at(&v, 5).is_empty());
        // C#: the brace on its own line keeps the class open.
        let cs = "class Shop\n{\n    int count;\n    void Main()\n    {\n        int x = 1;\n    }\n}\n";
        let v = builtin(cs, Lang::CSharp, false);
        assert_eq!(v.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["Shop", "count", "Main"]);
    }

    #[test]
    fn builtin_outlines() {
        let names = |v: Vec<Sym>| v.into_iter().map(|s| format!("{}{}", "  ".repeat(s.depth), s.name)).collect::<Vec<_>>();
        assert_eq!(names(builtin("#!/bin/bash\nbuild() {\n  make\n}\nfunction deploy {\n  :\n}\n", Lang::Shell, false)), ["build", "deploy"]);
        assert_eq!(names(builtin("function Get-Order {\n}\nclass Cart {\n}\n", Lang::Shell, true)), ["Get-Order", "Cart"]);
        assert_eq!(names(builtin("CREATE TABLE orders (id int);\ncreate or replace procedure pay_order(p int) as begin null; end;\n", Lang::Sql, false)), ["orders", "pay_order"]);
        assert_eq!(names(builtin("# Shop\n## Install\n```\n# not a heading\n```\n## Run\n", Lang::Markdown, false)), ["Shop", "  Install", "  Run"]);
        assert_eq!(names(builtin("services:\n  web:\n    image: x\n  db:\n    image: y\n", Lang::Yaml, false)), ["services", "  web", "  db"]);
        assert_eq!(names(builtin("FROM rust AS build\nRUN x\nFROM debian\n", Lang::Dockerfile, false)), ["build", "debian"]);
        let py = builtin("class Cart:\n    def total(self):\n        pass\n\ndef main():\n    pass\n", Lang::Python, false);
        assert_eq!(names(py.clone()), ["Cart", "  total", "main"]);
        assert_eq!(path_at(&py, 2).iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["Cart", "total"]);
        assert_eq!(names(builtin("pub struct Line {}\nimpl Line {\n    pub fn price(&self) {}\n}\n", Lang::Rust, false)), ["Line", "Line", "  price"]);
        // Java without its server: the class, its fields, constructor and methods — not the statements.
        let java = "@RestController\npublic class OrderController {\n    private final JdbcTemplate jdbc;\n    private final Map<String, Integer> stock = new HashMap<>();\n\n    public OrderController(JdbcTemplate jdbc) {\n        this.jdbc = jdbc;\n    }\n\n    @PostMapping\n    public Order place(@RequestBody OrderRequest req) {\n        long total = 0;\n        for (Line l : req.lines()) {\n            total += price(l);\n        }\n        if (total > 0) {\n            log.info(\"x\");\n        }\n        return new Order(total);\n    }\n\n    abstract int size();\n}\n";
        assert_eq!(names(builtin(java, Lang::Java, false)), ["OrderController", "  jdbc", "  stock", "  OrderController", "  place", "  size"]);
    }
}
