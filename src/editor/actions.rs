//! Editing actions by the keys, as in IntelliJ, for every language and
//! script (kernway's own; no language server needed):
//!
//! | Action | macOS | Windows / Linux |
//! |---|---|---|
//! | Complete Current Statement | ⇧⌘⏎ | Ctrl+Shift+Enter |
//! | Extend / Shrink Selection | ⌥↑ / ⌥↓ | Ctrl+W / Ctrl+Shift+W |
//! | Move Statement Up / Down | ⇧⌘↑ / ⇧⌘↓ | Ctrl+Shift+Up / Down |
//! | Move Line Up / Down | ⌥⇧↑ / ⌥⇧↓ | Alt+Shift+Up / Down |
//! | Duplicate Line or Selection | ⌘D | Ctrl+D |
//! | Delete Line | ⌘⌫ | Ctrl+Y |
//! | Comment with Line Comment | ⌘/ | Ctrl+/ |
//! | Comment with Block Comment | ⌥⌘/ | Ctrl+Shift+/ |
//! | Start New Line | ⇧⏎ | Shift+Enter |
//! | Start New Line Before Current | ⌥⌘⏎ | Ctrl+Alt+Enter |
//! | Join Lines | ⌃⇧J | Ctrl+Shift+J |
//! | Toggle Case | ⇧⌘U | Ctrl+Shift+U |
//!
//! Each one is a single Undo step.

use super::{EditorState, Pos, smart_enter};
use crate::buffer::Document;
use crate::highlight::Lang;
use eframe::egui::{Key, Modifiers};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum EditAct {
    CompleteStatement,
    ExtendSelection,
    ShrinkSelection,
    MoveStatementUp,
    MoveStatementDown,
    MoveLineUp,
    MoveLineDown,
    Duplicate,
    DeleteLine,
    LineComment,
    BlockComment,
    StartNewLine,
    NewLineBefore,
    JoinLines,
    ToggleCase,
}

const MAC: bool = cfg!(target_os = "macos");

impl EditAct {
    pub const ALL: [EditAct; 15] = [
        EditAct::CompleteStatement,
        EditAct::ExtendSelection,
        EditAct::ShrinkSelection,
        EditAct::MoveStatementUp,
        EditAct::MoveStatementDown,
        EditAct::MoveLineUp,
        EditAct::MoveLineDown,
        EditAct::Duplicate,
        EditAct::DeleteLine,
        EditAct::LineComment,
        EditAct::BlockComment,
        EditAct::StartNewLine,
        EditAct::NewLineBefore,
        EditAct::JoinLines,
        EditAct::ToggleCase,
    ];

    pub fn label(self) -> &'static str {
        match self {
            EditAct::CompleteStatement => "Complete Current Statement",
            EditAct::ExtendSelection => "Extend Selection",
            EditAct::ShrinkSelection => "Shrink Selection",
            EditAct::MoveStatementUp => "Move Statement Up",
            EditAct::MoveStatementDown => "Move Statement Down",
            EditAct::MoveLineUp => "Move Line Up",
            EditAct::MoveLineDown => "Move Line Down",
            EditAct::Duplicate => "Duplicate Line or Selection",
            EditAct::DeleteLine => "Delete Line",
            EditAct::LineComment => "Comment with Line Comment",
            EditAct::BlockComment => "Comment with Block Comment",
            EditAct::StartNewLine => "Start New Line",
            EditAct::NewLineBefore => "Start New Line Before Current",
            EditAct::JoinLines => "Join Lines",
            EditAct::ToggleCase => "Toggle Case",
        }
    }

    /// IntelliJ's shortcut for this OS.
    pub fn key(self) -> (Modifiers, Key) {
        let cmd = Modifiers::COMMAND;
        let (shift, alt, ctrl) = (Modifiers::SHIFT, Modifiers::ALT, Modifiers::CTRL);
        match self {
            EditAct::CompleteStatement => (cmd | shift, Key::Enter),
            EditAct::ExtendSelection if MAC => (alt, Key::ArrowUp),
            EditAct::ExtendSelection => (ctrl, Key::W),
            EditAct::ShrinkSelection if MAC => (alt, Key::ArrowDown),
            EditAct::ShrinkSelection => (ctrl | shift, Key::W),
            EditAct::MoveStatementUp => (cmd | shift, Key::ArrowUp),
            EditAct::MoveStatementDown => (cmd | shift, Key::ArrowDown),
            EditAct::MoveLineUp => (alt | shift, Key::ArrowUp),
            EditAct::MoveLineDown => (alt | shift, Key::ArrowDown),
            EditAct::Duplicate => (cmd, Key::D),
            EditAct::DeleteLine if MAC => (cmd, Key::Backspace),
            EditAct::DeleteLine => (ctrl, Key::Y),
            EditAct::LineComment => (cmd, Key::Slash),
            EditAct::BlockComment if MAC => (cmd | alt, Key::Slash),
            EditAct::BlockComment => (ctrl | shift, Key::Slash),
            EditAct::StartNewLine => (shift, Key::Enter),
            EditAct::NewLineBefore => (cmd | alt, Key::Enter),
            EditAct::JoinLines if MAC => (ctrl | shift, Key::J),
            EditAct::JoinLines => (ctrl | shift, Key::J),
            EditAct::ToggleCase => (cmd | shift, Key::U),
        }
    }

    /// The action for this key, if any (exact modifiers).
    pub fn for_key(m: Modifiers, k: Key) -> Option<EditAct> {
        EditAct::ALL.into_iter().find(|a| {
            let (am, ak) = a.key();
            ak == k && m.matches_exact(am)
        })
    }
}

/// The line comment of a language (None: it has none).
pub fn line_comment(lang: Lang) -> Option<&'static str> {
    Some(match lang {
        Lang::Python | Lang::Shell | Lang::Yaml | Lang::Toml | Lang::Dockerfile | Lang::Properties => "#",
        Lang::Sql => "--",
        Lang::Asm => ";",
        Lang::Xml | Lang::Markdown | Lang::Css | Lang::Json | Lang::Log | Lang::Plain => return None,
        Lang::Http => "#",
        _ => "//",
    })
}

/// The block comment of a language.
pub fn block_comment(lang: Lang) -> Option<(&'static str, &'static str)> {
    Some(match lang {
        Lang::Xml | Lang::Markdown => ("<!--", "-->"),
        Lang::Python | Lang::Shell | Lang::Yaml | Lang::Toml | Lang::Dockerfile | Lang::Properties | Lang::Json | Lang::Log | Lang::Plain | Lang::Http | Lang::Asm => return None,
        _ => ("/*", "*/"),
    })
}

fn indent_of(s: &str) -> String {
    s.chars().take_while(|c| *c == ' ' || *c == '\t').collect()
}

/// The lines the caret or selection covers (a selection ending at column 0
/// stops on the line before).
fn lines_of(st: &EditorState) -> (usize, usize) {
    match st.selection() {
        Some((a, b)) => (a.0, if b.1 == 0 && b.0 > a.0 { b.0 - 1 } else { b.0 }),
        None => (st.cursor.0, st.cursor.0),
    }
}

/// Run `a`. Returns false if it does not apply here (the key goes on).
pub fn run(a: EditAct, doc: &mut Document, st: &mut EditorState, lang: Lang, now: f64) -> bool {
    let ro = doc.is_read_only();
    if ro && !matches!(a, EditAct::ExtendSelection | EditAct::ShrinkSelection) {
        return false;
    }
    if !matches!(a, EditAct::ExtendSelection | EditAct::ShrinkSelection) {
        st.sel_stack.clear();
        doc.checkpoint(0, now, st.cursor);
    }
    match a {
        EditAct::CompleteStatement => complete_statement(doc, st, lang, now),
        EditAct::ExtendSelection => extend_selection(doc, st),
        EditAct::ShrinkSelection => {
            if let Some((anchor, cursor)) = st.sel_stack.pop() {
                st.anchor = anchor;
                st.cursor = cursor;
            }
        }
        EditAct::MoveLineUp | EditAct::MoveLineDown => move_lines(doc, st, a == EditAct::MoveLineUp, false),
        EditAct::MoveStatementUp | EditAct::MoveStatementDown => move_lines(doc, st, a == EditAct::MoveStatementUp, true),
        EditAct::Duplicate => duplicate(doc, st),
        EditAct::DeleteLine => delete_lines(doc, st),
        EditAct::LineComment => return line_comment_toggle(doc, st, lang),
        EditAct::BlockComment => return block_comment_toggle(doc, st, lang),
        EditAct::StartNewLine => {
            st.anchor = None;
            st.cursor.1 = doc.line_len(st.cursor.0);
            smart_enter(doc, st, lang, now);
        }
        EditAct::NewLineBefore => {
            let l = st.cursor.0;
            let ind = indent_of(&doc.line(l));
            let at = doc.char_idx(l, 0);
            st.invalidate_from(l);
            doc.insert(at, &format!("{ind}\n"));
            st.anchor = None;
            st.cursor = (l, ind.chars().count());
        }
        EditAct::JoinLines => join_lines(doc, st),
        EditAct::ToggleCase => toggle_case(doc, st),
    }
    st.scroll_to_cursor = true;
    st.desired_cells = None;
    true
}

/// Brackets / quotes opened on the line and not closed (in order).
fn unclosed(line: &str) -> Vec<char> {
    let mut stack = vec![];
    let mut quote: Option<char> = None;
    let mut prev = ' ';
    for c in line.chars() {
        if let Some(q) = quote {
            if c == q && prev != '\\' {
                quote = None;
            }
        } else {
            match c {
                '"' | '\'' | '`' => quote = Some(c),
                '(' | '[' => stack.push(c),
                ')' | ']' => {
                    stack.pop();
                }
                _ => {}
            }
        }
        prev = c;
    }
    if let Some(q) = quote {
        stack.push(q);
    }
    stack
}

/// ⇧⌘⏎: close what is open on the line, add what the statement needs (`;`,
/// ` {…}`, `:`, `; then … fi`), and start the next line.
fn complete_statement(doc: &mut Document, st: &mut EditorState, lang: Lang, now: f64) {
    let l = st.cursor.0;
    let text = doc.line(l).to_string();
    let ind = indent_of(&text);
    let unit = " ".repeat(crate::indent::unit(lang));
    let mut add: String = unclosed(&text).iter().rev().map(|c| match c {
        '(' => ')',
        '[' => ']',
        q => *q,
    }).collect();
    let line = format!("{}{add}", text.trim_end());
    let t = line.trim_start();
    let word = t.split(|c: char| !c.is_alphanumeric() && c != '_').next().unwrap_or("");
    let ends = |s: &str| line.ends_with(s);
    let mut block = false; // a `{ }` block to open
    let mut after = String::new(); // a line after the body (`fi`, `done`)
    match lang {
        Lang::Python => {
            if matches!(word, "def" | "class" | "if" | "elif" | "else" | "for" | "while" | "try" | "except" | "finally" | "with" | "async" | "match" | "case") && !ends(":") {
                add.push(':');
            }
        }
        Lang::Shell => match word {
            "if" | "elif" if !t.contains("then") => add.push_str("; then"),
            "for" | "while" | "until" if !t.contains(" do") => add.push_str("; do"),
            _ => {}
        },
        _ => {
            let control = matches!(word, "if" | "for" | "while" | "switch" | "catch" | "foreach" | "using" | "lock" | "when" | "fn" | "func" | "fun" | "function" | "impl" | "struct" | "class" | "interface" | "enum" | "trait" | "match" | "loop" | "else" | "try" | "do" | "init" | "guard" | "unsafe" | "mod" | "namespace");
            // A declaration `void f(int x)` / `public Order build()`: ends with `)` and is not a call statement.
            let decl = ends(")") && !t.contains('=') && !t.starts_with("return") && t.split_whitespace().count() >= 2 && !t.contains('.');
            if (control || decl) && !ends("{") && !ends(";") && !ends("}") {
                block = true;
            } else if !ends(";") && !ends("{") && !ends("}") && !ends(",") && !t.is_empty() && matches!(lang, Lang::Java | Lang::CSharp | Lang::C | Lang::JavaScript | Lang::TypeScript | Lang::Rust) {
                add.push(';');
            }
        }
    }
    if lang == Lang::Shell {
        if add.ends_with("; then") {
            after = "fi".into();
        } else if add.ends_with("; do") {
            after = "done".into();
        }
    }
    let end = doc.char_idx(l, doc.line_len(l));
    // Trailing spaces go: what is added sits right after the code.
    let trim_from = doc.char_idx(l, text.trim_end().chars().count());
    st.invalidate_from(l);
    doc.remove(trim_from, end);
    let mut ins = add;
    if block {
        ins.push_str(" {");
        after = "}".into();
    }
    if after.is_empty() {
        doc.insert(trim_from, &ins);
        st.anchor = None;
        st.cursor = (l, doc.line_len(l));
        // The next statement's line (indented by Enter).
        smart_enter(doc, st, lang, now);
        return;
    }
    ins.push_str(&format!("\n{ind}{unit}\n{ind}{after}"));
    doc.insert(trim_from, &ins);
    st.anchor = None;
    st.cursor = (l + 1, ind.chars().count() + unit.chars().count());
}

/// ⌥↑: the next bigger unit around the selection — word, string, the inside
/// of brackets, the brackets, the line, the lines of a block, everything.
fn extend_selection(doc: &mut Document, st: &mut EditorState) {
    let Some(rope) = doc.rope() else { return };
    let text = rope.to_string();
    let cs: Vec<char> = text.chars().collect();
    let (a, b) = match st.selection() {
        Some((x, y)) => (doc.char_idx(x.0, x.1), doc.char_idx(y.0, y.1)),
        None => {
            let c = doc.char_idx(st.cursor.0, st.cursor.1);
            (c, c)
        }
    };
    let mut cands: Vec<(usize, usize)> = vec![];
    // The word.
    let id = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    let (mut ws, mut we) = (a, b);
    while ws > 0 && id(cs[ws - 1]) {
        ws -= 1;
    }
    while we < cs.len() && id(cs[we]) {
        we += 1;
    }
    cands.push((ws, we));
    // Brackets and quotes around: their inside, then them.
    let mut depth: Vec<(char, usize)> = vec![];
    let mut pairs: Vec<(usize, usize)> = vec![];
    let mut quote: Option<(char, usize)> = None;
    for (i, &c) in cs.iter().enumerate() {
        if let Some((q, s)) = quote {
            if c == q && (i == 0 || cs[i - 1] != '\\') {
                pairs.push((s, i));
                quote = None;
            } else if c == '\n' && q != '`' {
                quote = None;
            }
            continue;
        }
        match c {
            '"' | '\'' | '`' => quote = Some((c, i)),
            '(' | '[' | '{' | '<' if c != '<' || cs.get(i + 1).is_some_and(|n| n.is_alphabetic() || *n == '/') => depth.push((c, i)),
            ')' | ']' | '}' | '>' => {
                let open = match c {
                    ')' => '(',
                    ']' => '[',
                    '}' => '{',
                    _ => '<',
                };
                if let Some(k) = depth.iter().rposition(|d| d.0 == open) {
                    let (_, s) = depth[k];
                    depth.truncate(k);
                    pairs.push((s, i));
                }
            }
            _ => {}
        }
    }
    for (s, e) in pairs {
        if s < a && e >= b {
            // Inside (trimmed of the line breaks of a block), then with the brackets.
            let mut is = s + 1;
            let mut ie = e;
            while is < ie && cs[is].is_whitespace() {
                is += 1;
            }
            while ie > is && cs[ie - 1].is_whitespace() {
                ie -= 1;
            }
            cands.push((is, ie));
            cands.push((s, e + 1));
        }
    }
    // The line (without its indentation), then whole lines.
    let (la, lb) = (doc.pos_of_char(a).0, doc.pos_of_char(b).0);
    let start = doc.char_idx(la, 0);
    let first = doc.line(la);
    let ind = indent_of(&first).chars().count();
    let last_end = doc.char_idx(lb, doc.line_len(lb));
    let last_trim = doc.char_idx(lb, doc.line(lb).trim_end().chars().count());
    cands.push((start + ind, last_trim.max(start + ind)));
    cands.push((start, last_end));
    cands.push((0, cs.len()));
    // The smallest one bigger than the selection.
    let best = cands.into_iter().filter(|&(s, e)| s <= a && e >= b && (s, e) != (a, b) && e > s).min_by_key(|&(s, e)| e - s);
    if let Some((s, e)) = best {
        st.sel_stack.push((st.anchor, st.cursor));
        st.anchor = Some(doc.pos_of_char(s));
        st.cursor = doc.pos_of_char(e);
    }
}

/// The last line of the block a line opens (`{` at its end, or a Python /
/// YAML line followed by deeper-indented ones), else the line itself.
fn block_end(doc: &Document, l: usize) -> usize {
    let t = doc.line(l);
    let trimmed = t.trim_end();
    let n = doc.line_count();
    if trimmed.ends_with('{') {
        let mut depth = 0i32;
        for k in l..n {
            for c in doc.line(k).chars() {
                match c {
                    '{' => depth += 1,
                    '}' => depth -= 1,
                    _ => {}
                }
            }
            if depth <= 0 {
                return k;
            }
        }
        return l;
    }
    if trimmed.ends_with(':') {
        let ind = indent_of(&t).chars().count();
        let mut last = l;
        for k in l + 1..n {
            let x = doc.line(k);
            if x.trim().is_empty() {
                continue;
            }
            if indent_of(&x).chars().count() <= ind {
                break;
            }
            last = k;
        }
        return last;
    }
    l
}

/// Move the lines of the selection (or the caret's) up / down one line; a
/// statement moves with its block and jumps over the neighbouring statement's.
fn move_lines(doc: &mut Document, st: &mut EditorState, up: bool, statement: bool) {
    let (a, mut b) = lines_of(st);
    if statement {
        b = b.max(block_end(doc, a));
    }
    let n = doc.line_count();
    // The neighbour: a line, or for a statement the neighbouring block.
    let (na, nb) = if up {
        if a == 0 {
            return;
        }
        let mut s = a - 1;
        if statement {
            // A block above ends with `}`: the whole of it.
            if doc.line(s).trim() == "}" {
                let mut k = s;
                while k > 0 && block_end(doc, k) != s {
                    k -= 1;
                }
                if block_end(doc, k) == s {
                    s = k;
                }
            }
        }
        (s, a - 1)
    } else {
        if b + 1 >= n {
            return;
        }
        let e = if statement { block_end(doc, b + 1) } else { b + 1 };
        (b + 1, e)
    };
    let line_text = |doc: &Document, x: usize, y: usize| -> String { (x..=y).map(|k| doc.line(k).to_string()).collect::<Vec<_>>().join("\n") };
    let ours = line_text(doc, a, b);
    let theirs = line_text(doc, na, nb);
    let (from, to) = if up { (na, b) } else { (a, nb) };
    let start = doc.char_idx(from, 0);
    let end = doc.char_idx(to, doc.line_len(to));
    let new = if up { format!("{ours}\n{theirs}") } else { format!("{theirs}\n{ours}") };
    st.invalidate_from(from);
    doc.remove(start, end);
    doc.insert(start, &new);
    let shift = (nb - na + 1) as isize * if up { -1 } else { 1 };
    fn mv(p: Pos, shift: isize) -> Pos {
        ((p.0 as isize + shift) as usize, p.1)
    }
    st.cursor = mv(st.cursor, shift);
    st.anchor = st.anchor.map(|p| mv(p, shift));
}

/// ⌘D: the selection again after it, or the line again below it.
fn duplicate(doc: &mut Document, st: &mut EditorState) {
    if let Some((a, b)) = st.selection() {
        let (x, y) = (doc.char_idx(a.0, a.1), doc.char_idx(b.0, b.1));
        let text: String = doc.rope().map(|r| r.slice(x..y).to_string()).unwrap_or_default();
        st.invalidate_from(a.0);
        doc.insert(y, &text);
        st.anchor = Some(doc.pos_of_char(y));
        st.cursor = doc.pos_of_char(y + text.chars().count());
        return;
    }
    let l = st.cursor.0;
    let text = doc.line(l).to_string();
    let end = doc.char_idx(l, doc.line_len(l));
    st.invalidate_from(l);
    doc.insert(end, &format!("\n{text}"));
    st.cursor = (l + 1, st.cursor.1);
}

/// ⌘⌫: the lines of the selection (or the caret's) go.
fn delete_lines(doc: &mut Document, st: &mut EditorState) {
    let (a, b) = lines_of(st);
    let n = doc.line_count();
    let start = if b + 1 >= n && a > 0 { doc.char_idx(a - 1, doc.line_len(a - 1)) } else { doc.char_idx(a, 0) };
    let end = if b + 1 < n { doc.char_idx(b + 1, 0) } else { doc.char_idx(b, doc.line_len(b)) };
    st.invalidate_from(a.saturating_sub(1));
    doc.remove(start, end);
    let l = a.min(doc.line_count().saturating_sub(1));
    st.anchor = None;
    st.cursor = (l, st.cursor.1.min(doc.line_len(l)));
}

/// ⌘/: comment the lines out, or back in when they all are.
fn line_comment_toggle(doc: &mut Document, st: &mut EditorState, lang: Lang) -> bool {
    let Some(tok) = line_comment(lang) else { return block_comment_toggle(doc, st, lang) };
    let (a, b) = lines_of(st);
    let lines: Vec<String> = (a..=b).map(|l| doc.line(l).to_string()).collect();
    let all = lines.iter().filter(|l| !l.trim().is_empty()).all(|l| l.trim_start().starts_with(tok));
    // IntelliJ puts the comment at the smallest indentation of the lines.
    let col = lines.iter().filter(|l| !l.trim().is_empty()).map(|l| indent_of(l).chars().count()).min().unwrap_or(0);
    st.invalidate_from(a);
    for (k, line) in lines.iter().enumerate() {
        let l = a + k;
        if line.trim().is_empty() {
            continue;
        }
        if all {
            let at = indent_of(line).chars().count();
            let s = doc.char_idx(l, at);
            let n = tok.chars().count() + usize::from(line.trim_start()[tok.len()..].starts_with(' '));
            doc.remove(s, s + n);
            if st.cursor.0 == l {
                st.cursor.1 = st.cursor.1.saturating_sub(n);
            }
        } else {
            let s = doc.char_idx(l, col);
            doc.insert(s, &format!("{tok} "));
            if st.cursor.0 == l && st.cursor.1 >= col {
                st.cursor.1 += tok.chars().count() + 1;
            }
        }
    }
    // Several lines: the caret goes down a line after commenting one (IntelliJ).
    if a == b && st.selection().is_none() && a + 1 < doc.line_count() {
        st.cursor = (a + 1, st.cursor.1.min(doc.line_len(a + 1)));
    } else if let Some(anchor) = st.anchor {
        st.anchor = Some((anchor.0, anchor.1.min(doc.line_len(anchor.0))));
        st.cursor.1 = st.cursor.1.min(doc.line_len(st.cursor.0));
    }
    true
}

/// ⌥⌘/: the selection in a block comment, or out of the one it is.
fn block_comment_toggle(doc: &mut Document, st: &mut EditorState, lang: Lang) -> bool {
    let Some((open, close)) = block_comment(lang) else { return false };
    let (a, b) = st.selection().unwrap_or_else(|| {
        let l = st.cursor.0;
        let ind = indent_of(&doc.line(l)).chars().count();
        ((l, ind), (l, doc.line_len(l)))
    });
    let (x, y) = (doc.char_idx(a.0, a.1), doc.char_idx(b.0, b.1));
    let text: String = doc.rope().map(|r| r.slice(x..y).to_string()).unwrap_or_default();
    st.invalidate_from(a.0);
    let t = text.trim();
    if t.starts_with(open) && t.ends_with(close) && t.len() >= open.len() + close.len() {
        let inner = t[open.len()..t.len() - close.len()].trim().to_string();
        doc.remove(x, y);
        doc.insert(x, &inner);
        st.anchor = Some(doc.pos_of_char(x));
        st.cursor = doc.pos_of_char(x + inner.chars().count());
    } else {
        let new = format!("{open} {text} {close}");
        doc.remove(x, y);
        doc.insert(x, &new);
        st.anchor = Some(doc.pos_of_char(x));
        st.cursor = doc.pos_of_char(x + new.chars().count());
    }
    true
}

/// ⌃⇧J: the next line onto this one, one space between (none after `(` /
/// before `)`), its indentation gone.
fn join_lines(doc: &mut Document, st: &mut EditorState) {
    let (a, b) = lines_of(st);
    let times = if b > a { b - a } else { 1 };
    let l = a;
    for _ in 0..times {
        if l + 1 >= doc.line_count() {
            break;
        }
        let cur = doc.line(l).trim_end().to_string();
        let next = doc.line(l + 1).trim_start().to_string();
        let sep = if cur.ends_with('(') || cur.ends_with('[') || next.starts_with(')') || next.starts_with(']') || next.starts_with('.') || cur.is_empty() || next.is_empty() { "" } else { " " };
        let s = doc.char_idx(l, cur.chars().count());
        let e = doc.char_idx(l + 1, doc.line_len(l + 1));
        st.invalidate_from(l);
        doc.remove(s, e);
        doc.insert(s, &format!("{sep}{next}"));
        st.anchor = None;
        st.cursor = (l, cur.chars().count());
    }
}

/// ⇧⌘U: the selection (or the word) in upper case, or lower when it already is.
fn toggle_case(doc: &mut Document, st: &mut EditorState) {
    let (x, y) = match st.selection() {
        Some((a, b)) => (doc.char_idx(a.0, a.1), doc.char_idx(b.0, b.1)),
        None => {
            let (l, c) = st.cursor;
            let cs: Vec<char> = doc.line(l).chars().collect();
            let (mut s, mut e) = (c.min(cs.len()), c.min(cs.len()));
            while s > 0 && cs[s - 1].is_alphanumeric() {
                s -= 1;
            }
            while e < cs.len() && cs[e].is_alphanumeric() {
                e += 1;
            }
            (doc.char_idx(l, s), doc.char_idx(l, e))
        }
    };
    let text: String = doc.rope().map(|r| r.slice(x..y).to_string()).unwrap_or_default();
    let new = if text.chars().any(|c| c.is_lowercase()) { text.to_uppercase() } else { text.to_lowercase() };
    if new == text {
        return;
    }
    st.invalidate_from(doc.pos_of_char(x).0);
    doc.remove(x, y);
    doc.insert(x, &new);
    st.anchor = Some(doc.pos_of_char(x));
    st.cursor = doc.pos_of_char(x + new.chars().count());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(t: &str) -> Document {
        Document::from_text(t)
    }

    fn text(d: &Document) -> String {
        d.rope().unwrap().to_string()
    }

    fn st(cursor: Pos) -> EditorState {
        EditorState { cursor, ..Default::default() }
    }

    #[test]
    fn complete_statement_per_language() {
        let mut d = doc("    foo(bar(1\n");
        let mut s = st((0, 13));
        run(EditAct::CompleteStatement, &mut d, &mut s, Lang::Java, 0.0);
        assert_eq!(text(&d), "    foo(bar(1));\n    \n");
        let mut d = doc("    if (x > 1\n");
        let mut s = st((0, 5));
        run(EditAct::CompleteStatement, &mut d, &mut s, Lang::Java, 0.0);
        assert_eq!(text(&d), "    if (x > 1) {\n        \n    }\n");
        assert_eq!(s.cursor, (1, 8));
        let mut d = doc("def total(items)\n");
        let mut s = st((0, 3));
        run(EditAct::CompleteStatement, &mut d, &mut s, Lang::Python, 0.0);
        assert_eq!(text(&d), "def total(items):\n    \n");
        let mut d = doc("if [ -f a ]\n");
        let mut s = st((0, 0));
        run(EditAct::CompleteStatement, &mut d, &mut s, Lang::Shell, 0.0);
        assert_eq!(text(&d), "if [ -f a ]; then\n    \nfi\n");
        let mut d = doc("let x = f(1\n");
        let mut s = st((0, 0));
        run(EditAct::CompleteStatement, &mut d, &mut s, Lang::Go, 0.0);
        assert_eq!(text(&d), "let x = f(1)\n\n", "no `;` in Go");
    }

    #[test]
    fn extend_and_shrink() {
        let mut d = doc("f(a, \"hi there\", g(b))\n");
        let mut s = st((0, 9)); // in "there"
        let sel = |s: &EditorState| s.selection();
        run(EditAct::ExtendSelection, &mut d, &mut s, Lang::Java, 0.0);
        assert_eq!(sel(&s), Some(((0, 9), (0, 14))), "the word");
        run(EditAct::ExtendSelection, &mut d, &mut s, Lang::Java, 0.0);
        assert_eq!(sel(&s), Some(((0, 6), (0, 14))), "the string's inside");
        run(EditAct::ExtendSelection, &mut d, &mut s, Lang::Java, 0.0);
        assert_eq!(sel(&s), Some(((0, 5), (0, 15))), "the string");
        run(EditAct::ExtendSelection, &mut d, &mut s, Lang::Java, 0.0);
        assert_eq!(sel(&s), Some(((0, 2), (0, 21))), "the arguments");
        run(EditAct::ShrinkSelection, &mut d, &mut s, Lang::Java, 0.0);
        assert_eq!(sel(&s), Some(((0, 5), (0, 15))), "back");
    }

    #[test]
    fn move_duplicate_delete_comment_join_case() {
        let mut d = doc("a\nb\nc\n");
        let mut s = st((1, 0));
        run(EditAct::MoveLineUp, &mut d, &mut s, Lang::Java, 0.0);
        assert_eq!((text(&d).as_str(), s.cursor), ("b\na\nc\n", (0, 0)));
        // A statement moves with its block, over the neighbouring one.
        let mut d = doc("x();\nif (a) {\n  y();\n}\nz();\n");
        let mut s = st((0, 0));
        run(EditAct::MoveStatementDown, &mut d, &mut s, Lang::Java, 0.0);
        assert_eq!(text(&d), "if (a) {\n  y();\n}\nx();\nz();\n");
        assert_eq!(s.cursor, (3, 0));
        let mut s = st((0, 0));
        run(EditAct::MoveStatementDown, &mut d, &mut s, Lang::Java, 0.0);
        assert_eq!(text(&d), "x();\nif (a) {\n  y();\n}\nz();\n", "the block jumps over x()");
        let mut d = doc("one\n");
        let mut s = st((0, 1));
        run(EditAct::Duplicate, &mut d, &mut s, Lang::Java, 0.0);
        assert_eq!((text(&d).as_str(), s.cursor), ("one\none\n", (1, 1)));
        run(EditAct::DeleteLine, &mut d, &mut s, Lang::Java, 0.0);
        assert_eq!(text(&d), "one\n");
        let mut d = doc("  a();\n    b();\n");
        let mut s = st((0, 0));
        s.anchor = Some((0, 0));
        s.cursor = (1, 2);
        run(EditAct::LineComment, &mut d, &mut s, Lang::Java, 0.0);
        assert_eq!(text(&d), "  // a();\n  //   b();\n");
        run(EditAct::LineComment, &mut d, &mut s, Lang::Java, 0.0);
        assert_eq!(text(&d), "  a();\n    b();\n", "back");
        let mut d = doc("echo hi\n");
        let mut s = st((0, 0));
        run(EditAct::LineComment, &mut d, &mut s, Lang::Shell, 0.0);
        assert_eq!(text(&d), "# echo hi\n");
        let mut d = doc("SELECT 1\n");
        let mut s = st((0, 0));
        run(EditAct::LineComment, &mut d, &mut s, Lang::Sql, 0.0);
        assert_eq!(text(&d), "-- SELECT 1\n");
        let mut d = doc("f(\n    a,\n    b\n)\n");
        let mut s = st((0, 0));
        s.anchor = Some((0, 0));
        s.cursor = (3, 1);
        run(EditAct::JoinLines, &mut d, &mut s, Lang::Java, 0.0);
        assert_eq!(text(&d), "f(a, b)\n");
        let mut d = doc("max_size\n");
        let mut s = st((0, 2));
        run(EditAct::ToggleCase, &mut d, &mut s, Lang::Java, 0.0);
        assert_eq!(text(&d), "MAX_size\n", "the word at the caret (letters)");
        let mut d = doc("<a/>\n");
        let mut s = st((0, 0));
        run(EditAct::LineComment, &mut d, &mut s, Lang::Xml, 0.0);
        assert_eq!(text(&d), "<!-- <a/> -->\n", "XML: a block comment");
    }

    #[test]
    fn keys_are_distinct() {
        for (i, a) in EditAct::ALL.iter().enumerate() {
            for b in &EditAct::ALL[i + 1..] {
                assert_ne!(a.key(), b.key(), "{a:?} {b:?}");
            }
        }
        assert_eq!(EditAct::for_key(Modifiers::COMMAND, Key::D), Some(EditAct::Duplicate));
    }
}
