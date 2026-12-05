//! The configuration keys a Kernway app reads (its `application.properties`),
//! found in the code itself — the app's crates and the Kernway crates it uses —
//! the way Spring Boot's configuration metadata lists `@ConfigurationProperties`.
//!
//! Read from the sources (no build, no macro expanded):
//! * a dotted key passed to a getter — `config.get_str("server.port")`,
//!   `config.get_or("kernway.session.ttl-secs", 3600u64)` (its default),
//!   a helper such as `duration_from_config(&config, "server.drain_timeout")`;
//! * `#[configuration(prefix = "db")]` structs: each field is `db.<field>`
//!   (`_` written `-`, as kernway-config binds it);
//! * `with_prefix("logging.level.")` / `sub("server")`: every key under it is read.
//!
//! * keys read by a name made at run time (`format!("server.limits.{x}")`):
//!   the `key=value` examples of the comments, when the code of that file
//!   reads their family (`server.limits.…`); a `` `server.limits.*` `` in a
//!   comment says every key under it is read.
//!
//! Each key keeps its comment (the `///` or `//` lines above it, else the
//! function's), its default when the code gives one, and where it is read.
//! Test code (items under `#[cfg(test)]`) and `tests/`, `benches/`,
//! `examples/` are left out.
//!
//! The crates are those of the Cargo workspace and every package it depends on
//! that depends on kernway-config (`cargo metadata`, offline).

use std::path::{Path, PathBuf};

/// A configuration key the code reads.
#[derive(Clone, Debug, PartialEq)]
pub struct ConfigKey {
    pub key: String,
    /// The default the code falls back to (as written: `3600`, `DEFAULT_TIMEOUT_SECS = 30`).
    pub default: Option<String>,
    pub doc: String,
    /// Where it is read: the file, 0-based line, and the crate.
    pub file: PathBuf,
    pub line: usize,
    pub krate: String,
}

impl ConfigKey {
    /// The environment variable that sets it (`KW_SERVER__DRAIN_TIMEOUT`);
    /// `None` for a key with `-`, which no variable name can carry.
    pub fn env(&self) -> Option<String> {
        env_name(&self.key)
    }
}

/// `server.drain_timeout` → `KW_SERVER__DRAIN_TIMEOUT` (kernway-config: `KW_`, `__` → `.`).
pub fn env_name(key: &str) -> Option<String> {
    (!key.contains('-')).then(|| format!("KW_{}", key.to_ascii_uppercase().replace('.', "__")))
}

/// What the scan found.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Keys {
    pub keys: Vec<ConfigKey>,
    /// Prefixes read whole (`logging.level.`): any key under them is read.
    pub prefixes: Vec<String>,
}

impl Keys {
    /// Is `key` read by the code (itself, or under a prefix read whole)?
    pub fn reads(&self, key: &str) -> bool {
        self.keys.iter().any(|k| k.key == key) || self.prefixes.iter().any(|p| key.starts_with(p.as_str()) && key.len() > p.len())
    }

    pub fn get(&self, key: &str) -> Option<&ConfigKey> {
        self.keys.iter().find(|k| k.key == key)
    }

    /// The known key closest to a mistyped one.
    pub fn closest(&self, key: &str) -> Option<&str> {
        self.keys
            .iter()
            .map(|k| (edits(key, &k.key), k.key.as_str()))
            .filter(|(d, k)| *d <= 2.max(k.len() / 8))
            .min_by_key(|(d, _)| *d)
            .map(|(_, k)| k)
    }
}

/// Levenshtein distance.
fn edits(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut prev = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let cur = row[j + 1];
            row[j + 1] = if ca == *cb { prev } else { 1 + prev.min(row[j]).min(row[j + 1]) };
            prev = cur;
        }
    }
    row[b.len()]
}

/// A dotted configuration key: lowercase words joined by `.`, at least two.
fn is_key(s: &str) -> bool {
    let parts: Vec<&str> = s.split('.').collect();
    parts.len() >= 2
        && parts.iter().all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-'))
        && parts[0].starts_with(|c: char| c.is_ascii_lowercase())
}

/// The name of the function called just before `(` ending `before`, and
/// whether the string is its first argument or comes after one plain
/// argument (`f(&config, "key")`).
fn called(before: &str) -> Option<&str> {
    let b = before.trim_end();
    let b = b.strip_suffix('(').map(Ok).unwrap_or_else(|| {
        // `f(&config, ` — one argument (a name, maybe borrowed) then a comma.
        let b = b.strip_suffix(',').ok_or(())?.trim_end();
        let name_start = b.rfind(|c: char| !(c.is_alphanumeric() || c == '_' || c == '.')).map(|i| i + 1).unwrap_or(0);
        let rest = b[..name_start].trim_end().trim_end_matches('&').trim_end();
        rest.strip_suffix('(').ok_or(())
    }).ok()?;
    let b = b.trim_end();
    let b = b.strip_suffix("::<").map(|_| b).unwrap_or(b);
    let start = b.rfind(|c: char| !(c.is_alphanumeric() || c == '_')).map(|i| i + 1).unwrap_or(0);
    let name = &b[start..];
    (!name.is_empty()).then_some(name)
}

/// Does a call to `name` read configuration?
fn is_getter(name: &str) -> bool {
    name.starts_with("get") || name.contains("config") || name == "contains"
}

/// The comment lines just above line `n` (`///`, `//`), else those above the
/// enclosing `fn` when they speak of `key` or its family (`server.limits`).
fn comment_above(lines: &[&str], n: usize, key: &str) -> String {
    let block = |end: usize| -> Vec<String> {
        let mut out = vec![];
        let mut i = end;
        while i > 0 {
            let t = lines[i - 1].trim_start();
            if let Some(c) = t.strip_prefix("///").or_else(|| t.strip_prefix("//")) {
                out.push(c.trim().to_string());
                i -= 1;
            } else if t.starts_with("#[") {
                i -= 1;
            } else {
                break;
            }
        }
        out.reverse();
        out
    };
    // The statement may start a line or two above the key (`let x =\n  config.get(..)`).
    let mut start = n;
    while start > 0 && n - start < 3 && !lines[start - 1].trim_end().ends_with([';', '{', '}']) && !lines[start - 1].trim_start().starts_with("//") {
        start -= 1;
    }
    let own = block(start);
    if !own.is_empty() {
        return own.join(" ");
    }
    let f = (0..=n).rev().find(|&i| {
        let t = lines[i].trim_start();
        t.starts_with("fn ") || t.starts_with("pub fn ") || t.starts_with("pub(crate) fn ") || t.starts_with("async fn ") || t.starts_with("pub async fn ")
    });
    let family = key.splitn(3, '.').take(2).collect::<Vec<_>>().join(".");
    f.map(|i| block(i).join(" ")).filter(|d| d.contains(&family)).unwrap_or_default()
}

/// The second argument of the call whose first argument ends at `after`
/// (`, 3600u64)` → `3600`), if any.
fn second_arg(after: &str) -> Option<String> {
    let a = after.trim_start().strip_prefix(',')?;
    let mut depth = 0i32;
    let mut end = a.len();
    for (i, c) in a.char_indices() {
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' if depth == 0 => {
                end = i;
                break;
            }
            ')' | ']' | '}' => depth -= 1,
            ',' if depth == 0 => {
                end = i;
                break;
            }
            _ => {}
        }
    }
    let v = a[..end].trim();
    if v.is_empty() {
        return None;
    }
    // 3600u64 → 3600; "memory" → memory.
    let num_end = v.find(|c: char| !(c.is_ascii_digit() || c == '.' || c == '_')).unwrap_or(v.len());
    Some(if num_end > 0 && v[num_end..].chars().all(|c| c.is_ascii_alphanumeric()) { v[..num_end].to_string() } else { v.trim_matches('"').to_string() })
}

/// The value of `const NAME: T = value;` in `text`.
fn const_value(text: &str, name: &str) -> Option<String> {
    let at = text.find(&format!("const {name}:"))?;
    let rest = &text[at..];
    let v = rest[rest.find('=')? + 1..rest.find(';')?].trim();
    Some(v.trim_matches('"').to_string())
}

/// Every string literal of a line: (start of its text, the text).
fn literals(line: &str) -> Vec<(usize, &str)> {
    let mut out = vec![];
    let b = line.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'/' && b.get(i + 1) == Some(&b'/') {
            break;
        }
        if b[i] == b'"' {
            let s = i + 1;
            let mut j = s;
            while j < b.len() && b[j] != b'"' {
                if b[j] == b'\\' {
                    j += 1;
                }
                j += 1;
            }
            if j >= b.len() {
                break;
            }
            out.push((s, &line[s..j]));
            i = j + 1;
            continue;
        }
        i += 1;
    }
    out
}

/// The keys one source file reads.
/// The default a doc names: "`auto` (default)", "default false", "Default 10s.",
/// "(… default 60s)", "Default 10 000", "Default 8 GiB".
pub fn default_in_doc(doc: &str, key: &str) -> Option<String> {
    // "`x` (default)" / "`x` (the default)" — for this key: when the doc names
    // keys (`server.access-log` = …, `server.access-log.format` = `combined`
    // (default)), the default is the one of the key named last before it.
    for pat in ["` (default)", "` (the default)"] {
        for (i, _) in doc.match_indices(pat) {
            let Some(start) = doc[..i].rfind('`').map(|s| s + 1) else { continue };
            let named = doc[..start - 1].split('`').skip(1).step_by(2).filter(|w| is_key(w)).last();
            if named.is_none_or(|k| k == key) {
                return Some(doc[start..i].to_string());
            }
        }
    }
    let lower = doc.to_ascii_lowercase();
    let mut from = 0;
    while let Some(i) = lower[from..].find("default") {
        let at = from + i + "default".len();
        from = at;
        // A word of its own ("defaults" is not it).
        if lower[at..].starts_with(|c: char| c.is_alphanumeric()) {
            continue;
        }
        let rest = doc[at..].trim_start_matches([':', ' ', '`', '=']);
        let mut words = rest.split_whitespace();
        let Some(first) = words.next() else { continue };
        let mut v = first.trim_matches(|c: char| matches!(c, '`' | '.' | ',' | ';' | ')' | '(' | '"')).to_string();
        if v.is_empty() || !v.chars().next().is_some_and(|c| c.is_alphanumeric()) || matches!(v.as_str(), "is" | "the" | "a" | "an" | "of" | "when" | "if" | "value" | "values" | "applies") {
            continue;
        }
        // "10 000" → 10000; "8 GiB" → "8 GiB".
        if v.chars().all(|c| c.is_ascii_digit()) {
            for w in words {
                let w2 = w.trim_matches(|c: char| matches!(c, '.' | ',' | ';' | ')'));
                if w2.len() == 3 && w2.chars().all(|c| c.is_ascii_digit()) {
                    v.push_str(w2);
                } else {
                    if matches!(w2, "KiB" | "MiB" | "GiB" | "TiB" | "KB" | "MB" | "GB" | "ms" | "s" | "seconds" | "minutes") {
                        v = format!("{v} {w2}");
                    }
                    break;
                }
            }
        }
        return Some(v);
    }
    None
}

/// The `///` doc of a struct field named `name` in `lines` (its first paragraph).
fn field_doc(lines: &[&str], name: &str) -> Option<String> {
    for (n, l) in lines.iter().enumerate() {
        let t = l.trim_start();
        let t = t.strip_prefix("pub(crate) ").or_else(|| t.strip_prefix("pub ")).unwrap_or(t);
        if !t.strip_prefix(name).is_some_and(|r| r.trim_start().starts_with(':') && !r.trim_start().starts_with("::")) {
            continue;
        }
        let mut doc: Vec<&str> = vec![];
        for k in (0..n).rev() {
            let Some(d) = lines[k].trim_start().strip_prefix("///") else {
                if lines[k].trim_start().starts_with("#[") {
                    continue;
                }
                break;
            };
            doc.push(d.trim());
        }
        doc.reverse();
        let first: Vec<&str> = doc.into_iter().take_while(|d| !d.is_empty()).collect();
        if !first.is_empty() {
            return Some(first.join(" "));
        }
    }
    None
}

/// Closures of a file that read configuration (`let duration = |key: &str| { config.get_str(key)… }`): their calls are reads.
fn reading_closures(lines: &[&str]) -> Vec<String> {
    let mut out = vec![];
    for (n, l) in lines.iter().enumerate() {
        let t = l.trim_start();
        let Some(rest) = t.strip_prefix("let ") else { continue };
        let Some((name, rhs)) = rest.split_once('=') else { continue };
        let name = name.trim().trim_start_matches("mut ").trim();
        let rhs = rhs.trim_start();
        if !(rhs.starts_with('|') || rhs.starts_with("move |")) || !name.chars().all(|c| c.is_alphanumeric() || c == '_') {
            continue;
        }
        let body = lines[n..(n + 8).min(lines.len())].join(" ");
        if body.split(['.', '(', ' ']).any(|w| is_getter(w) && body.contains(&format!("{w}("))) {
            out.push(name.to_string());
        }
    }
    out
}

pub fn scan_file(file: &Path, text: &str, krate: &str, out: &mut Keys) {
    let lines: Vec<&str> = text.lines().collect();
    let test_code = test_lines(&lines);
    let closures = reading_closures(&lines);
    let mut prefix: Option<(String, usize)> = None;
    // `key = value` lines of the comments: examples, kept if the code reads their family.
    let mut examples: Vec<(String, usize)> = vec![];
    for n in 0..lines.len() {
        if test_code[n] {
            continue;
        }
        let line = lines[n];
        let t = line.trim_start();
        if let Some(c) = t.strip_prefix("//!").or_else(|| t.strip_prefix("///")).or_else(|| t.strip_prefix("//")) {
            let c = c.trim();
            if let Some((k, _)) = c.split_once('=')
                && is_key(k.trim())
            {
                examples.push((k.trim().to_string(), n));
            }
            // `server.limits.*`: every key under it is read.
            for w in c.split('`').skip(1).step_by(2) {
                if let Some(p) = w.strip_suffix(".*")
                    && is_key(&format!("{p}.x"))
                {
                    let p = format!("{p}.");
                    if !out.prefixes.contains(&p) {
                        out.prefixes.push(p);
                    }
                }
            }
            continue;
        }
        // #[configuration(prefix = "db")] struct …: its fields.
        if let Some(i) = t.find("configuration(prefix") {
            prefix = literals(&t[i..]).first().map(|(_, p)| (p.to_string(), 0));
            continue;
        }
        if let Some((p, depth)) = &mut prefix {
            if *depth == 0 {
                if t.contains('{') && (t.contains("struct ") || *depth > 0) {
                    *depth = 1;
                }
                continue;
            }
            if t.starts_with('}') {
                prefix = None;
                continue;
            }
            let field = t.trim_start_matches("pub(crate) ").trim_start_matches("pub ");
            if let Some((name, _)) = field.split_once(':')
                && !name.is_empty()
                && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                && !t.starts_with('#')
            {
                let key = format!("{p}.{}", name.replace('_', "-"));
                if !out.keys.iter().any(|k| k.key == key) {
                    let doc = comment_above(&lines, n, &key);
                    out.keys.push(ConfigKey { key, default: None, doc, file: file.to_path_buf(), line: n, krate: krate.to_string() });
                }
            }
            continue;
        }
        for (at, lit) in literals(line) {
            // The call may have started on the line above (`config\n    .get_str("k")`).
            let mut before = line[..at - 1].to_string();
            if before.trim().is_empty() && n > 0 {
                before = format!("{}{}", lines[n - 1], before);
            }
            let Some(name) = called(&before) else { continue };
            let whole = matches!(name, "with_prefix" | "sub");
            if whole && lit.split('.').next().is_some_and(|w| !w.is_empty()) && lit.chars().all(|c| c.is_ascii_lowercase() || c == '.' || c == '_' || c == '-') {
                let p = if lit.ends_with('.') { lit.to_string() } else { format!("{lit}.") };
                if !out.prefixes.contains(&p) {
                    out.prefixes.push(p);
                }
                continue;
            }
            if !is_key(lit) || !(is_getter(name) || closures.iter().any(|c| c == name)) {
                continue;
            }
            let after = &line[at + lit.len() + 1..];
            let default = if name == "get_or" || name.ends_with("_or") {
                second_arg(after).map(|d| if d.chars().all(|c| c.is_ascii_uppercase() || c == '_') { const_value(text, &d).map(|v| format!("{d} = {v}")).unwrap_or(d) } else { d })
            } else {
                None
            };
            match out.keys.iter_mut().find(|k| k.key == lit) {
                Some(k) => {
                    if k.default.is_none() {
                        k.default = default;
                    }
                    if k.doc.is_empty() {
                        k.doc = comment_above(&lines, n, lit);
                    }
                }
                None => out.keys.push(ConfigKey { key: lit.to_string(), default, doc: comment_above(&lines, n, lit), file: file.to_path_buf(), line: n, krate: krate.to_string() }),
            }
        }
    }
    let family = |k: &str| k.splitn(3, '.').take(2).collect::<Vec<_>>().join(".");
    let read_here: Vec<String> = out.keys.iter().filter(|k| k.file == file).map(|k| family(&k.key)).collect();
    for (k, n) in examples {
        if read_here.contains(&family(&k)) && !out.keys.iter().any(|x| x.key == k) {
            // The comment after the example's value, if any (`… # "off" disables`).
            let doc = lines[n].split_once('#').map(|(_, d)| d.trim().to_string()).filter(|d| !d.is_empty()).unwrap_or_default();
            out.keys.push(ConfigKey { key: k, default: None, doc, file: file.to_path_buf(), line: n, krate: krate.to_string() });
        }
    }
    // A key read here named like a field of a struct here: the field's doc
    // (unless a comment says what the key is right where it is read, or the
    // doc found already names it), and the default its doc names.
    for k in out.keys.iter_mut().filter(|k| k.file == file) {
        let commented = (1..=2).any(|d| k.line >= d && lines[k.line - d].trim_start().starts_with("//"));
        let last = k.key.rsplit('.').next().unwrap_or("");
        if !commented
            && !k.doc.contains(last)
            && let Some(d) = k.key.rsplit('.').next().and_then(|f| field_doc(&lines, &f.replace('-', "_")))
        {
            k.doc = d;
        }
        if k.default.is_none() {
            k.default = default_in_doc(&k.doc, &k.key);
        }
    }
}

/// Which lines are test code: an item under `#[cfg(test)]` (a `mod tests`,
/// a function), to its closing brace.
fn test_lines(lines: &[&str]) -> Vec<bool> {
    let mut out = vec![false; lines.len()];
    let mut n = 0;
    while n < lines.len() {
        if !lines[n].trim_start().starts_with("#[cfg(test)]") {
            n += 1;
            continue;
        }
        let mut depth = 0i32;
        let mut opened = false;
        let mut i = n;
        while i < lines.len() {
            out[i] = true;
            for c in lines[i].chars() {
                match c {
                    '{' => {
                        depth += 1;
                        opened = true;
                    }
                    '}' => depth -= 1,
                    _ => {}
                }
            }
            let t = lines[i].trim_end();
            if (opened && depth <= 0) || (!opened && i > n && t.ends_with(';')) {
                break;
            }
            i += 1;
        }
        n = i + 1;
    }
    out
}

/// The `.rs` files of a crate's `src/` (tests, benches, examples left out).
fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            sources(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}

/// The crates to read: the workspace's and each package depending on
/// kernway-config — `(name, src dir)` — from `cargo metadata`'s JSON.
pub fn crates_of(metadata: &serde_json::Value) -> Vec<(String, PathBuf)> {
    let members: Vec<&str> = metadata["workspace_members"].as_array().into_iter().flatten().filter_map(|m| m.as_str()).collect();
    metadata["packages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|p| {
            let id = p["id"].as_str().unwrap_or("");
            members.contains(&id) || p["name"] == "kernway-config" || p["dependencies"].as_array().into_iter().flatten().any(|d| d["name"] == "kernway-config")
        })
        .filter_map(|p| {
            let manifest = PathBuf::from(p["manifest_path"].as_str()?);
            Some((p["name"].as_str()?.to_string(), manifest.parent()?.join("src")))
        })
        .collect()
}

/// Read the keys of the crates.
pub fn scan(crates: &[(String, PathBuf)]) -> Keys {
    let mut out = Keys::default();
    for (name, src) in crates {
        let mut files = vec![];
        sources(src, &mut files);
        files.sort();
        for f in files {
            if let Ok(text) = std::fs::read_to_string(&f) {
                scan_file(&f, &text, name, &mut out);
            }
        }
    }
    out.keys.sort_by(|a, b| a.key.cmp(&b.key));
    out
}

/// The Cargo workspace a file is in: the outermost folder above it with a
/// Cargo.toml (stopping at a `.git`).
pub fn cargo_root(file: &Path) -> Option<PathBuf> {
    let mut found = None;
    for dir in file.ancestors().skip(1) {
        if dir.join("Cargo.toml").is_file() {
            found = Some(dir.to_path_buf());
        }
        if dir.join(".git").exists() {
            break;
        }
    }
    found
}

/// Is `file` a Kernway app's configuration: `application.properties` or
/// `application-<profile>.properties` in a Cargo project?
pub fn is_app_config(file: &Path) -> bool {
    let Some(name) = file.file_name().and_then(|n| n.to_str()) else { return false };
    let named = name == "application.properties" || (name.starts_with("application-") && name.ends_with(".properties"));
    named && cargo_root(file).is_some()
}

/// The keys of the workspace at `root`: scanned once a minute at most.
pub fn keys_of(root: &Path) -> std::sync::Arc<Keys> {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex, OnceLock};
    use std::time::{Duration, Instant};
    /// Each workspace's keys, with when they were read.
    type Cache = Mutex<HashMap<PathBuf, (Instant, Arc<Keys>)>>;
    static CACHE: OnceLock<Cache> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    if let Some((at, k)) = cache.lock().unwrap().get(root)
        && at.elapsed() < Duration::from_secs(60)
    {
        return k.clone();
    }
    let cargo = crate::dap::providers::find_tool("cargo").unwrap_or_else(|| PathBuf::from("cargo"));
    let out = studio_sys::process::command(cargo).args(["metadata", "--format-version", "1", "--offline"]).current_dir(root).stderr(std::process::Stdio::null()).output();
    let crates = out.ok().and_then(|o| serde_json::from_slice::<serde_json::Value>(&o.stdout).ok()).map(|m| crates_of(&m)).unwrap_or_default();
    let keys = Arc::new(scan(&crates));
    cache.lock().unwrap().insert(root.to_path_buf(), (Instant::now(), keys.clone()));
    keys
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scan_text(text: &str) -> Keys {
        let mut k = Keys::default();
        scan_file(Path::new("/k/src/app.rs"), text, "kernway-server", &mut k);
        k
    }

    #[test]
    fn a_default_named_in_the_doc_is_taken() {
        assert_eq!(default_in_doc("The I/O driver: `auto` (default), `epoll`, `uring`.", "server.io_backend").as_deref(), Some("auto"));
        // A doc of two keys: the default is the one of the key named before it.
        let two = "`server.access-log` = `stdout` | `stderr` | a file path, and `server.access-log.format` = `combined` (default).";
        assert_eq!(default_in_doc(two, "server.access-log.format").as_deref(), Some("combined"));
        assert_eq!(default_in_doc(two, "server.access-log"), None);
        assert_eq!(default_in_doc("Pin each shard (`true` / `false`, default false).", "a.b").as_deref(), Some("false"));
        assert_eq!(default_in_doc("How long it waits (`90s`; default 60s).", "a.b").as_deref(), Some("60s"));
        assert_eq!(default_in_doc("Most open connections. Default 10 000.", "a.b").as_deref(), Some("10000"));
        assert_eq!(default_in_doc("Most bytes on disk. Default 8 GiB.", "a.b").as_deref(), Some("8 GiB"));
        assert_eq!(default_in_doc("The defaults, with any key applied over them.", "a.b"), None, "\"defaults\" is not \"default\"");
        assert_eq!(default_in_doc("When the default is not enough, set it.", "a.b"), None);
    }

    #[test]
    fn a_limits_struct_read_through_helper_closures() {
        let src = r#"
pub struct ServerLimits {
    /// Longest a request head may take to arrive. Default 10s.
    ///
    /// More about it.
    pub head_timeout: Duration,
    /// How long a body may arrive at any rate. Default 5s.
    pub body_rate_grace: Duration,
}

impl ServerLimits {
    /// The defaults, with any `server.limits.*` key in `config` applied over them.
    pub fn from_config(config: &Config) -> Self {
        let duration = |key: &str| {
            let raw = config.get_str(key)?;
            parse_duration(raw)
        };
        if let Some(d) = duration("server.limits.head_timeout") {
            limits.head_timeout = d;
        }
        if let Some(d) = duration("server.limits.body_rate_grace") {
            limits.body_rate_grace = d;
        }
    }
}

pub struct AppBuilder {
    /// Set with `access_log`; otherwise read at `build`.
    access_log: Option<String>,
}

/// `server.access-log` = `stdout` | `stderr` | a file path.
fn access_log(config: &Config) -> Option<String> {
    let c = config;
    let on = c.enabled();
    c.get_str("server.access-log")
}
"#;
        let mut k = Keys::default();
        scan_file(Path::new("/k/src/limits.rs"), src, "kernway-server", &mut k);
        let get = |key: &str| k.keys.iter().find(|x| x.key == key).unwrap_or_else(|| panic!("{key}"));
        assert_eq!(get("server.limits.head_timeout").doc, "Longest a request head may take to arrive. Default 10s.", "the field's doc, its first paragraph");
        assert_eq!(get("server.limits.head_timeout").default.as_deref(), Some("10s"));
        assert_eq!(get("server.limits.body_rate_grace").default.as_deref(), Some("5s"), "read through the `duration` closure");
        assert_eq!(get("server.access-log").doc, "`server.access-log` = `stdout` | `stderr` | a file path.", "a doc naming the key is kept over a field's");
    }

    #[test]
    fn keys_passed_to_getters_are_read_with_their_comment_and_default() {
        let k = scan_text(
            r#"
pub const DEFAULT_TIMEOUT_SECS: u64 = 30;

impl Deadline {
    /// The request timeout, in seconds (`kernway.server.request-timeout-secs`).
    pub fn from_config(config: &Config) -> Self {
        let secs = config.get_or("kernway.server.request-timeout-secs", DEFAULT_TIMEOUT_SECS);
        // How long a session lives.
        let ttl = Duration::from_secs(config.get_or("kernway.session.ttl-secs", 3600u64));
        let store = config.get_str("kernway.session.store").unwrap_or("memory");
        let drain = duration_from_config(&config, "server.drain_timeout");
        let backend = config
            .get_str("server.io_backend");
        let ct = headers.get("content-type");
        log!("not a key: server.port");
        let t = format!("a.b");
    }
}

#[cfg(test)]
mod tests {
    fn t() { config.get_str("test.only"); }
}
"#,
        );
        let names: Vec<&str> = k.keys.iter().map(|k| k.key.as_str()).collect();
        assert_eq!(names, ["kernway.server.request-timeout-secs", "kernway.session.ttl-secs", "kernway.session.store", "server.drain_timeout", "server.io_backend"]);
        let t = k.get("kernway.server.request-timeout-secs").unwrap();
        assert_eq!(t.default.as_deref(), Some("DEFAULT_TIMEOUT_SECS = 30"));
        assert_eq!(t.doc, "The request timeout, in seconds (`kernway.server.request-timeout-secs`).");
        // The function's comment speaks of that key, not of the others it reads.
        assert_eq!(k.get("server.io_backend").unwrap().doc, "");
        assert_eq!(t.line, 6);
        let s = k.get("kernway.session.ttl-secs").unwrap();
        assert_eq!((s.default.as_deref(), s.doc.as_str()), (Some("3600"), "How long a session lives."));
        assert_eq!(k.get("kernway.session.store").unwrap().default, None);
        assert_eq!(k.get("server.drain_timeout").unwrap().env().as_deref(), Some("KW_SERVER__DRAIN_TIMEOUT"));
        assert_eq!(s.env(), None, "a key with `-` has no variable");
    }

    #[test]
    fn only_the_item_under_cfg_test_is_left_out() {
        let k = scan_text("fn a(c: &Config) { c.get_str(\"a.one\"); }\n#[cfg(test)]\nfn helper(c: &Config) {\n    c.get_str(\"t.only\");\n}\n#[cfg(test)]\nuse x::y;\nfn b(c: &Config) { c.get_str(\"b.two\"); }\n#[cfg(test)]\nmod tests {\n    fn t(c: &Config) { c.get_str(\"t.two\"); }\n}\n");
        assert_eq!(k.keys.iter().map(|k| k.key.as_str()).collect::<Vec<_>>(), ["a.one", "b.two"]);
    }

    #[test]
    fn examples_in_comments_count_when_the_code_reads_their_family() {
        let k = scan_text("//! Read from `server.limits.*`:\n//! ```text\n//! server.limits.head_timeout=10s\n//! server.limits.request_timeout=60s     # \"off\" disables\n//! app.name = x\n//! ```\nfn f(c: &Config) { c.get_str(\"server.limits.request_timeout\"); }\n");
        let names: Vec<&str> = k.keys.iter().map(|k| k.key.as_str()).collect();
        assert_eq!(names, ["server.limits.request_timeout", "server.limits.head_timeout"], "app.name: no code here reads app.*");
        assert_eq!(k.prefixes, ["server.limits."]);
        assert_eq!(k.get("server.limits.request_timeout").unwrap().line, 6, "where the code reads it");
        assert!(k.reads("server.limits.max_connections"));
    }

    #[test]
    fn a_configuration_struct_gives_one_key_per_field() {
        let k = scan_text(
            r#"
#[configuration(prefix = "db")]
#[derive(Default)]
pub struct DbConfig {
    /// mysql://user:pw@host/db
    pub url: String,
    pool_size: u32,
}
fn after() { let x: u8 = 1; }
"#,
        );
        let names: Vec<&str> = k.keys.iter().map(|k| k.key.as_str()).collect();
        assert_eq!(names, ["db.url", "db.pool-size"]);
        assert_eq!(k.get("db.url").unwrap().doc, "mysql://user:pw@host/db");
    }

    #[test]
    fn a_prefix_read_whole_takes_every_key_under_it() {
        let k = scan_text("fn f(config: &Config) {\n    for (m, l) in config.with_prefix(\"logging.level.\") {}\n    let s = config.sub(\"tls\");\n}\n");
        assert_eq!(k.prefixes, ["logging.level.", "tls."]);
        assert!(k.reads("logging.level.kernway_redis") && k.reads("tls.cert"));
        assert!(!k.reads("logging.level.") && !k.reads("server.port"));
    }

    #[test]
    fn a_mistyped_key_finds_the_one_meant() {
        let k = scan_text("fn f(c: &Config) { c.get_str(\"server.drain_timeout\"); c.get_str(\"server.port\"); }\n");
        assert_eq!(k.closest("server.drain_timout"), Some("server.drain_timeout"));
        assert_eq!(k.closest("server.prot"), Some("server.port"));
        assert_eq!(k.closest("payments.stripe.key"), None);
    }

    #[test]
    fn only_crates_that_read_configuration_are_scanned() {
        let m = serde_json::json!({
            "workspace_members": ["joypos 0.1.0 (path+file:///p/joy)"],
            "packages": [
                { "id": "joypos 0.1.0 (path+file:///p/joy)", "name": "joypos", "manifest_path": "/p/joy/Cargo.toml", "dependencies": [] },
                { "id": "kernway-server", "name": "kernway-server", "manifest_path": "/k/crates/kernway-server/Cargo.toml", "dependencies": [{ "name": "kernway-config" }] },
                { "id": "kernway-config", "name": "kernway-config", "manifest_path": "/k/crates/kernway-config/Cargo.toml", "dependencies": [] },
                { "id": "serde", "name": "serde", "manifest_path": "/r/serde/Cargo.toml", "dependencies": [] }
            ]
        });
        let c = crates_of(&m);
        assert_eq!(c.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(), ["joypos", "kernway-server", "kernway-config"]);
        assert_eq!(c[1].1, Path::new("/k/crates/kernway-server/src"));
    }

    #[test]
    fn env_names_follow_kernway_config() {
        assert_eq!(env_name("server.port").as_deref(), Some("KW_SERVER__PORT"));
        assert_eq!(env_name("logging.level.kernway_redis").as_deref(), Some("KW_LOGGING__LEVEL__KERNWAY_REDIS"));
        assert_eq!(env_name("app.ready-path"), None);
    }
}


