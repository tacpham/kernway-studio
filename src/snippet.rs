//! Snippets with tab stops, in the syntax of LSP / VS Code (what language
//! servers send and what live templates are written in):
//!
//! * `$1`, `${1}`, `${1:default}`, `${1|one,two|}` — tab stops (Tab goes
//!   1, 2, … then `$0`, where the caret ends); the same number twice is
//!   mirrored (typing in one changes the other);
//! * placeholders can nest: `${1:name ${2:x}}`;
//! * `$NAME`, `${NAME}`, `${NAME:default}` — variables, resolved by the caller
//!   (unknown ones: their default, else nothing);
//! * `\$`, `\}`, `\\` — literal characters.
//!
//! [`expand`] gives the text and, for each stop in Tab order, its ranges in
//! characters from the start of the text.

#[derive(Clone, Debug, PartialEq)]
pub struct Stop {
    /// The number written in the snippet (0 = the end).
    pub n: u32,
    /// Character ranges in the text (start, end); several = mirrored.
    pub ranges: Vec<(usize, usize)>,
    /// `${1|a,b|}`: the choices (the first is inserted).
    pub choices: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Expanded {
    pub text: String,
    /// In Tab order: 1, 2, …, then 0 (always last; added at the end of the
    /// text when the snippet has none).
    pub stops: Vec<Stop>,
}

#[derive(Debug)]
enum Node {
    Text(String),
    Stop { n: u32, body: Vec<Node>, choices: Vec<String> },
    Var { name: String, body: Vec<Node> },
}

struct Parser {
    c: Vec<char>,
    i: usize,

}

impl Parser {
    /// Nodes until the end, or until an unescaped `}` when `inner`.
    fn nodes(&mut self, inner: bool) -> Vec<Node> {
        let mut out = vec![];
        let mut text = String::new();
        let flush = |text: &mut String, out: &mut Vec<Node>| {
            if !text.is_empty() {
                out.push(Node::Text(std::mem::take(text)));
            }
        };
        while self.i < self.c.len() {
            let ch = self.c[self.i];
            match ch {
                // Outside choices only `\$`, `\}` and `\\` are escapes; `\n` in a printf stays.
                '\\' if self.i + 1 < self.c.len() && matches!(self.c[self.i + 1], '$' | '}' | '\\') => {
                    text.push(self.c[self.i + 1]);
                    self.i += 2;
                }
                '}' if inner => {
                    self.i += 1;
                    flush(&mut text, &mut out);
                    return out;
                }
                '$' => {
                    let save = self.i;
                    match self.dollar() {
                        Some(n) => {
                            flush(&mut text, &mut out);
                            out.push(n);
                        }
                        None => {
                            // Not a stop or a variable: a plain `$`.
                            self.i = save + 1;
                            text.push('$');
                        }
                    }
                }
                _ => {
                    text.push(ch);
                    self.i += 1;
                }
            }
        }
        flush(&mut text, &mut out);
        out
    }

    fn digits(&mut self) -> Option<u32> {
        let s = self.i;
        while self.i < self.c.len() && self.c[self.i].is_ascii_digit() {
            self.i += 1;
        }
        (self.i > s).then(|| self.c[s..self.i].iter().collect::<String>().parse().ok()).flatten()
    }

    fn name(&mut self) -> Option<String> {
        let s = self.i;
        if self.i < self.c.len() && (self.c[self.i].is_ascii_alphabetic() || self.c[self.i] == '_') {
            while self.i < self.c.len() && (self.c[self.i].is_ascii_alphanumeric() || self.c[self.i] == '_') {
                self.i += 1;
            }
        }
        (self.i > s).then(|| self.c[s..self.i].iter().collect())
    }

    /// After a `$`: a stop or a variable (None = not one).
    fn dollar(&mut self) -> Option<Node> {
        self.i += 1; // $
        if let Some(n) = self.digits() {
            return Some(Node::Stop { n, body: vec![], choices: vec![] });
        }
        if let Some(name) = self.name() {
            return Some(Node::Var { name, body: vec![] });
        }
        if self.c.get(self.i) != Some(&'{') {
            return None;
        }
        self.i += 1;
        if let Some(n) = self.digits() {
            return match self.c.get(self.i) {
                Some('}') => {
                    self.i += 1;
                    Some(Node::Stop { n, body: vec![], choices: vec![] })
                }
                Some(':') => {
                    self.i += 1;
                    let body = self.nodes(true);
                    Some(Node::Stop { n, body, choices: vec![] })
                }
                Some('|') => {
                    self.i += 1;
                    let mut choices = vec![];
                    let mut cur = String::new();
                    while self.i < self.c.len() {
                        let ch = self.c[self.i];
                        if ch == '\\' && self.i + 1 < self.c.len() {
                            cur.push(self.c[self.i + 1]);
                            self.i += 2;
                            continue;
                        }
                        self.i += 1;
                        match ch {
                            ',' => choices.push(std::mem::take(&mut cur)),
                            '|' if self.c.get(self.i) == Some(&'}') => {
                                self.i += 1;
                                choices.push(std::mem::take(&mut cur));
                                break;
                            }
                            _ => cur.push(ch),
                        }
                    }
                    let first = choices.first().cloned().unwrap_or_default();
                    Some(Node::Stop { n, body: vec![Node::Text(first)], choices })
                }
                _ => None,
            };
        }
        let name = self.name()?;
        match self.c.get(self.i) {
            Some('}') => {
                self.i += 1;
                Some(Node::Var { name, body: vec![] })
            }
            Some(':') => {
                self.i += 1;
                let body = self.nodes(true);
                Some(Node::Var { name, body })
            }
            _ => None,
        }
    }
}

/// The text a stop's first placeholder gives (its mirrors get the same).
fn collect_defaults(nodes: &[Node], out: &mut std::collections::HashMap<u32, Vec<Node>>) {
    for n in nodes {
        match n {
            Node::Stop { n, body, .. } => {
                if !body.is_empty() && !out.contains_key(n) {
                    out.insert(*n, clone_nodes(body));
                }
                collect_defaults(body, out);
            }
            Node::Var { body, .. } => collect_defaults(body, out),
            Node::Text(_) => {}
        }
    }
}

fn clone_nodes(v: &[Node]) -> Vec<Node> {
    v.iter()
        .map(|n| match n {
            Node::Text(t) => Node::Text(t.clone()),
            Node::Stop { n, body, choices } => Node::Stop { n: *n, body: clone_nodes(body), choices: choices.clone() },
            Node::Var { name, body } => Node::Var { name: name.clone(), body: clone_nodes(body) },
        })
        .collect()
}

struct Render<'a> {
    text: String,
    len: usize,
    stops: Vec<Stop>,
    defaults: std::collections::HashMap<u32, Vec<Node>>,
    var: &'a dyn Fn(&str) -> Option<String>,
    depth: usize,
}

impl Render<'_> {
    fn push(&mut self, s: &str) {
        self.text.push_str(s);
        self.len += s.chars().count();
    }

    fn nodes(&mut self, nodes: &[Node]) {
        for n in nodes {
            match n {
                Node::Text(t) => self.push(t),
                Node::Var { name, body } => match (self.var)(name) {
                    Some(v) => self.push(&v),
                    None => self.nodes(body),
                },
                Node::Stop { n, body, choices } => {
                    let start = self.len;
                    // A mirror without its own text: the first placeholder's.
                    if body.is_empty() && self.depth < 8 {
                        if let Some(d) = self.defaults.get(n).map(|d| clone_nodes(d)) {
                            self.depth += 1;
                            // Mirrors copy the text only, not the stops inside it.
                            let before = self.stops.len();
                            self.nodes(&d);
                            self.stops.truncate(before);
                            self.depth -= 1;
                        }
                    } else {
                        self.nodes(body);
                    }
                    let end = self.len;
                    match self.stops.iter_mut().find(|s| s.n == *n) {
                        Some(s) => {
                            s.ranges.push((start, end));
                            if s.choices.is_empty() {
                                s.choices = choices.clone();
                            }
                        }
                        None => self.stops.push(Stop { n: *n, ranges: vec![(start, end)], choices: choices.clone() }),
                    }
                }
            }
        }
    }
}

/// Expand `body`: its text and its stops in Tab order (`$0` last, always present).
pub fn expand(body: &str, var: &dyn Fn(&str) -> Option<String>) -> Expanded {
    let mut p = Parser { c: body.chars().collect(), i: 0 };
    let nodes = p.nodes(false);
    let mut defaults = std::collections::HashMap::new();
    collect_defaults(&nodes, &mut defaults);
    let mut r = Render { text: String::new(), len: 0, stops: vec![], defaults, var, depth: 0 };
    r.nodes(&nodes);
    let mut stops = r.stops;
    for s in &mut stops {
        s.ranges.sort();
    }
    stops.sort_by_key(|s| if s.n == 0 { u32::MAX } else { s.n });
    if stops.last().is_none_or(|s| s.n != 0) {
        stops.push(Stop { n: 0, ranges: vec![(r.len, r.len)], choices: vec![] });
    }
    Expanded { text: r.text, stops }
}

/// `text` with the characters a snippet treats specially escaped.
pub fn escape(text: &str) -> String {
    let mut s = String::with_capacity(text.len());
    for c in text.chars() {
        if matches!(c, '$' | '}' | '\\') {
            s.push('\\');
        }
        s.push(c);
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ex(s: &str) -> Expanded {
        expand(s, &|v| (v == "USER").then(|| "ann".to_string()))
    }

    #[test]
    fn stops_placeholders_mirrors_choices() {
        let e = ex("for (int ${1:i} = 0; $1 < ${2:n}; $1++) {\n\t$0\n}");
        assert_eq!(e.text, "for (int i = 0; i < n; i++) {\n\t\n}");
        assert_eq!(e.stops[0], Stop { n: 1, ranges: vec![(9, 10), (16, 17), (23, 24)], choices: vec![] });
        assert_eq!(e.stops[1].ranges, vec![(20, 21)]);
        assert_eq!((e.stops[2].n, e.stops[2].ranges.clone()), (0, vec![(31, 31)]));
        let e = ex("${1|public,private|} ${2:x}");
        assert_eq!(e.text, "public x");
        assert_eq!(e.stops[0].choices, ["public", "private"]);
        assert_eq!(e.stops.last().map(|s| s.ranges.clone()), Some(vec![(8, 8)]), "$0 added at the end");
    }

    #[test]
    fn nesting_variables_and_escapes() {
        let e = ex("${1:name ${2:x}} = $USER ${OTHER:dflt} \\$y \\} $ alone");
        assert_eq!(e.text, "name x = ann dflt $y } $ alone");
        assert_eq!(e.stops[0].ranges, vec![(0, 6)]);
        assert_eq!(e.stops[1].ranges, vec![(5, 6)]);
        assert_eq!(ex("println(${1:x})$0").text, "println(x)");
        assert_eq!(escape("a$b}c\\"), "a\\$b\\}c\\\\");
        assert_eq!(ex(&escape("$HOME ${x}")).text, "$HOME ${x}");
        // Characters, not bytes.
        let e = ex("é${1:ü}");
        assert_eq!(e.stops[0].ranges, vec![(1, 2)]);
    }
}
