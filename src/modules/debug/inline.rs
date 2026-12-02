//! Inline values while debugging, as in IntelliJ: paused, each line of the
//! current function up to the execution line shows, after its code and
//! greyed, the values of the variables it mentions (`total = 45, line =
//! Line{…}`). Any language: the values are the debugger's variables of the
//! selected frame; the function's start comes from the file's structure
//! (`crate::outline`), else the 40 lines above.

use super::Debug;
use crate::module::Host;
use crate::editor::Hint;
use crate::theme::palette;
use std::collections::HashMap;

/// Scopes whose variables are shown (a language's locals, arguments…), not globals / registers.
fn shown_scope(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    !(n.contains("global") || n.contains("register") || n.contains("static") || n.contains("module") || n.contains("environment") || n.contains("shell"))
}

/// A value short enough for the end of a line.
fn short(v: &str) -> String {
    let v = v.trim().replace('\n', " ");
    if v.chars().count() > 40 { format!("{}…", v.chars().take(39).collect::<String>()) } else { v }
}

/// The identifiers of a line of code (outside strings and `//` / `#` comments).
pub fn identifiers(line: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut prev = ' ';
    let chars: Vec<char> = line.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if let Some(q) = quote {
            if c == q && prev != '\\' {
                quote = None;
            }
        } else if c == '"' || c == '\'' || c == '`' {
            quote = Some(c);
        } else if (c == '/' && chars.get(i + 1) == Some(&'/')) || (c == '#' && i == chars.iter().position(|x| !x.is_whitespace()).unwrap_or(0)) {
            // A `//` comment, or a line that is a `#` comment.
            break;
        } else if c.is_alphanumeric() || c == '_' {
            cur.push(c);
        } else {
            if !cur.is_empty() && !cur.starts_with(|x: char| x.is_ascii_digit()) && !out.contains(&cur) {
                out.push(cur.clone());
            }
            cur.clear();
        }
        prev = c;
        i += 1;
    }
    if !cur.is_empty() && !cur.starts_with(|x: char| x.is_ascii_digit()) && !out.contains(&cur) {
        out.push(cur);
    }
    out
}

fn egui_id() -> eframe::egui::Id {
    eframe::egui::Id::unique("inline-values-drawn")
}

impl Debug {
    /// The inline values for tab `i` (empty unless paused in its file).
    pub(super) fn inline_value_hints(&mut self, host: &mut dyn Host, tab: crate::module::TabId) -> Vec<Hint> {
        if self.dbg.state != super::controller::State::Paused {
            return vec![];
        }
        let Some(path) = host.tab_path(tab) else { return vec![] };
        let Some(f) = self.dbg.frames.get(self.dbg.frame) else { return vec![] };
        if f.path.as_deref().and_then(|p| p.canonicalize().ok()) != path.canonicalize().ok() {
            return vec![];
        }
        let exec = (f.line.max(1) - 1) as usize;
        // The variables: the frame's, a scope's children when the roots are scopes.
        let mut vals: HashMap<String, String> = HashMap::new();
        for (id, n) in &self.dbg.vars.roots {
            let scope = n.var_ref > 0 && n.value.is_empty() || matches!(n.name.as_str(), "Locals" | "Local" | "Arguments" | "Variables");
            if scope {
                if shown_scope(&n.name)
                    && let Some(Some(kids)) = self.dbg.vars.children.get(id)
                {
                    for (_, k) in kids {
                        vals.entry(k.name.trim_start_matches('$').to_string()).or_insert_with(|| short(&k.value));
                    }
                }
            } else {
                vals.entry(n.name.trim_start_matches('$').to_string()).or_insert_with(|| short(&n.value));
            }
        }
        if vals.is_empty() {
            return vec![];
        }
        // From the function's first line (its structure) to the execution line.
        let start = host.enclosing_function(tab, exec).unwrap_or(exec.saturating_sub(40));
        let Some(text) = host.tab_text(tab) else { return vec![] };
        let lines: Vec<&str> = text.split('\n').collect();
        let col = palette().muted;
        let mut out = vec![];
        for l in start..=exec.min(lines.len().saturating_sub(1)) {
            let line = lines[l];
            let shown: Vec<String> = identifiers(&line).into_iter().filter_map(|w| vals.get(&w).map(|v| format!("{w} = {v}"))).take(4).collect();
            if !shown.is_empty() {
                out.push(Hint { line: l, text: shown.join(", "), color: col, icon: None });
            }
        }
        let snap: Vec<(usize, String)> = out.iter().map(|h| (h.line, h.text.clone())).collect();
        host.ctx().data_mut(|d| d.insert_temp(egui_id(), snap));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    pub(super) fn identifiers_of_a_line() {
        assert_eq!(identifiers("    total += price(line) * 2; // total so far"), ["total", "price", "line"]);
        assert_eq!(identifiers(r#"log("total is " + total)"#), ["log", "total"]);
        assert_eq!(identifiers("x1 = 10 + y_2"), ["x1", "y_2"]);
        assert_eq!(identifiers("# a comment"), Vec::<String>::new());
    }
}
