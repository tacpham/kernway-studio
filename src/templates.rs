//! Code templates, as in IntelliJ: **Live Templates** (an abbreviation +
//! Tab: `psvm`, `fori`, `sout`…), **Postfix Completion** (`expr.var`,
//! `cond.if`, `list.for` + Tab) and **Surround With** (⌥⌘T / Ctrl+Alt+T
//! around the selection). The same engine for every language and script,
//! with or without a language server.
//!
//! Templates are VS Code snippet files (`{ name: { prefix, body,
//! description } }`) with one extra field, `kind`: absent = live,
//! `"postfix"`, `"surround"`. Bodies use snippet syntax (`crate::snippet`)
//! with tabs for indentation and these variables: `${EXPR}` (the postfix
//! expression), `${SELECTION}` (the surrounded text), `${NAME}` (a variable
//! name suggested from the expression), `${FILE_STEM}`, `${DATE}`.
//!
//! Where they come from, later ones overriding earlier ones by name:
//! built in (`assets/templates/<language>.json`), the user's
//! (`<config>/kernway/templates/<language>.json`), the project's
//! (`.kernway/templates/<language>.json`). A VS Code `*.code-snippets` file
//! dropped in either folder is read too (its `scope` lists the languages).

use crate::highlight::Lang;
use crate::snippet::{self, Expanded};
use serde_json::Value as J;
use std::path::{Path, PathBuf};

mod builtin {
    include!(concat!(env!("OUT_DIR"), "/templates.rs"));
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Live,
    Postfix,
    Surround,
}

#[derive(Clone, Debug)]
pub struct Template {
    pub name: String,
    pub kind: Kind,
    pub prefix: String,
    pub body: String,
    pub description: String,
}

/// The template language of a file: by its extension where `Lang` is shared
/// (PowerShell is not shell, C++ is not C, Groovy is not Java).
pub fn lang_id(path: Option<&Path>, lang: Lang) -> Option<&'static str> {
    let ext = path.and_then(|p| p.extension()).and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    let name = path.and_then(|p| p.file_name()).and_then(|n| n.to_str()).unwrap_or("").to_ascii_lowercase();
    Some(match ext.as_str() {
        "ps1" | "psm1" | "psd1" => "powershell",
        "groovy" | "gradle" | "gvy" => "groovy",
        "cpp" | "cc" | "cxx" | "hpp" | "hh" | "hxx" | "mm" => "cpp",
        "html" | "htm" | "xhtml" => "xml",
        _ if name == "jenkinsfile" => "groovy",
        _ => match lang {
            Lang::Java => "java",
            Lang::Kotlin => "kotlin",
            Lang::CSharp => "csharp",
            Lang::Rust => "rust",
            Lang::Go => "go",
            Lang::Swift => "swift",
            Lang::C => "c",
            Lang::JavaScript => "javascript",
            Lang::TypeScript => "typescript",
            Lang::Python => "python",
            Lang::Shell => "shell",
            Lang::Sql => "sql",
            Lang::Dockerfile => "dockerfile",
            Lang::Yaml => "yaml",
            Lang::Xml => "xml",
            Lang::Markdown => "markdown",
            Lang::Css | Lang::Scss => "css",
            _ => return None,
        },
    })
}

/// VS Code language ids that mean one of ours (for `.code-snippets` scopes).
fn vscode_scope(id: &str) -> &[&str] {
    match id {
        "javascript" => &["javascript", "javascriptreact"],
        "typescript" => &["typescript", "typescriptreact"],
        "shell" => &["shellscript", "bash", "sh", "zsh"],
        "c" => &["c"],
        "cpp" => &["cpp"],
        "css" => &["css", "scss", "less"],
        "xml" => &["xml", "html"],
        other => match other {
            "java" => &["java"],
            "kotlin" => &["kotlin"],
            "csharp" => &["csharp"],
            "rust" => &["rust"],
            "go" => &["go"],
            "swift" => &["swift"],
            "python" => &["python"],
            "powershell" => &["powershell"],
            "sql" => &["sql"],
            "dockerfile" => &["dockerfile"],
            "yaml" => &["yaml"],
            "markdown" => &["markdown"],
            "groovy" => &["groovy"],
            _ => &[],
        },
    }
}

/// Templates of one JSON file (`scope`: keep those for `id` only).
pub fn parse(json: &str, id: &str, scoped: bool) -> Vec<Template> {
    let Ok(J::Object(m)) = serde_json::from_str::<J>(json) else { return vec![] };
    let mut v = vec![];
    for (name, t) in m {
        if scoped && let Some(scope) = t["scope"].as_str() {
            let ours = vscode_scope(id);
            if !scope.split(',').map(str::trim).any(|s| ours.contains(&s)) {
                continue;
            }
        }
        let body = match &t["body"] {
            J::String(s) => s.clone(),
            J::Array(a) => a.iter().filter_map(|l| l.as_str()).collect::<Vec<_>>().join("\n"),
            _ => continue,
        };
        let kind = match t["kind"].as_str() {
            Some("postfix") => Kind::Postfix,
            Some("surround") => Kind::Surround,
            _ => Kind::Live,
        };
        // VS Code allows several prefixes.
        let prefixes: Vec<String> = match &t["prefix"] {
            J::String(s) => vec![s.clone()],
            J::Array(a) => a.iter().filter_map(|p| p.as_str().map(str::to_string)).collect(),
            _ => vec![],
        };
        for prefix in prefixes.into_iter().filter(|p| !p.is_empty()) {
            v.push(Template { name: name.clone(), kind, prefix, body: body.clone(), description: t["description"].as_str().unwrap_or("").to_string() });
        }
    }
    v
}

/// The folders with the user's and the project's templates.
pub fn user_dirs(project: Option<&Path>) -> Vec<PathBuf> {
    let mut v = vec![];
    if let Some(d) = crate::settings::config_dir() {
        v.push(d.join("templates"));
    }
    if let Some(p) = project {
        v.push(p.join(crate::workspace::DIR).join("templates"));
    }
    v
}

/// Every template for `id`: built in, then the user's, then the project's
/// (a later one with the same name and kind replaces the earlier one).
pub fn all(id: &str, project: Option<&Path>) -> Vec<Template> {
    let mut v: Vec<Template> = builtin::BUILTIN.iter().filter(|(l, _)| *l == id).flat_map(|(_, j)| parse(j, id, false)).collect();
    for dir in user_dirs(project) {
        let mut extra = vec![];
        if let Ok(t) = std::fs::read_to_string(dir.join(format!("{id}.json"))) {
            extra.extend(parse(&t, id, false));
        }
        if let Ok(rd) = std::fs::read_dir(&dir) {
            for e in rd.flatten() {
                if e.path().extension().is_some_and(|x| x == "code-snippets")
                    && let Ok(t) = std::fs::read_to_string(e.path())
                {
                    extra.extend(parse(&t, id, true));
                }
            }
        }
        for t in extra {
            v.retain(|x| !(x.name == t.name && x.kind == t.kind && x.prefix == t.prefix));
            v.push(t);
        }
    }
    v
}

/// The languages with built-in templates.
pub fn builtin_ids() -> Vec<&'static str> {
    builtin::BUILTIN.iter().map(|(l, _)| *l).collect()
}

fn ident(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// A live template whose abbreviation ends at the caret: (template, its length).
pub fn live_at<'a>(templates: &'a [Template], before: &str) -> Option<(&'a Template, usize)> {
    let word: String = before.chars().rev().take_while(|c| ident(*c) || matches!(c, '#' | '@' | '!')).collect::<Vec<_>>().into_iter().rev().collect();
    if word.is_empty() {
        return None;
    }
    // The longest abbreviation that is the whole word typed.
    templates.iter().filter(|t| t.kind == Kind::Live && t.prefix == word).map(|t| (t, word.chars().count())).next()
}

/// The expression before `.key` at the caret: where it starts (in chars).
pub fn expression_start(before: &str) -> Option<usize> {
    let c: Vec<char> = before.chars().collect();
    let mut i = c.len();
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    while i > 0 {
        let ch = c[i - 1];
        if let Some(q) = quote {
            if ch == q && (i < 2 || c[i - 2] != '\\') {
                quote = None;
            }
            i -= 1;
            continue;
        }
        match ch {
            ')' | ']' | '}' => depth += 1,
            // A generic's `>` (`List<String>`), not `->` or a comparison.
            '>' if i >= 2 && !matches!(c[i - 2], '-' | ' ' | '=') => depth += 1,
            '(' | '[' | '{' | '<' if depth > 0 => depth -= 1,
            '"' | '\'' | '`' => quote = Some(ch),
            _ if depth > 0 => {}
            c2 if ident(c2) || matches!(c2, '.' | '$' | '@' | ':' | '?' | '!' | '&' | '*') => {
                // `a.b`, `a::b`, `a?.b`, `!x`, `&x`, `*p` belong to the expression.
            }
            _ => break,
        }
        i -= 1;
    }
    // `new Foo()` is one expression (Java, Kotlin, C#, JS, C++).
    if i >= 4 && c[i - 4..i].iter().collect::<String>() == "new " && (i == 4 || !ident(c[i - 5])) {
        i -= 4;
    }
    // Keywords like `return` are not part of it; leading spaces neither.
    while i < c.len() && c[i] == ' ' {
        i += 1;
    }
    (i < c.len()).then_some(i)
}

/// A postfix template at the caret (`expr.key`): (template, where the
/// expression starts in chars, the expression).
pub fn postfix_at<'a>(templates: &'a [Template], before: &str) -> Option<(&'a Template, usize, String)> {
    let key: String = before.chars().rev().take_while(|c| ident(*c)).collect::<Vec<_>>().into_iter().rev().collect();
    if key.is_empty() {
        return None;
    }
    let chars: Vec<char> = before.chars().collect();
    let dot = chars.len().checked_sub(key.chars().count() + 1)?;
    if chars.get(dot) != Some(&'.') {
        return None;
    }
    let t = templates.iter().find(|t| t.kind == Kind::Postfix && t.prefix == key)?;
    let head: String = chars[..dot].iter().collect();
    let start = expression_start(&head)?;
    let expr: String = chars[start..dot].iter().collect();
    (!expr.trim().is_empty()).then_some((t, start, expr))
}

/// A variable name for an expression: `user.getName()` → `name`,
/// `new ArrayList<>()` → `arrayList`, `items.size` → `size`.
pub fn suggest_name(expr: &str) -> String {
    let e = expr.trim().trim_start_matches("new ").trim_start_matches(['!', '&', '*']);
    // The last call or member: up to its `(` / `<` / `[`.
    let cut = e.find(['(', '<', '[']).map(|i| &e[..i]).unwrap_or(e);
    let last = cut.rsplit(['.', ':', ' ']).find(|s| !s.is_empty()).unwrap_or(cut);
    let mut name: String = last.chars().filter(|c| ident(*c)).collect();
    for p in ["get", "is", "has", "to", "as"] {
        if name.len() > p.len() && name.starts_with(p) && name[p.len()..].starts_with(|c: char| c.is_uppercase()) {
            name = name[p.len()..].to_string();
            break;
        }
    }
    let mut cs = name.chars();
    let name = match cs.next() {
        Some(f) => f.to_lowercase().collect::<String>() + cs.as_str(),
        None => "value".into(),
    };
    if name.chars().next().is_some_and(|c| c.is_ascii_digit()) { format!("v{name}") } else { name }
}

/// What a template is expanded with.
pub struct Ctx<'a> {
    /// One indent level (spaces, or a tab).
    pub unit: &'a str,
    /// The indentation of the line it goes on (prefixed to its 2nd… lines).
    pub base: &'a str,
    pub expr: &'a str,
    pub selection: &'a str,
    pub file_stem: &'a str,
}

/// A template's body, ready to insert at the caret: tabs turned into the
/// file's indentation, variables filled in, the stops located.
pub fn prepare(t: &Template, cx: &Ctx) -> Expanded {
    let name = suggest_name(cx.expr);
    let date = date_today();
    let mut out = String::new();
    for (n, line) in t.body.split('\n').enumerate() {
        if n > 0 {
            out.push('\n');
            out.push_str(cx.base);
        }
        let tabs = line.chars().take_while(|c| *c == '\t').count();
        let indent = cx.unit.repeat(tabs);
        out.push_str(&indent);
        let rest = &line[tabs..];
        // The selection keeps its own lines, each indented where ${SELECTION} sits.
        let sel = if rest.contains("${SELECTION}") || rest.contains("$SELECTION") || rest.contains("${TM_SELECTED_TEXT}") {
            let lines: Vec<&str> = cx.selection.split('\n').collect();
            let common = lines.iter().filter(|l| !l.trim().is_empty()).map(|l| l.chars().take_while(|c| *c == ' ' || *c == '\t').count()).min().unwrap_or(0);
            let sep = format!("\n{}{indent}", cx.base);
            lines.iter().map(|l| l.chars().skip(common).collect::<String>()).collect::<Vec<_>>().join(&sep)
        } else {
            String::new()
        };
        let rest = rest
            .replace("${SELECTION}", &snippet::escape(&sel))
            .replace("${TM_SELECTED_TEXT}", &snippet::escape(&sel))
            .replace("$SELECTION", &snippet::escape(&sel))
            .replace("${EXPR}", &snippet::escape(cx.expr))
            .replace("${NAME}", &snippet::escape(&name))
            .replace("${FILE_STEM}", &snippet::escape(cx.file_stem))
            .replace("${TM_FILENAME_BASE}", &snippet::escape(cx.file_stem))
            .replace("${DATE}", &date);
        out.push_str(&rest);
    }
    snippet::expand(&out, &|v| match v {
        "TM_FILENAME_BASE" | "FILE_STEM" => Some(cx.file_stem.to_string()),
        "CURRENT_YEAR" => Some(date[..4].to_string()),
        _ => None,
    })
}

/// Today as YYYY-MM-DD (UTC).
fn date_today() -> String {
    let days = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() / 86_400).unwrap_or(0) as i64;
    // Civil-from-days (Howard Hinnant).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(kind: Kind, prefix: &str, body: &str) -> Template {
        Template { name: prefix.into(), kind, prefix: prefix.into(), body: body.into(), description: String::new() }
    }

    #[test]
    fn abbreviations_and_postfix_at_the_caret() {
        let v = vec![t(Kind::Live, "fori", "x"), t(Kind::Postfix, "var", "${NAME} = ${EXPR}"), t(Kind::Postfix, "if", "if (${EXPR}) {}")];
        assert_eq!(live_at(&v, "    fori").map(|x| x.1), Some(4));
        assert!(live_at(&v, "    xfori").is_none(), "the whole word");
        let (tpl, start, expr) = postfix_at(&v, "    String s = user.getName().var").unwrap();
        assert_eq!((tpl.prefix.as_str(), expr.as_str()), ("var", "user.getName()"));
        assert_eq!(start, 15);
        let (_, _, e) = postfix_at(&v, "return a.b(c, d[1]).if").unwrap();
        assert_eq!(e, "a.b(c, d[1])", "not the keyword before it");
        let (_, _, e) = postfix_at(&v, "  !list.isEmpty().if").unwrap();
        assert_eq!(e, "!list.isEmpty()");
        let (_, _, e) = postfix_at(&v, r#"log("a.b").var"#).unwrap();
        assert_eq!(e, r#"log("a.b")"#);
        assert!(postfix_at(&v, "x.unknown").is_none());
        let (_, _, e) = postfix_at(&v, "new ArrayList<>().var").unwrap();
        assert_eq!(e, "new ArrayList<>()");
        assert_eq!(suggest_name("user.getName()"), "name");
        assert_eq!(suggest_name("new ArrayList<>()"), "arrayList");
        assert_eq!(suggest_name("repo.findAll(id)"), "findAll");
        assert_eq!(suggest_name("isReady()"), "ready");
    }

    #[test]
    fn bodies_indent_and_fill() {
        let cx = Ctx { unit: "    ", base: "  ", expr: "items", selection: "a();\n  b();", file_stem: "Order" };
        let e = prepare(&t(Kind::Postfix, "for", "for (${1:x} : ${EXPR}) {\n\t$0\n}"), &cx);
        assert_eq!(e.text, "for (x : items) {\n      \n  }");
        let e = prepare(&t(Kind::Surround, "if", "if (${1:cond}) {\n\t${SELECTION}\n}"), &cx);
        assert_eq!(e.text, "if (cond) {\n      a();\n        b();\n  }");
        let e = prepare(&t(Kind::Live, "cls", "class ${1:${FILE_STEM}} {}"), &cx);
        assert_eq!(e.text, "class Order {}");
        let e = prepare(&t(Kind::Live, "v", "${1:${NAME}} \\$x"), &Ctx { expr: "$weird}", ..cx });
        assert_eq!(e.text, "weird $x");
        assert_eq!(date_today().len(), 10);
    }

    /// Every built-in template of every language expands, with its stops in
    /// the text, its variables filled in and nothing of the syntax left over.
    #[test]
    fn every_builtin_template_expands() {
        let ids = builtin_ids();
        for want in ["java", "kotlin", "csharp", "rust", "go", "python", "javascript", "typescript", "c", "cpp", "shell", "powershell", "sql"] {
            assert!(ids.contains(&want), "{want} has templates");
        }
        let cx = Ctx { unit: "    ", base: "", expr: "items.size()", selection: "work();", file_stem: "Order" };
        let mut n = 0;
        for id in ids {
            let all = all(id, None);
            assert!(!all.is_empty(), "{id}");
            for t in &all {
                let e = prepare(t, &cx);
                n += 1;
                let len = e.text.chars().count();
                assert!(e.stops.iter().all(|s| s.ranges.iter().all(|&(a, b)| a <= b && b <= len)), "{id} {}: stops inside the text", t.name);
                // (`${x}` / `$1` can be the language's own: shell, Kotlin, JS strings.)
                for left in ["${EXPR}", "${SELECTION}", "${NAME}", "${FILE_STEM}", "\\$"] {
                    assert!(!e.text.contains(left), "{id} {}: {left:?} left in {:?}", t.name, e.text);
                }
                match t.kind {
                    Kind::Postfix => assert!(e.text.contains("items.size()"), "{id} {}: the expression", t.name),
                    Kind::Surround => assert!(e.text.contains("work();"), "{id} {}: the selection", t.name),
                    Kind::Live => {}
                }
            }
            // One template per abbreviation and kind.
            let mut seen = std::collections::HashSet::new();
            for t in &all {
                assert!(seen.insert((t.kind, t.prefix.clone())), "{id}: {:?} {} twice", t.kind, t.prefix);
            }
        }
        assert!(n > 500, "{n} templates");
        // Shell keeps its own `$` (escaped in the file), and has stops of its own.
        let sh = all("shell", None);
        let fori = sh.iter().find(|t| t.kind == Kind::Live && t.prefix == "if").map(|t| prepare(t, &cx)).expect("shell if");
        assert!(fori.stops.len() >= 2, "{fori:?}");
    }

    #[test]
    fn vscode_snippet_files_with_scope() {
        let j = r#"{ "Log": { "scope": "javascript,typescript", "prefix": ["log", "cl"], "body": ["console.log($1);"], "description": "Log" },
                    "Py": { "scope": "python", "prefix": "p", "body": "print($1)" } }"#;
        let v = parse(j, "typescript", true);
        assert_eq!(v.iter().map(|t| t.prefix.as_str()).collect::<Vec<_>>(), ["log", "cl"]);
        assert!(parse(j, "rust", true).is_empty());
    }
}
