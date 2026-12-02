//! A small regular-expression engine for `-match`, `-replace`, `-split`,
//! `switch -Regex` and `[regex]::…`, close to .NET's syntax.
//!
//! Supported: literals and escapes (`\.`, `\t`, `\n`, `\xHH`, `\uHHHH`),
//! `.`, classes (`[a-z]`, `[^…]`, `\d \w \s \D \W \S`), anchors (`^ $ \A \z
//! \Z \b \B`), groups (capturing, `(?:…)`, named `(?<n>…)` / `(?'n'…)`),
//! look-ahead (`(?=…)`, `(?!…)`), alternation, greedy and lazy quantifiers
//! (`* + ? {n} {n,} {n,m}` and `…?`), back-references (`\1`, `\k<n>`) and
//! the inline `(?i)` / `(?-i)` flags at the start of the pattern.
//!
//! It is a backtracking machine with a visited-state memo, so it runs in
//! time linear in the input for patterns without back-references (no
//! catastrophic backtracking).

/// A compiled pattern.
#[derive(Clone, Debug)]
pub struct Regex {
    prog: Vec<Inst>,
    /// Capture slots: 2 per group, group 0 is the whole match.
    groups: usize,
    names: Vec<(String, usize)>,
    icase: bool,
    backrefs: bool,
}

#[derive(Clone, Debug)]
enum Inst {
    Char(char),
    /// `.`: anything but `\n`.
    Any,
    Class(Class),
    /// `^` (start of input; also after `\n` with multiline, not supported).
    Bol,
    /// `$`: end, or before a final `\n`.
    Eol,
    /// `\z`
    End,
    WordB(bool),
    Split(usize, usize),
    Jmp(usize),
    Save(usize),
    Look(Box<Regex>, bool),
    Backref(usize),
    Match,
}

#[derive(Clone, Debug)]
struct Class {
    neg: bool,
    items: Vec<Item>,
}

#[derive(Clone, Debug)]
enum Item {
    Range(char, char),
    Digit(bool),
    Word(bool),
    Space(bool),
}

#[derive(Clone, Debug)]
enum Node {
    Empty,
    Char(char),
    Any,
    Class(Class),
    Bol,
    Eol,
    End,
    WordB(bool),
    Group(Box<Node>, Option<usize>),
    Concat(Vec<Node>),
    Alt(Vec<Node>),
    Repeat(Box<Node>, u32, Option<u32>, bool),
    Look(Box<Node>, bool),
    Backref(usize),
}

struct P<'a> {
    s: &'a [char],
    i: usize,
    groups: usize,
    names: Vec<(String, usize)>,
    backrefs: bool,
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

impl Class {
    fn hit(&self, c: char, icase: bool) -> bool {
        let test = |c: char| {
            self.items.iter().any(|it| match it {
                Item::Range(a, b) => *a <= c && c <= *b,
                Item::Digit(n) => c.is_ascii_digit() != *n,
                Item::Word(n) => is_word(c) != *n,
                Item::Space(n) => c.is_whitespace() != *n,
            })
        };
        let mut hit = test(c);
        if !hit && icase {
            let lo = c.to_lowercase().next().unwrap_or(c);
            let up = c.to_uppercase().next().unwrap_or(c);
            hit = test(lo) || test(up);
        }
        hit != self.neg
    }
}

impl<'a> P<'a> {
    fn c(&self) -> Option<char> {
        self.s.get(self.i).copied()
    }

    fn alt(&mut self) -> Result<Node, String> {
        let mut alts = vec![self.concat()?];
        while self.c() == Some('|') {
            self.i += 1;
            alts.push(self.concat()?);
        }
        Ok(if alts.len() == 1 { alts.pop().unwrap() } else { Node::Alt(alts) })
    }

    fn concat(&mut self) -> Result<Node, String> {
        let mut v = vec![];
        while let Some(c) = self.c() {
            if c == '|' || c == ')' {
                break;
            }
            let atom = self.atom()?;
            let atom = self.quant(atom)?;
            v.push(atom);
        }
        Ok(match v.len() {
            0 => Node::Empty,
            1 => v.pop().unwrap(),
            _ => Node::Concat(v),
        })
    }

    fn number(&mut self) -> Option<u32> {
        let start = self.i;
        while self.c().is_some_and(|c| c.is_ascii_digit()) {
            self.i += 1;
        }
        if start == self.i { None } else { self.s[start..self.i].iter().collect::<String>().parse().ok() }
    }

    fn quant(&mut self, atom: Node) -> Result<Node, String> {
        let (min, max) = match self.c() {
            Some('*') => {
                self.i += 1;
                (0, None)
            }
            Some('+') => {
                self.i += 1;
                (1, None)
            }
            Some('?') => {
                self.i += 1;
                (0, Some(1))
            }
            Some('{') => {
                // `{n}`, `{n,}`, `{n,m}`; anything else is a literal `{`.
                let save = self.i;
                self.i += 1;
                match self.number() {
                    Some(n) => {
                        let r = if self.c() == Some('}') {
                            Some((n, Some(n)))
                        } else if self.c() == Some(',') {
                            self.i += 1;
                            let m = self.number();
                            if self.c() == Some('}') { Some((n, m)) } else { None }
                        } else {
                            None
                        };
                        match r {
                            Some(r) => {
                                self.i += 1;
                                r
                            }
                            None => {
                                self.i = save;
                                return Ok(atom);
                            }
                        }
                    }
                    None => {
                        self.i = save;
                        return Ok(atom);
                    }
                }
            }
            _ => return Ok(atom),
        };
        let greedy = if self.c() == Some('?') {
            self.i += 1;
            false
        } else {
            true
        };
        if max.is_some_and(|m| m < min) {
            return Err("quantifier {n,m} with m < n".into());
        }
        if min > 1000 || max.is_some_and(|m| m > 1000) {
            return Err("quantifier too large".into());
        }
        Ok(Node::Repeat(Box::new(atom), min, max, greedy))
    }

    fn atom(&mut self) -> Result<Node, String> {
        let c = self.c().ok_or("unexpected end of pattern")?;
        self.i += 1;
        Ok(match c {
            '.' => Node::Any,
            '^' => Node::Bol,
            '$' => Node::Eol,
            '[' => Node::Class(self.class()?),
            '(' => self.group()?,
            '\\' => self.escape(false)?,
            '*' | '+' | '?' => return Err(format!("quantifier '{c}' following nothing")),
            c => Node::Char(c),
        })
    }

    fn group(&mut self) -> Result<Node, String> {
        let mut cap: Option<usize> = None;
        let mut look: Option<bool> = None;
        if self.c() == Some('?') {
            self.i += 1;
            match self.c() {
                Some(':') => self.i += 1,
                Some('=') => {
                    self.i += 1;
                    look = Some(false);
                }
                Some('!') => {
                    self.i += 1;
                    look = Some(true);
                }
                Some('<') | Some('\'') if !matches!(self.s.get(self.i + 1), Some('=') | Some('!')) => {
                    let close = if self.c() == Some('<') { '>' } else { '\'' };
                    self.i += 1;
                    let start = self.i;
                    while self.c().is_some_and(|c| c != close) {
                        self.i += 1;
                    }
                    let name: String = self.s[start..self.i].iter().collect();
                    self.i += 1;
                    self.groups += 1;
                    self.names.push((name, self.groups));
                    cap = Some(self.groups);
                }
                _ => return Err("unsupported group construct (?…)".into()),
            }
        } else {
            self.groups += 1;
            cap = Some(self.groups);
        }
        let inner = self.alt()?;
        if self.c() != Some(')') {
            return Err("missing )".into());
        }
        self.i += 1;
        Ok(match look {
            Some(neg) => Node::Look(Box::new(inner), neg),
            None => Node::Group(Box::new(inner), cap),
        })
    }

    fn hex(&mut self, n: usize) -> Result<char, String> {
        let t: String = self.s.get(self.i..self.i + n).ok_or("bad escape")?.iter().collect();
        self.i += n;
        u32::from_str_radix(&t, 16).ok().and_then(char::from_u32).ok_or_else(|| "bad hex escape".to_string())
    }

    /// After `\`. `in_class`: inside `[…]` (`\b` is a backspace there).
    fn escape(&mut self, in_class: bool) -> Result<Node, String> {
        let c = self.c().ok_or("pattern ends with \\")?;
        self.i += 1;
        let cls = |it: Item| Node::Class(Class { neg: false, items: vec![it] });
        Ok(match c {
            'd' => cls(Item::Digit(false)),
            'D' => cls(Item::Digit(true)),
            'w' => cls(Item::Word(false)),
            'W' => cls(Item::Word(true)),
            's' => cls(Item::Space(false)),
            'S' => cls(Item::Space(true)),
            'b' if in_class => Node::Char('\u{8}'),
            'b' => Node::WordB(true),
            'B' => Node::WordB(false),
            'A' => Node::Bol,
            'z' => Node::End,
            'Z' => Node::Eol,
            'n' => Node::Char('\n'),
            't' => Node::Char('\t'),
            'r' => Node::Char('\r'),
            'f' => Node::Char('\u{c}'),
            'v' => Node::Char('\u{b}'),
            'e' => Node::Char('\u{1b}'),
            'a' => Node::Char('\u{7}'),
            '0' => Node::Char('\0'),
            'x' => Node::Char(self.hex(2)?),
            'u' => Node::Char(self.hex(4)?),
            'k' if self.c() == Some('<') => {
                self.i += 1;
                let start = self.i;
                while self.c().is_some_and(|c| c != '>') {
                    self.i += 1;
                }
                let name: String = self.s[start..self.i].iter().collect();
                self.i += 1;
                let g = self.names.iter().find(|(n, _)| *n == name).map(|(_, g)| *g).ok_or_else(|| format!("unknown group <{name}>"))?;
                self.backrefs = true;
                Node::Backref(g)
            }
            '1'..='9' if !in_class => {
                self.backrefs = true;
                Node::Backref(c as usize - '0' as usize)
            }
            'p' | 'P' => return Err("Unicode categories (\\p{…}) are not supported by the simulator".into()),
            c => Node::Char(c),
        })
    }

    fn class(&mut self) -> Result<Class, String> {
        let mut cls = Class { neg: false, items: vec![] };
        if self.c() == Some('^') {
            self.i += 1;
            cls.neg = true;
        }
        let mut first = true;
        loop {
            let c = self.c().ok_or("missing ]")?;
            if c == ']' && !first {
                self.i += 1;
                break;
            }
            first = false;
            self.i += 1;
            let lo = if c == '\\' {
                match self.escape(true)? {
                    Node::Char(ch) => ch,
                    Node::Class(inner) => {
                        cls.items.extend(inner.items);
                        continue;
                    }
                    _ => return Err("bad escape in a character class".into()),
                }
            } else {
                c
            };
            // A range `a-z` (a `-` before `]` is literal).
            if self.c() == Some('-') && self.s.get(self.i + 1).is_some_and(|n| *n != ']') {
                self.i += 1;
                let h = self.c().ok_or("missing ]")?;
                self.i += 1;
                let hi = if h == '\\' {
                    match self.escape(true)? {
                        Node::Char(ch) => ch,
                        _ => return Err("bad range in a character class".into()),
                    }
                } else {
                    h
                };
                cls.items.push(Item::Range(lo, hi));
            } else {
                cls.items.push(Item::Range(lo, lo));
            }
        }
        Ok(cls)
    }
}

struct Compiler {
    prog: Vec<Inst>,
    icase: bool,
    /// Groups of the whole pattern (a look-ahead's captures use the same slots).
    groups: usize,
}

impl Compiler {
    fn emit(&mut self, i: Inst) -> usize {
        self.prog.push(i);
        self.prog.len() - 1
    }

    fn node(&mut self, n: &Node) -> Result<(), String> {
        match n {
            Node::Empty => {}
            Node::Char(c) => {
                self.emit(Inst::Char(*c));
            }
            Node::Any => {
                self.emit(Inst::Any);
            }
            Node::Class(c) => {
                self.emit(Inst::Class(c.clone()));
            }
            Node::Bol => {
                self.emit(Inst::Bol);
            }
            Node::Eol => {
                self.emit(Inst::Eol);
            }
            Node::End => {
                self.emit(Inst::End);
            }
            Node::WordB(b) => {
                self.emit(Inst::WordB(*b));
            }
            Node::Backref(g) => {
                self.emit(Inst::Backref(*g));
            }
            Node::Group(inner, cap) => {
                if let Some(g) = cap {
                    self.emit(Inst::Save(g * 2));
                }
                self.node(inner)?;
                if let Some(g) = cap {
                    self.emit(Inst::Save(g * 2 + 1));
                }
            }
            Node::Concat(v) => {
                for x in v {
                    self.node(x)?;
                }
            }
            Node::Alt(v) => {
                let mut ends = vec![];
                for (k, x) in v.iter().enumerate() {
                    if k + 1 < v.len() {
                        let split = self.emit(Inst::Split(0, 0));
                        self.node(x)?;
                        ends.push(self.emit(Inst::Jmp(0)));
                        let next = self.prog.len();
                        self.prog[split] = Inst::Split(split + 1, next);
                    } else {
                        self.node(x)?;
                    }
                }
                let end = self.prog.len();
                for e in ends {
                    self.prog[e] = Inst::Jmp(end);
                }
            }
            Node::Repeat(inner, min, max, greedy) => {
                for _ in 0..*min {
                    self.node(inner)?;
                }
                match max {
                    None => {
                        let split = self.emit(Inst::Split(0, 0));
                        self.node(inner)?;
                        self.emit(Inst::Jmp(split));
                        let end = self.prog.len();
                        self.prog[split] = if *greedy { Inst::Split(split + 1, end) } else { Inst::Split(end, split + 1) };
                    }
                    Some(max) => {
                        let mut splits = vec![];
                        for _ in *min..*max {
                            splits.push(self.emit(Inst::Split(0, 0)));
                            self.node(inner)?;
                        }
                        let end = self.prog.len();
                        for s in splits {
                            self.prog[s] = if *greedy { Inst::Split(s + 1, end) } else { Inst::Split(end, s + 1) };
                        }
                    }
                }
                if self.prog.len() > 200_000 {
                    return Err("pattern too large".into());
                }
            }
            Node::Look(inner, neg) => {
                let mut sub = Compiler { prog: vec![], icase: self.icase, groups: self.groups };
                sub.node(inner)?;
                sub.emit(Inst::Match);
                let r = Regex { prog: sub.prog, groups: self.groups, names: vec![], icase: self.icase, backrefs: true };
                self.emit(Inst::Look(Box::new(r), *neg));
            }
        }
        Ok(())
    }
}

/// A match: the text of each group (`None`: did not take part), char positions of group 0.
#[derive(Clone, Debug)]
pub struct Found {
    pub groups: Vec<Option<String>>,
    pub start: usize,
    pub end: usize,
}

impl Regex {
    pub fn new(pattern: &str, icase: bool) -> Result<Regex, String> {
        let mut icase = icase;
        let mut pat = pattern;
        // Leading inline options.
        loop {
            if let Some(r) = pat.strip_prefix("(?i)") {
                icase = true;
                pat = r;
            } else if let Some(r) = pat.strip_prefix("(?-i)") {
                icase = false;
                pat = r;
            } else if let Some(r) = pat.strip_prefix("(?m)").or_else(|| pat.strip_prefix("(?s)")).or_else(|| pat.strip_prefix("(?x)")) {
                pat = r;
            } else {
                break;
            }
        }
        let chars: Vec<char> = pat.chars().collect();
        let mut p = P { s: &chars, i: 0, groups: 0, names: vec![], backrefs: false };
        let node = p.alt()?;
        if p.i < chars.len() {
            return Err(format!("unexpected '{}' in the pattern", chars[p.i]));
        }
        let mut c = Compiler { prog: vec![], icase, groups: p.groups + 1 };
        c.emit(Inst::Save(0));
        c.node(&node)?;
        c.emit(Inst::Save(1));
        c.emit(Inst::Match);
        Ok(Regex { prog: c.prog, groups: p.groups + 1, names: p.names, icase, backrefs: p.backrefs })
    }

    /// Named groups: (name, group number).
    pub fn names(&self) -> &[(String, usize)] {
        &self.names
    }

    pub fn group_count(&self) -> usize {
        self.groups
    }

    fn eq(&self, a: char, b: char) -> bool {
        a == b || (self.icase && a.to_lowercase().eq(b.to_lowercase()))
    }

    /// Try a match starting exactly at `start`, then later positions (unless `anchored`).
    fn search(&self, s: &[char], from: usize, anchored: bool) -> Option<Vec<Option<usize>>> {
        let n = s.len();
        let width = n + 1;
        let use_memo = !self.backrefs && self.prog.len().saturating_mul(width) <= 64_000_000;
        let mut visited = if use_memo { vec![0u64; (self.prog.len() * width).div_ceil(64)] } else { vec![] };
        let mut budget: u64 = 50_000_000;
        let last = if anchored { from } else { n };
        for start in from..=last.min(n) {
            if let Some(c) = self.run(s, start, &mut visited, use_memo, &mut budget) {
                return Some(c);
            }
            if budget == 0 {
                return None;
            }
        }
        None
    }

    fn run(&self, s: &[char], start: usize, visited: &mut [u64], memo: bool, budget: &mut u64) -> Option<Vec<Option<usize>>> {
        enum Job {
            Try(usize, usize),
            Restore(usize, Option<usize>),
        }
        let n = s.len();
        let mut caps: Vec<Option<usize>> = vec![None; self.groups * 2];
        let mut stack = vec![Job::Try(0, start)];
        while let Some(job) = stack.pop() {
            let (mut pc, mut pos) = match job {
                Job::Restore(slot, old) => {
                    caps[slot] = old;
                    continue;
                }
                Job::Try(pc, pos) => (pc, pos),
            };
            loop {
                if *budget == 0 {
                    return None;
                }
                *budget -= 1;
                if memo {
                    let k = pc * (n + 1) + pos;
                    if visited[k / 64] & (1 << (k % 64)) != 0 {
                        break;
                    }
                    visited[k / 64] |= 1 << (k % 64);
                }
                match &self.prog[pc] {
                    Inst::Char(c) => {
                        if pos < n && self.eq(s[pos], *c) {
                            pc += 1;
                            pos += 1;
                        } else {
                            break;
                        }
                    }
                    Inst::Any => {
                        if pos < n && s[pos] != '\n' {
                            pc += 1;
                            pos += 1;
                        } else {
                            break;
                        }
                    }
                    Inst::Class(cls) => {
                        if pos < n && cls.hit(s[pos], self.icase) {
                            pc += 1;
                            pos += 1;
                        } else {
                            break;
                        }
                    }
                    Inst::Bol => {
                        if pos == 0 {
                            pc += 1;
                        } else {
                            break;
                        }
                    }
                    Inst::Eol => {
                        if pos == n || (pos + 1 == n && s[pos] == '\n') {
                            pc += 1;
                        } else {
                            break;
                        }
                    }
                    Inst::End => {
                        if pos == n {
                            pc += 1;
                        } else {
                            break;
                        }
                    }
                    Inst::WordB(want) => {
                        let a = pos > 0 && is_word(s[pos - 1]);
                        let b = pos < n && is_word(s[pos]);
                        if (a != b) == *want {
                            pc += 1;
                        } else {
                            break;
                        }
                    }
                    Inst::Split(a, b) => {
                        stack.push(Job::Try(*b, pos));
                        pc = *a;
                    }
                    Inst::Jmp(a) => pc = *a,
                    Inst::Save(slot) => {
                        stack.push(Job::Restore(*slot, caps[*slot]));
                        caps[*slot] = Some(pos);
                        pc += 1;
                    }
                    Inst::Look(sub, neg) => {
                        let hit = sub.search(s, pos, true).is_some();
                        if hit != *neg {
                            pc += 1;
                        } else {
                            break;
                        }
                    }
                    Inst::Backref(g) => {
                        let (Some(a), Some(b)) = (caps.get(g * 2).copied().flatten(), caps.get(g * 2 + 1).copied().flatten()) else { break };
                        let len = b - a;
                        if pos + len <= n && (0..len).all(|k| self.eq(s[pos + k], s[a + k])) {
                            pos += len;
                            pc += 1;
                        } else {
                            break;
                        }
                    }
                    Inst::Match => return Some(caps),
                }
            }
        }
        None
    }

    fn found(s: &[char], caps: Vec<Option<usize>>) -> Found {
        let groups = caps.chunks(2).map(|c| match (c[0], c[1]) {
            (Some(a), Some(b)) if a <= b => Some(s[a..b].iter().collect()),
            _ => None,
        });
        Found { groups: groups.collect(), start: caps[0].unwrap_or(0), end: caps[1].unwrap_or(0) }
    }

    /// The first match in `text`.
    pub fn find(&self, text: &str) -> Option<Found> {
        let s: Vec<char> = text.chars().collect();
        self.search(&s, 0, false).map(|c| Self::found(&s, c))
    }

    pub fn is_match(&self, text: &str) -> bool {
        self.find(text).is_some()
    }

    /// Every non-overlapping match.
    pub fn find_all(&self, text: &str) -> Vec<Found> {
        let s: Vec<char> = text.chars().collect();
        let mut out = vec![];
        let mut at = 0;
        while at <= s.len() {
            let Some(c) = self.search(&s, at, false) else { break };
            let f = Self::found(&s, c);
            at = if f.end == f.start { f.end + 1 } else { f.end };
            out.push(f);
        }
        out
    }

    /// `-replace`: `$1`, `${name}`, `$0` / `$&`, `$$` in `rep`.
    pub fn replace(&self, text: &str, rep: &str) -> String {
        let s: Vec<char> = text.chars().collect();
        let mut out = String::new();
        let mut last = 0;
        for f in self.find_all(text) {
            out.extend(&s[last..f.start]);
            out.push_str(&self.expand(rep, &f));
            last = f.end;
        }
        out.extend(&s[last.min(s.len())..]);
        out
    }

    fn expand(&self, rep: &str, f: &Found) -> String {
        let r: Vec<char> = rep.chars().collect();
        let mut out = String::new();
        let mut i = 0;
        let group = |g: usize| f.groups.get(g).cloned().flatten().unwrap_or_default();
        while i < r.len() {
            if r[i] == '$' && i + 1 < r.len() {
                let c = r[i + 1];
                if c == '$' {
                    out.push('$');
                    i += 2;
                    continue;
                }
                if c == '&' {
                    out.push_str(&group(0));
                    i += 2;
                    continue;
                }
                if c.is_ascii_digit() {
                    let mut j = i + 1;
                    while j < r.len() && r[j].is_ascii_digit() {
                        j += 1;
                    }
                    let g: usize = r[i + 1..j].iter().collect::<String>().parse().unwrap_or(0);
                    if g < f.groups.len() {
                        out.push_str(&group(g));
                        i = j;
                        continue;
                    }
                }
                if c == '{'
                    && let Some(close) = r[i + 2..].iter().position(|x| *x == '}')
                {
                    let name: String = r[i + 2..i + 2 + close].iter().collect();
                    let g = name.parse::<usize>().ok().or_else(|| self.names.iter().find(|(n, _)| *n == name).map(|(_, g)| *g));
                    if let Some(g) = g {
                        out.push_str(&group(g));
                        i += 3 + close;
                        continue;
                    }
                }
            }
            out.push(r[i]);
            i += 1;
        }
        out
    }

    /// `-split`: the parts between matches (empty matches split nothing).
    pub fn split(&self, text: &str, max: usize) -> Vec<String> {
        let s: Vec<char> = text.chars().collect();
        let mut out = vec![];
        let mut last = 0;
        for f in self.find_all(text) {
            if max > 0 && out.len() + 1 >= max {
                break;
            }
            if f.end == f.start {
                continue;
            }
            out.push(s[last..f.start].iter().collect());
            last = f.end;
        }
        out.push(s[last.min(s.len())..].iter().collect());
        out
    }
}

/// `[regex]::Escape`.
pub fn escape(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        match c {
            '\\' | '*' | '+' | '?' | '|' | '{' | '[' | '(' | ')' | '^' | '$' | '.' | '#' | ' ' => {
                out.push('\\');
                out.push(c);
            }
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(p: &str, t: &str) -> Option<Vec<Option<String>>> {
        Regex::new(p, true).unwrap().find(t).map(|f| f.groups)
    }

    #[test]
    fn basics() {
        assert!(m("^ab+c$", "ABBC").is_some());
        assert!(m("^ab+c$", "ac").is_none());
        assert_eq!(m(r"(\d+)-(\d+)", "x 12-345 y").unwrap()[2].as_deref(), Some("345"));
        assert_eq!(m(r"(?<year>\d{4})", "in 2024!").unwrap()[1].as_deref(), Some("2024"));
        assert!(m(r"\bcat\b", "a cat sat").is_some());
        assert!(m(r"\bcat\b", "concat").is_none());
        assert!(m("a.c", "a\nc").is_none());
        assert!(m("[^0-9]+", "123").is_none());
        assert!(m("colou?r", "color").is_some());
        assert!(m("(a|b)*c", "ababc").is_some());
        assert!(m("^(a+)+$", &("a".repeat(40) + "b")).is_none(), "no catastrophic backtracking");
        assert!(m(r"foo(?=bar)", "foobar").is_some());
        assert!(m(r"foo(?!bar)", "foobar").is_none());
        assert!(m(r"(\w)\1", "hello").is_some());
        assert_eq!(m("a{2,3}", "aaaa").unwrap()[0].as_deref(), Some("aaa"));
        assert_eq!(m("a{2,3}?", "aaaa").unwrap()[0].as_deref(), Some("aa"));
        assert_eq!(m("<.+?>", "<a><b>").unwrap()[0].as_deref(), Some("<a>"));
        assert!(Regex::new("ABC", false).unwrap().find("abc").is_none());
    }

    #[test]
    fn replace_and_split() {
        let r = Regex::new(r"(\w+)@(\w+)", true).unwrap();
        assert_eq!(r.replace("me@host you@there", "$2:$1"), "host:me there:you");
        assert_eq!(Regex::new("o", true).unwrap().replace("foo", "0"), "f00");
        assert_eq!(Regex::new(",\\s*", true).unwrap().split("a, b,c", 0), vec!["a", "b", "c"]);
        assert_eq!(Regex::new(",", true).unwrap().split("a,b,c", 2), vec!["a", "b,c"]);
        assert_eq!(Regex::new(r"(?<n>\d)", true).unwrap().replace("a1", "${n}${n}"), "a11");
        assert_eq!(escape("a.b*c"), r"a\.b\*c");
    }
}
