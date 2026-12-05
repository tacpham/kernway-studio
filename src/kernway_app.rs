//! Kernway Framework apps (KEP-0016), as kernway studio knows them.
//!
//! * `deploy.properties` — what `kernway build | deploy | rollback | releases |
//!   dev` read (kernway-cli's `config.rs`): its keys, checked while typing
//!   ([`deploy_problems`], by the properties module) and offered as you type
//!   ([`deploy_keys`]).
//! * [`find_deploy`] / [`Deploy::read`]: the project's app — its name, port
//!   and deploy groups — for the `kernway` module's Run actions.
//! * [`dev_status`]: what a line of `kernway dev` says about the server it runs
//!   (building, serving, handed over, build failed, stopped).
//!
//! kernway-config reads a line as `key = value`, everything after the `=`
//! (trimmed) being the value: a `# comment` after it is part of the value, so
//! it is reported.

use crate::data::DataProblem;
use std::path::{Path, PathBuf};

/// The file kernway-cli reads.
pub const DEPLOY_FILE: &str = "deploy.properties";

/// What a key's value must be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Text,
    /// 1–65535.
    Port,
    /// A whole number (count, seconds).
    Number,
    /// `a, b, from:to` — comma- or space-separated.
    List,
}

/// A key of `deploy.properties`.
#[derive(Clone, Copy, Debug)]
pub struct Key {
    pub name: &'static str,
    pub kind: Kind,
    pub required: bool,
    /// Its default when absent, as kernway-cli has it ("" = none).
    pub default: &'static str,
    pub doc: &'static str,
}

const fn key(name: &'static str, kind: Kind, default: &'static str, doc: &'static str) -> Key {
    Key { name, kind, required: false, default, doc }
}

/// Every key of `deploy.properties` but the per-group ones ([`GROUP_KEYS`]).
pub const DEPLOY_KEYS: &[Key] = &[
    Key { name: "app.name", kind: Kind::Text, required: true, default: "", doc: "the release and service name" },
    key("app.binary", Kind::Text, "app.name", "the cargo bin target"),
    key("app.dir", Kind::Text, ".", "the project, relative to this file"),
    key("app.include", Kind::List, "", "files the release carries: `static, db, crates/web/assets:static` (`from:to` renames)"),
    Key { name: "app.port", kind: Kind::Port, required: true, default: "", doc: "where the app listens on each host" },
    key("app.check", Kind::List, "", "arguments of the preflight run before a handover (`--check`); empty: none"),
    key("app.ready-path", Kind::Text, "/", "polled until it answers `X-Release: <new id>`"),
    key("app.keep", Kind::Number, "5", "releases kept on each host (at least 2)"),
    key("app.ready-timeout", Kind::Number, "120", "seconds the new release has to answer"),
    key("build.docker-image", Kind::Text, "", "build inside this container (a Linux release from any machine)"),
    key("build.root", Kind::Text, ".", "mounted into the build container: must hold every path dependency"),
    key("build.cache-volume", Kind::Text, "kernway-build-<app.name>", "docker volume for target/"),
    key("build.registry-volume", Kind::Text, "kernway-cargo-registry", "docker volume for downloaded crates"),
];

/// The keys of a deploy group, `group.<g>.<key>`.
pub const GROUP_KEYS: &[Key] = &[
    key("hosts", Kind::List, "", "`user@host[:port]`, comma-separated: every host of the group"),
    key("identity", Kind::Text, "", "the SSH key, relative to this file"),
    key("known-hosts", Kind::Text, "", "a known_hosts of its own instead of ~/.ssh/known_hosts"),
    key("dir", Kind::Text, "/opt/<app.name>", "where releases go on each host"),
];

/// The key a `key = value` line sets, its value, and where the value starts.
fn split_line(line: &str) -> Option<(&str, &str, usize)> {
    let t = line.trim_start();
    if t.is_empty() || t.starts_with('#') || t.starts_with('!') {
        return None;
    }
    let eq = line.find('=')?;
    let v = &line[eq + 1..];
    let lead = v.len() - v.trim_start().len();
    Some((line[..eq].trim(), v.trim(), eq + 1 + lead))
}

/// The definition of a key (`group.cloud.hosts` → the `hosts` group key).
pub fn deploy_key(name: &str) -> Option<Key> {
    if let Some(k) = DEPLOY_KEYS.iter().find(|k| k.name == name) {
        return Some(*k);
    }
    let rest = name.strip_prefix("group.")?;
    let (group, k) = rest.rsplit_once('.')?;
    (!group.is_empty() && !group.contains('.')).then_some(())?;
    GROUP_KEYS.iter().find(|g| g.name == k).copied()
}

/// What is wrong in a `deploy.properties` for kernway-cli: missing keys,
/// values it cannot read, keys it does not know (with the one meant).
pub fn deploy_problems(text: &str) -> Vec<DataProblem> {
    let mut out = vec![];
    let mut seen: Vec<String> = vec![];
    let mut groups: Vec<(String, usize)> = vec![];
    for (n, line) in text.lines().enumerate() {
        let t = line.trim_start();
        if t.is_empty() || t.starts_with('#') || t.starts_with('!') {
            continue;
        }
        let Some((k, v, at)) = split_line(line) else {
            let col = line.len() - t.len();
            out.push(DataProblem::warning(n, col, "kernway-cli skips a line without `=`: write `key = value`"));
            continue;
        };
        let col = line.len() - line.trim_start().len();
        seen.push(k.to_string());
        if let Some(g) = k.strip_prefix("group.").and_then(|r| r.rsplit_once('.')).map(|(g, _)| g.to_string())
            && !groups.iter().any(|(x, _)| *x == g)
        {
            groups.push((g, n));
        }
        let Some(def) = deploy_key(k) else {
            let hint = closest(k).map(|c| format!(" — did you mean `{c}`?")).unwrap_or_default();
            out.push(DataProblem::warning(n, col, format!("kernway-cli does not read `{k}`{hint}")));
            continue;
        };
        if let Some(p) = comment_in_value(n, v, at) {
            out.push(p);
            continue;
        }
        match def.kind {
            Kind::Port if v.parse::<u16>().map_or(true, |p| p == 0) => out.push(DataProblem::error(n, at, format!("`{v}` is not a port (1–65535)"))),
            Kind::Number if v.parse::<u64>().is_err() => {
                out.push(DataProblem::error(n, at, format!("`{v}` is not a whole number — kernway-cli uses {} instead", def.default)))
            }
            Kind::Text if def.required && v.is_empty() => out.push(DataProblem::error(n, at, format!("`{k}` is empty"))),
            _ => {}
        }
    }
    for k in DEPLOY_KEYS.iter().filter(|k| k.required) {
        if !seen.iter().any(|s| s == k.name) {
            out.push(DataProblem::error(0, 0, format!("`{}` is missing: {} (kernway-cli stops without it)", k.name, k.doc)));
        }
    }
    for (g, n) in groups {
        if !seen.iter().any(|s| *s == format!("group.{g}.hosts")) {
            out.push(DataProblem::error(n, 0, format!("group `{g}` has no `group.{g}.hosts`: `kernway deploy {g}` would stop")));
        }
    }
    out
}

/// A `# comment` after a value: kernway-config keeps it in the value.
fn comment_in_value(n: usize, v: &str, at: usize) -> Option<DataProblem> {
    let c = v.find(" #").or_else(|| v.starts_with('#').then_some(0))?;
    Some(DataProblem::warning(n, at + c, "the `#` and what follows are part of the value (kernway-config has no comments after a value): put the comment on its own line"))
}

/// What is wrong in a Kernway app's `application.properties`, against the
/// keys its code reads ([`crate::kernway_keys`]): keys nothing reads (with the
/// one meant), comments kept in a value. Nothing is said of keys when the
/// scan found none (the crates could not be read).
pub fn app_config_problems(text: &str, keys: &crate::kernway_keys::Keys) -> Vec<DataProblem> {
    let mut out = vec![];
    for (n, line) in text.lines().enumerate() {
        let Some((k, v, at)) = split_line(line) else { continue };
        let col = line.len() - line.trim_start().len();
        if !keys.keys.is_empty() && !keys.reads(k) {
            let hint = keys.closest(k).map(|c| format!(" — did you mean `{c}`?")).unwrap_or_default();
            out.push(DataProblem::warning(n, col, format!("no code of this app or of its Kernway crates reads `{k}`{hint}")));
        }
        out.extend(comment_in_value(n, v, at));
    }
    out
}

/// The keys to offer in an `application.properties`: (key, detail) — its
/// default, the environment variable that overrides it, the crate reading it.
pub fn app_config_keys(text: &str, keys: &crate::kernway_keys::Keys) -> Vec<(String, String)> {
    let set: Vec<&str> = text.lines().filter_map(split_line).map(|(k, _, _)| k).collect();
    keys.keys
        .iter()
        .filter(|k| !set.contains(&k.key.as_str()))
        .map(|k| {
            let mut d = vec![];
            if let Some(v) = &k.default {
                d.push(format!("default {v}"));
            }
            match k.env() {
                Some(e) => d.push(e),
                None => d.push("no KW_ variable (a key with `-`)".into()),
            }
            d.push(k.krate.clone());
            if !k.doc.is_empty() {
                let doc: String = k.doc.chars().take(90).collect();
                d.push(if doc.len() < k.doc.len() { format!("{doc}…") } else { doc });
            }
            (k.key.clone(), d.join(" · "))
        })
        .collect()
}

/// The known key closest to a mistyped one, if one is close.
fn closest(k: &str) -> Option<String> {
    let mut names: Vec<String> = DEPLOY_KEYS.iter().map(|d| d.name.to_string()).collect();
    if let Some(g) = k.strip_prefix("group.").and_then(|r| r.rsplit_once('.')).map(|(g, _)| g) {
        names.extend(GROUP_KEYS.iter().map(|d| format!("group.{g}.{}", d.name)));
    }
    names.into_iter().map(|n| (edits(k, &n), n)).filter(|(d, n)| *d <= 2.max(n.len() / 6)).min_by_key(|(d, _)| *d).map(|(_, n)| n)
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

/// The keys to offer in a `deploy.properties` (those not set yet first; the
/// group keys for each group already named, and a `group.<name>.` template).
/// `(key, detail)`.
pub fn deploy_keys(text: &str) -> Vec<(String, String)> {
    let set: Vec<&str> = text.lines().filter_map(split_line).map(|(k, _, _)| k).collect();
    let detail = |k: &Key| if k.default.is_empty() { k.doc.to_string() } else { format!("{} · default {}", k.doc, k.default) };
    let mut out: Vec<(String, String)> = DEPLOY_KEYS.iter().filter(|k| !set.contains(&k.name)).map(|k| (k.name.to_string(), detail(k))).collect();
    let mut groups: Vec<&str> = set.iter().filter_map(|k| k.strip_prefix("group.")?.rsplit_once('.').map(|(g, _)| g)).collect();
    groups.dedup();
    for g in groups {
        for k in GROUP_KEYS {
            let name = format!("group.{g}.{}", k.name);
            if !set.contains(&name.as_str()) {
                out.push((name, detail(k)));
            }
        }
    }
    for k in GROUP_KEYS {
        out.push((format!("group.<name>.{}", k.name), detail(k)));
    }
    out
}

/// A project's app, from its `deploy.properties`.
#[derive(Clone, Debug, PartialEq)]
pub struct Deploy {
    pub file: PathBuf,
    /// Where kernway-cli runs (the file's folder).
    pub base: PathBuf,
    pub name: String,
    /// The cargo bin target (`app.binary`, else the name).
    pub binary: String,
    /// The project folder (`app.dir`, relative to the file).
    pub dir: PathBuf,
    pub port: Option<u16>,
    /// Deploy groups (`group.<g>.hosts`), in the order written.
    pub groups: Vec<String>,
}

impl Deploy {
    pub fn read(file: &Path) -> Option<Deploy> {
        let text = std::fs::read_to_string(file).ok()?;
        Some(Self::parse(file, &text))
    }

    pub fn parse(file: &Path, text: &str) -> Deploy {
        let base = file.parent().unwrap_or(Path::new(".")).to_path_buf();
        let mut d = Deploy { file: file.to_path_buf(), dir: base.clone(), base, name: String::new(), binary: String::new(), port: None, groups: vec![] };
        for (k, v, _) in text.lines().filter_map(split_line) {
            match k {
                "app.name" => d.name = v.to_string(),
                "app.binary" => d.binary = v.to_string(),
                "app.dir" if v != "." && !v.is_empty() => d.dir = tidy(&d.base.join(v)),
                "app.port" => d.port = v.parse().ok(),
                _ => {
                    if let Some(g) = k.strip_prefix("group.").and_then(|r| r.strip_suffix(".hosts"))
                        && !g.contains('.')
                        && !d.groups.iter().any(|x| x == g)
                    {
                        d.groups.push(g.to_string());
                    }
                }
            }
        }
        if d.name.is_empty() {
            d.name = d.base.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        }
        if d.binary.is_empty() {
            d.binary = d.name.clone();
        }
        d
    }
}

/// `a/b/../c` → `a/c` (`.` and `..` taken away without asking the disk).
fn tidy(p: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir if out.file_name().is_some() => {
                out.pop();
            }
            c => out.push(c),
        }
    }
    out
}

/// The project's `deploy.properties`: at its root, else the shallowest one
/// (two folders down at most; build output and dependencies skipped).
pub fn find_deploy(root: &Path) -> Option<PathBuf> {
    let mut level = vec![root.to_path_buf()];
    for _ in 0..3 {
        let mut next = vec![];
        level.sort();
        for dir in &level {
            let f = dir.join(DEPLOY_FILE);
            if f.is_file() {
                return Some(f);
            }
            let Ok(rd) = std::fs::read_dir(dir) else { continue };
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                if e.file_type().is_ok_and(|t| t.is_dir()) && !name.starts_with('.') && !matches!(name.as_str(), "target" | "node_modules" | "dist" | "build" | "vendor") {
                    next.push(e.path());
                }
            }
        }
        level = next;
    }
    None
}

/// What `kernway dev` said about its server.
#[derive(Clone, Debug, PartialEq)]
pub enum DevStatus {
    Building,
    /// Serving: the pid and how the last change went in.
    Serving { pid: u32, note: String },
    /// A build failed; the last good one (if any) still serves.
    BuildFailed,
    /// The new build did not start; `pid` still serves.
    NotStarted { pid: Option<u32> },
    /// The server stopped; a save starts it again.
    Stopped,
}

impl DevStatus {
    /// For the status bar.
    pub fn text(&self) -> String {
        match self {
            DevStatus::Building => "building…".into(),
            DevStatus::Serving { pid, note } if note.is_empty() => format!("serving (pid {pid})"),
            DevStatus::Serving { pid, note } => format!("serving (pid {pid}, {note})"),
            DevStatus::BuildFailed => "build failed — the last build still serves".into(),
            DevStatus::NotStarted { pid: Some(p) } => format!("the new build did not start — pid {p} still serves"),
            DevStatus::NotStarted { pid: None } => "the new build did not start".into(),
            DevStatus::Stopped => "stopped — save a file to start it again".into(),
        }
    }

    pub fn failed(&self) -> bool {
        matches!(self, DevStatus::BuildFailed | DevStatus::NotStarted { .. } | DevStatus::Stopped)
    }
}

/// The number after `word ` in `s`.
fn number_after(s: &str, word: &str) -> Option<u32> {
    let i = s.find(word)? + word.len();
    s[i..].trim_start().split(|c: char| !c.is_ascii_digit()).next()?.parse().ok()
}

/// The time in `… in 3.7s`.
fn took(s: &str) -> String {
    s.rsplit_once(" in ").map(|(_, t)| t.trim_end_matches(')').trim().to_string()).filter(|t| t.ends_with('s')).unwrap_or_default()
}

/// What a line of `kernway dev`'s output says about its server (`None`: not
/// one of its status lines).
pub fn dev_status(line: &str) -> Option<DevStatus> {
    let i = line.find("kernway dev: ")?;
    let s = &line[i + "kernway dev: ".len()..];
    Some(if s.starts_with("building") || s.starts_with("built in") {
        DevStatus::Building
    } else if s.starts_with("serving") {
        DevStatus::Serving { pid: number_after(s, "pid")?, note: took(s).is_empty().then(String::new).unwrap_or_else(|| format!("ready in {}", took(s))) }
    } else if s.starts_with("started pid") {
        DevStatus::Serving { pid: number_after(s, "pid")?, note: format!("started in {}", took(s)) }
    } else if s.starts_with("handed over to pid") {
        DevStatus::Serving { pid: number_after(s, "pid")?, note: format!("handed over in {}", took(s)) }
    } else if s.starts_with("build failed") || s.starts_with("the first build failed") {
        DevStatus::BuildFailed
    } else if s.starts_with("the new build did not start") {
        DevStatus::NotStarted { pid: number_after(s, "pid") }
    } else if s.contains("has stopped") {
        DevStatus::Stopped
    } else {
        return None;
    })
}

/// The newest status among lines of `kernway dev`'s output.
pub fn last_status(lines: &[String]) -> Option<DevStatus> {
    lines.iter().rev().find_map(|l| dev_status(l))
}

#[cfg(test)]
mod tests {
    use super::*;

    const JOYPOS: &str = "# joy-pos\napp.name       = joypos\napp.binary     = joypos\napp.dir        = .\napp.include    = crates/joypos/static:static, db\napp.port       = 8080\napp.check      = --check\napp.ready-path = /health\napp.keep       = 5\n\nbuild.docker-image = rust:1-bookworm\nbuild.root         = ..\n# group.cloud.hosts = deploy@<host>\n";

    fn said(text: &str) -> Vec<(usize, bool, String)> {
        deploy_problems(text).into_iter().map(|p| (p.line, p.warning, p.message)).collect()
    }

    #[test]
    fn a_good_deploy_file_has_no_problem() {
        assert_eq!(said(JOYPOS), vec![]);
        assert_eq!(said("app.name = a\napp.port = 1\ngroup.cloud.hosts = deploy@vps:2222\ngroup.cloud.identity = k\ngroup.cloud.known-hosts = kh\ngroup.cloud.dir = /opt/a\n"), vec![]);
    }

    #[test]
    fn what_kernway_cli_cannot_read_is_said_on_its_line() {
        let p = said("app.name = a\napp.port = 80800\napp.keep = five\napp.ready-timeout = 120s\n");
        assert_eq!(p.len(), 3, "{p:?}");
        assert_eq!((p[0].0, p[0].1), (1, false));
        assert!(p[0].2.contains("not a port"), "{p:?}");
        assert_eq!((p[1].0, p[1].1), (2, false));
        assert!(p[1].2.contains("not a whole number") && p[1].2.contains('5'), "{p:?}");
        assert_eq!(p[2].0, 3);
        assert!(said("app.name = a\napp.port = 0\n")[0].2.contains("not a port"));
        assert!(said("app.name =\napp.port = 1\n")[0].2.contains("empty"));
    }

    #[test]
    fn a_missing_key_and_a_group_without_hosts_are_errors() {
        let p = said("app.name = a\n");
        assert_eq!(p, vec![(0, false, "`app.port` is missing: where the app listens on each host (kernway-cli stops without it)".to_string())]);
        assert!(said("app.port = 1\n")[0].2.starts_with("`app.name` is missing"));
        let p = said("app.name = a\napp.port = 1\ngroup.cloud.dir = /opt/a\n");
        assert_eq!(p.len(), 1);
        assert_eq!((p[0].0, p[0].1), (2, false));
        assert!(p[0].2.contains("group.cloud.hosts"), "{p:?}");
    }

    #[test]
    fn an_unknown_key_is_a_warning_naming_the_one_meant() {
        let p = said("app.name = a\napp.port = 1\napp.readypath = /health\ngroup.cloud.host = h\nfoo.bar = 1\n");
        assert_eq!(p.len(), 4, "{p:?}");
        assert_eq!(p[0], (2, true, "kernway-cli does not read `app.readypath` — did you mean `app.ready-path`?".to_string()));
        assert_eq!(p[1], (3, true, "kernway-cli does not read `group.cloud.host` — did you mean `group.cloud.hosts`?".to_string()));
        assert_eq!(p[2], (4, true, "kernway-cli does not read `foo.bar`".to_string()));
        // group.cloud.host is not group.cloud.hosts: the group still lacks its hosts.
        assert!(!p[3].1 && p[3].2.contains("group `cloud`"), "{p:?}");
        // A group key needs one group name: group.a.b.hosts is not one.
        assert!(deploy_key("group.a.b.hosts").is_none());
        assert!(deploy_key("group..hosts").is_none());
        assert_eq!(deploy_key("group.cloud.dir").map(|k| k.name), Some("dir"));
    }

    #[test]
    fn a_comment_after_a_value_is_part_of_it() {
        let p = said("app.name = a\napp.port = 8080   # where it listens\n");
        assert_eq!(p.len(), 1, "{p:?}");
        assert_eq!((p[0].0, p[0].1), (1, true));
        assert!(p[0].2.contains("part of the value"));
        // Reported where the `#` is.
        assert_eq!(deploy_problems("app.name = a\napp.port = 8080   # x\n")[0].col, "app.port = 8080   ".len() - 1);
        // A `#` inside a value without a space before it is the value's.
        assert_eq!(said("app.name = a#b\napp.port = 1\n"), vec![]);
    }

    #[test]
    fn a_line_without_equals_is_skipped_by_kernway_cli() {
        let p = said("app.name = a\napp.port: 8080\napp.port = 1\n");
        assert_eq!(p, vec![(1, true, "kernway-cli skips a line without `=`: write `key = value`".to_string())]);
    }

    #[test]
    fn keys_offered_are_those_not_set_and_each_groups() {
        let k = deploy_keys("app.name = a\ngroup.cloud.hosts = h\n");
        let names: Vec<&str> = k.iter().map(|(n, _)| n.as_str()).collect();
        assert!(!names.contains(&"app.name"));
        assert!(names.contains(&"app.port") && names.contains(&"build.docker-image"));
        assert!(!names.contains(&"group.cloud.hosts"));
        assert!(names.contains(&"group.cloud.identity") && names.contains(&"group.cloud.dir"));
        assert!(names.contains(&"group.<name>.hosts"));
        let keep = k.iter().find(|(n, _)| n == "app.keep").unwrap();
        assert!(keep.1.contains("default 5"), "{keep:?}");
    }

    fn app_keys() -> crate::kernway_keys::Keys {
        let mut k = crate::kernway_keys::Keys::default();
        crate::kernway_keys::scan_file(
            Path::new("/k/src/app.rs"),
            "/// `server.drain_timeout`: how long the old process may finish its requests.\nfn f(config: &Config) {\n    duration_from_config(&config, \"server.drain_timeout\");\n    config.get_or(\"server.port\", 8080u16);\n    config.with_prefix(\"logging.level.\");\n}\n",
            "kernway-server",
            &mut k,
        );
        k
    }

    #[test]
    fn an_app_config_key_no_code_reads_is_a_warning() {
        let k = app_keys();
        let p: Vec<(usize, bool, String)> = app_config_problems("server.port = 8080\nserver.drain_timout = 5s\nlogging.level.kernway_redis = debug\nstripe.key = x\nserver.port = 1 # one\n", &k)
            .into_iter()
            .map(|p| (p.line, p.warning, p.message))
            .collect();
        assert_eq!(p.len(), 3, "{p:?}");
        assert_eq!(p[0], (1, true, "no code of this app or of its Kernway crates reads `server.drain_timout` — did you mean `server.drain_timeout`?".to_string()));
        assert_eq!(p[1], (3, true, "no code of this app or of its Kernway crates reads `stripe.key`".to_string()));
        assert!(p[2].0 == 4 && p[2].2.contains("part of the value"));
        // Keys unknown (the crates could not be read): only the comment is said.
        assert_eq!(app_config_problems("stripe.key = x\n", &crate::kernway_keys::Keys::default()).len(), 0);
    }

    #[test]
    fn app_config_keys_show_default_env_crate_and_doc() {
        let k = app_keys();
        let offered = app_config_keys("server.port = 1\n", &k);
        assert_eq!(offered, vec![("server.drain_timeout".to_string(), "KW_SERVER__DRAIN_TIMEOUT · kernway-server · `server.drain_timeout`: how long the old process may finish its requests.".to_string())]);
        let all = app_config_keys("", &k);
        assert_eq!(all[1], ("server.port".to_string(), "default 8080 · KW_SERVER__PORT · kernway-server".to_string()));
        // A key with `-`: no variable can set it, and that is said.
        let mut k = app_keys();
        k.keys.push(crate::kernway_keys::ConfigKey { key: "server.access-log".into(), default: None, doc: String::new(), file: "/k/app.rs".into(), line: 0, krate: "kernway-server".into() });
        let dash = app_config_keys("", &k).into_iter().find(|(key, _)| key == "server.access-log").unwrap();
        assert_eq!(dash.1, "no KW_ variable (a key with `-`) · kernway-server");
    }

    #[test]
    fn the_app_and_its_groups_are_read() {
        let d = Deploy::parse(Path::new("/p/joy/deploy.properties"), "app.name = joypos\napp.port = 8080\ngroup.cloud.hosts = a\ngroup.cloud.dir = /x\ngroup.edge.hosts = b\n# group.old.hosts = c\n");
        assert_eq!(d.name, "joypos");
        assert_eq!(d.port, Some(8080));
        assert_eq!(d.base, Path::new("/p/joy"));
        assert_eq!(d.groups, vec!["cloud", "edge"]);
        assert_eq!((d.binary.as_str(), d.dir.as_path()), ("joypos", Path::new("/p/joy")));
        let d = Deploy::parse(Path::new("/p/deploy/deploy.properties"), "app.name = pos\napp.binary = pos-server\napp.dir = ../app\n");
        assert_eq!((d.binary.as_str(), d.dir.as_path()), ("pos-server", Path::new("/p/app")));
        assert_eq!(Deploy::parse(Path::new("/p/joy/deploy.properties"), "").name, "joy");
    }

    #[test]
    fn the_deploy_file_is_found_at_the_root_or_below() {
        let t = std::env::temp_dir().join(format!("kw-deploy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&t);
        std::fs::create_dir_all(t.join("target/x")).unwrap();
        std::fs::write(t.join("target/x/deploy.properties"), "").unwrap();
        assert_eq!(find_deploy(&t), None, "build output is not looked in");
        std::fs::create_dir_all(t.join("apps/pos")).unwrap();
        std::fs::write(t.join("apps/pos/deploy.properties"), "").unwrap();
        assert_eq!(find_deploy(&t), Some(t.join("apps/pos/deploy.properties")));
        std::fs::write(t.join("deploy.properties"), "").unwrap();
        assert_eq!(find_deploy(&t), Some(t.join("deploy.properties")));
        std::fs::remove_dir_all(&t).unwrap();
    }

    #[test]
    fn kernway_dev_lines_tell_how_the_server_is() {
        assert_eq!(dev_status("kernway dev: building joypos"), Some(DevStatus::Building));
        assert_eq!(dev_status("kernway dev: started pid 41 in 0.4s"), Some(DevStatus::Serving { pid: 41, note: "started in 0.4s".into() }));
        assert_eq!(dev_status("kernway dev: serving (pid 41, ready in 1.2s)"), Some(DevStatus::Serving { pid: 41, note: "ready in 1.2s".into() }));
        assert_eq!(dev_status("kernway dev: built in 3.1s, handing over"), Some(DevStatus::Building));
        assert_eq!(dev_status("kernway dev: handed over to pid 4242 in 3.7s"), Some(DevStatus::Serving { pid: 4242, note: "handed over in 3.7s".into() }));
        assert_eq!(dev_status("kernway dev: build failed; still serving the last build"), Some(DevStatus::BuildFailed));
        assert_eq!(dev_status("kernway: the first build failed; fix it and run `kernway dev` again"), None);
        assert_eq!(dev_status("kernway dev: the new build did not start (see above); pid 41 still serves"), Some(DevStatus::NotStarted { pid: Some(41) }));
        assert_eq!(dev_status("kernway dev: the server (pid 41) has stopped; save a file to start it again"), Some(DevStatus::Stopped));
        assert_eq!(dev_status("kernway dev: watching 3 package(s); Ctrl-C stops"), None);
        assert_eq!(dev_status("GET /health 200"), None);
        assert!(DevStatus::BuildFailed.failed() && !DevStatus::Building.failed());
        // Several lines at once: the last one says how it is now.
        let lines: Vec<String> = ["kernway dev: built in 3.1s, handing over", "kernway dev: handed over to pid 9 in 3.7s", "GET / 200"].map(String::from).to_vec();
        assert_eq!(last_status(&lines), Some(DevStatus::Serving { pid: 9, note: "handed over in 3.7s".into() }));
        assert_eq!(last_status(&lines[2..]), None);
        assert_eq!(DevStatus::Serving { pid: 7, note: "handed over in 3.7s".into() }.text(), "serving (pid 7, handed over in 3.7s)");
    }
}
