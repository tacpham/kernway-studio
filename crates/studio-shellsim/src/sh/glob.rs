//! Shell patterns (`*`, `?`, `[a-z]`, `[!x]`, `[[:digit:]]`) for `case`,
//! `[[ x == p ]]`, `${x#p}` and file names, and brace expansion
//! (`{a,b}`, `{1..5}`, `{a..e..2}`).
//!
//! A pattern is a list of (char, active): only active characters are
//! special (a quoted `*` matches a `*`).

pub type Pat = [(char, bool)];

/// Does `text` match the whole pattern?
pub fn matches(p: &Pat, text: &str) -> bool {
    let t: Vec<char> = text.chars().collect();
    m(p, &t)
}

fn m(p: &Pat, t: &[char]) -> bool {
    // Iterative with backtracking on the last `*`.
    let (mut pi, mut ti) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while ti < t.len() {
        if pi < p.len() {
            match p[pi] {
                ('*', true) => {
                    star = Some((pi, ti));
                    pi += 1;
                    continue;
                }
                ('?', true) => {
                    pi += 1;
                    ti += 1;
                    continue;
                }
                ('[', true) => {
                    if let Some((ok, len)) = class(&p[pi..], t[ti]) {
                        if ok {
                            pi += len;
                            ti += 1;
                            continue;
                        }
                    } else if t[ti] == '[' {
                        pi += 1;
                        ti += 1;
                        continue;
                    }
                }
                (c, _) if c == t[ti] => {
                    pi += 1;
                    ti += 1;
                    continue;
                }
                _ => {}
            }
        }
        match star {
            Some((sp, st)) => {
                pi = sp + 1;
                ti = st + 1;
                star = Some((sp, st + 1));
            }
            None => return false,
        }
    }
    while pi < p.len() && p[pi] == ('*', true) {
        pi += 1;
    }
    pi == p.len()
}

/// `[…]` at the start of `p`: (matches `c`, its length), or None if not a class.
fn class(p: &Pat, c: char) -> Option<(bool, usize)> {
    let mut i = 1;
    let neg = matches!(p.get(1), Some(('!' | '^', true)));
    if neg {
        i += 1;
    }
    let mut ok = false;
    let mut first = true;
    while i < p.len() {
        let (ch, active) = p[i];
        if ch == ']' && active && !first {
            return Some((ok != neg, i + 1));
        }
        first = false;
        if ch == '[' && active && p.get(i + 1).map(|x| x.0) == Some(':') {
            let rest: String = p[i + 2..].iter().map(|x| x.0).collect();
            if let Some(end) = rest.find(":]") {
                let name = &rest[..end];
                ok |= match name {
                    "alpha" => c.is_alphabetic(),
                    "digit" => c.is_ascii_digit(),
                    "alnum" => c.is_alphanumeric(),
                    "upper" => c.is_uppercase(),
                    "lower" => c.is_lowercase(),
                    "space" => c.is_whitespace(),
                    "blank" => c == ' ' || c == '\t',
                    "punct" => c.is_ascii_punctuation(),
                    "xdigit" => c.is_ascii_hexdigit(),
                    "word" => c.is_alphanumeric() || c == '_',
                    _ => false,
                };
                i += 2 + end + 2;
                continue;
            }
        }
        if p.get(i + 1) == Some(&('-', true)) && p.get(i + 2).is_some_and(|x| x.0 != ']') {
            let hi = p[i + 2].0;
            ok |= ch <= c && c <= hi;
            i += 3;
            continue;
        }
        ok |= ch == c;
        i += 1;
    }
    None
}

pub fn has_glob(p: &Pat) -> bool {
    p.iter().any(|(c, a)| *a && matches!(c, '*' | '?' | '['))
}

/// The pattern with every char literal except active ones.
pub fn literal(s: &str) -> Vec<(char, bool)> {
    s.chars().map(|c| (c, false)).collect()
}

/// `${x#p}` (longest: `##`) — the text with the matched prefix removed.
pub fn strip_prefix(text: &str, p: &Pat, longest: bool) -> String {
    let idx: Vec<usize> = text.char_indices().map(|(i, _)| i).chain(std::iter::once(text.len())).collect();
    let order: Box<dyn Iterator<Item = &usize>> = if longest { Box::new(idx.iter().rev()) } else { Box::new(idx.iter()) };
    for &e in order {
        if matches(p, &text[..e]) {
            return text[e..].to_string();
        }
    }
    text.to_string()
}

/// `${x%p}` (longest: `%%`).
pub fn strip_suffix(text: &str, p: &Pat, longest: bool) -> String {
    let idx: Vec<usize> = text.char_indices().map(|(i, _)| i).chain(std::iter::once(text.len())).collect();
    let order: Box<dyn Iterator<Item = &usize>> = if longest { Box::new(idx.iter()) } else { Box::new(idx.iter().rev()) };
    for &s in order {
        if matches(p, &text[s..]) {
            return text[..s].to_string();
        }
    }
    text.to_string()
}

/// `${x/p/r}`: `all` replaces every match; `anchor`: `#` start / `%` end.
pub fn replace(text: &str, p: &Pat, with: &str, all: bool, anchor: Option<char>) -> String {
    let idx: Vec<usize> = text.char_indices().map(|(i, _)| i).chain(std::iter::once(text.len())).collect();
    if p.is_empty() {
        return text.to_string();
    }
    match anchor {
        Some('#') => {
            for &e in idx.iter().rev() {
                if matches(p, &text[..e]) {
                    return format!("{with}{}", &text[e..]);
                }
            }
            return text.to_string();
        }
        Some('%') => {
            for &s in &idx {
                if matches(p, &text[s..]) {
                    return format!("{}{with}", &text[..s]);
                }
            }
            return text.to_string();
        }
        _ => {}
    }
    let mut out = String::new();
    let mut k = 0;
    while k < idx.len() - 1 {
        let s = idx[k];
        // The longest match starting here.
        let hit = idx[k + 1..].iter().rev().find(|&&e| matches(p, &text[s..e]));
        match hit {
            Some(&e) => {
                out.push_str(with);
                if !all {
                    out.push_str(&text[e..]);
                    return out;
                }
                k = idx.iter().position(|&x| x == e).unwrap_or(idx.len() - 1);
            }
            None => {
                out.push_str(&text[s..idx[k + 1]]);
                k += 1;
            }
        }
    }
    out
}

/// Brace expansion of an unquoted text: `pre{a,b}post` → several texts.
pub fn braces(s: &str) -> Vec<String> {
    let c: Vec<char> = s.chars().collect();
    // The first `{` with a matching `}` holding a `,` or `..` at depth 1.
    let mut i = 0;
    while i < c.len() {
        if c[i] == '{' && (i == 0 || c[i - 1] != '$') {
            let mut depth = 0;
            let mut commas = vec![];
            let mut end = None;
            for (j, &ch) in c.iter().enumerate().skip(i) {
                match ch {
                    '{' => depth += 1,
                    '}' => {
                        depth -= 1;
                        if depth == 0 {
                            end = Some(j);
                            break;
                        }
                    }
                    ',' if depth == 1 => commas.push(j),
                    _ => {}
                }
            }
            if let Some(e) = end {
                let pre: String = c[..i].iter().collect();
                let post: String = c[e + 1..].iter().collect();
                let inner: String = c[i + 1..e].iter().collect();
                let items: Vec<String> = if !commas.is_empty() {
                    let mut v = vec![];
                    let mut st = i + 1;
                    for &k in &commas {
                        v.push(c[st..k].iter().collect());
                        st = k + 1;
                    }
                    v.push(c[st..e].iter().collect());
                    v
                } else if let Some(r) = range(&inner) {
                    r
                } else {
                    i += 1;
                    continue;
                };
                return items.into_iter().flat_map(|it| braces(&format!("{pre}{it}{post}"))).collect();
            }
        }
        i += 1;
    }
    vec![s.to_string()]
}

/// `1..5`, `a..e`, `10..1..3`.
fn range(s: &str) -> Option<Vec<String>> {
    let parts: Vec<&str> = s.split("..").collect();
    if parts.len() < 2 || parts.len() > 3 {
        return None;
    }
    let step: i64 = parts.get(2).map(|x| x.parse().ok()).unwrap_or(Some(1))?.max(1);
    if let (Ok(a), Ok(b)) = (parts[0].parse::<i64>(), parts[1].parse::<i64>()) {
        let width = if (parts[0].starts_with('0') && parts[0].len() > 1) || (parts[1].starts_with('0') && parts[1].len() > 1) { parts[0].len().max(parts[1].len()) } else { 0 };
        let mut v = vec![];
        let mut x = a;
        while (a <= b && x <= b) || (a > b && x >= b) {
            v.push(format!("{x:0width$}"));
            x = if a <= b { x + step } else { x - step };
            if v.len() > 100_000 {
                break;
            }
        }
        return Some(v);
    }
    let (a, b) = (parts[0].chars().next()?, parts[1].chars().next()?);
    if parts[0].chars().count() != 1 || parts[1].chars().count() != 1 {
        return None;
    }
    let (a, b) = (a as u32, b as u32);
    let mut v = vec![];
    let mut x = a;
    while (a <= b && x <= b) || (a > b && x >= b) {
        v.push(char::from_u32(x)?.to_string());
        x = if a <= b { x + step as u32 } else { x.saturating_sub(step as u32) };
        if a > b && x == 0 {
            break;
        }
    }
    Some(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> Vec<(char, bool)> {
        s.chars().map(|c| (c, true)).collect()
    }

    #[test]
    fn patterns() {
        assert!(matches(&p("*.log"), "app.log"));
        assert!(!matches(&p("*.log"), "app.txt"));
        assert!(matches(&p("a?c"), "abc"));
        assert!(matches(&p("[a-c]x"), "bx"));
        assert!(!matches(&p("[!a-c]x"), "bx"));
        assert!(matches(&p("[[:digit:]]*"), "7up"));
        assert!(matches(&p("st*|x"), "start|x"));
        assert!(!matches(&literal("*"), "x"), "a quoted star is a star");
        assert!(matches(&literal("*"), "*"));
        assert!(matches(&p("*"), ""));
    }

    #[test]
    fn trimming_and_replacing() {
        assert_eq!(strip_prefix("/a/b/c.tar.gz", &p("*/"), false), "a/b/c.tar.gz");
        assert_eq!(strip_prefix("/a/b/c.tar.gz", &p("*/"), true), "c.tar.gz");
        assert_eq!(strip_suffix("c.tar.gz", &p(".*"), false), "c.tar");
        assert_eq!(strip_suffix("c.tar.gz", &p(".*"), true), "c");
        assert_eq!(replace("a-b-c", &p("-"), "_", false, None), "a_b-c");
        assert_eq!(replace("a-b-c", &p("-"), "_", true, None), "a_b_c");
        assert_eq!(replace("abcabc", &p("b*"), "X", false, None), "aX");
        assert_eq!(replace("abc", &p("a"), "X", false, Some('#')), "Xbc");
        assert_eq!(replace("abc", &p("c"), "X", false, Some('%')), "abX");
    }

    #[test]
    fn brace_expansion() {
        assert_eq!(braces("dir/{a,b}/x"), ["dir/a/x", "dir/b/x"]);
        assert_eq!(braces("f{1..3}"), ["f1", "f2", "f3"]);
        assert_eq!(braces("{01..03}"), ["01", "02", "03"]);
        assert_eq!(braces("{a..c}"), ["a", "b", "c"]);
        assert_eq!(braces("{5..1..2}"), ["5", "3", "1"]);
        assert_eq!(braces("{x,y}{1,2}"), ["x1", "x2", "y1", "y2"]);
        assert_eq!(braces("${HOME}"), ["${HOME}"]);
        assert_eq!(braces("{single}"), ["{single}"]);
    }
}
