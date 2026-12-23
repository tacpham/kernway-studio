//! The project's `.kernway/` folder — kernway's equivalent of IntelliJ's `.idea/`.
//!
//! ```text
//! <project>/.kernway/
//!   launch.json      run/debug configurations          shared (commit it)
//!   project.json     how the project loads (build tool,  shared (commit it)
//!                    modules, Docker), probe packs
//!   secrets.json     sensitive settings, encrypted with  shared (commit it)
//!                    the master password (crate::vault)
//!   workspace.json   your state: breakpoints, open     personal (git-ignored)
//!                    files, selected configuration
//!   agent.json       the agent chat's agent, model,    personal (git-ignored)
//!                    effort and mode, chosen again
//!                    when the project opens
//!   logs/*.jsonl     captured events (SQL, HTTP…)      personal (git-ignored)
//!   index/code.db    code index: symbols, uses, search  rebuilt from the code (git-ignored)
//!   .gitignore       written by kernway for the two personal entries
//! ```
//!
//! *Formats:* settings are pretty-printed **JSON** (hand-editable, readable
//! diffs); event logs are **JSONL** — one JSON object per line, appended as
//! they happen, streamable however large they grow.
//!
//! *Sharing a file between subsystems:* each subsystem owns top-level keys
//! (`breakpoints`, `openFiles`, `probes`…) and writes only those with
//! [`ProjectDir::set_key`], so nobody overwrites anybody else's data. Writes
//! are atomic (temp file + rename): a crash never leaves half a file.
//!
//! Application-wide preferences (theme, font size) stay in the OS config
//! directory ([`crate::settings`]), like IntelliJ's application-level options.

use serde_json::{Map, Value as J, json};
use std::path::{Path, PathBuf};

/// `p` canonicalized, but without Windows' `\\?\` verbatim prefix on a plain
/// drive path (`\\?\C:\x` → `C:\x`) — so a project root is shown in the title
/// bar and project menu, stored in the recent list, and compared with
/// `starts_with`, the way the person typed it rather than as an extended-length
/// path. A verbatim path that truly needs the prefix (a UNC share, an
/// over-long path) is left as is, and off Windows this only canonicalizes.
/// Falls back to `p` unchanged when it cannot be canonicalized yet (the path
/// does not exist) — the same tolerance the old `canonicalize().unwrap_or(p)`
/// had. Use it, not a bare `canonicalize`, wherever a project root or a path
/// compared against one is resolved, so the roots stay in one form.
pub fn real(p: &Path) -> PathBuf {
    let canon = p.canonicalize();
    strip_verbatim(canon.as_deref().unwrap_or(p))
}

#[cfg(windows)]
fn strip_verbatim(p: &Path) -> PathBuf {
    use std::path::{Component, Prefix};
    let mut comps = p.components();
    if let Some(Component::Prefix(pre)) = comps.next() {
        if let Prefix::VerbatimDisk(drive) = pre.kind() {
            // Rebuild "C:\rest" from "\\?\C:\rest" component by component, so a
            // non-UTF-8 name in the path survives intact.
            let mut out = PathBuf::from(format!("{}:\\", drive as char));
            for c in comps {
                if !matches!(c, Component::RootDir) {
                    out.push(c.as_os_str());
                }
            }
            return out;
        }
    }
    p.to_path_buf()
}

#[cfg(not(windows))]
fn strip_verbatim(p: &Path) -> PathBuf {
    p.to_path_buf()
}

pub const DIR: &str = ".kernway";
pub const LAUNCH: &str = "launch.json";
pub const PROJECT: &str = "project.json";
/// The former name of [`PROJECT`]; renamed on open ([`ProjectDir::migrate`]).
const OLD_PROJECT: &str = "settings.json";
pub const WORKSPACE: &str = "workspace.json";
/// The agent chat's choice in this project (agent, model, effort, mode).
pub const AGENT: &str = "agent.json";
pub const LOGS: &str = "logs";

const GITIGNORE: &str = "# Written by kernway: personal state, captured logs, agent chats, coverage data and passwords stay out of Git.\nworkspace.json\nagent.json\nlogs/\nagent/\ncoverage/\nindex/\nconnections.private.json\n";

#[derive(Clone, Debug)]
pub struct ProjectDir {
    /// The project (workspace) root.
    pub root: PathBuf,
}

impl ProjectDir {
    pub fn new(root: &Path) -> Self {
        Self { root: root.to_path_buf() }
    }

    pub fn dir(&self) -> PathBuf {
        self.root.join(DIR)
    }

    pub fn file(&self, name: &str) -> PathBuf {
        self.dir().join(name)
    }

    /// Create `.kernway/` (and its `.gitignore`) on first write only, so just
    /// opening a folder never adds files to it.
    pub fn ensure(&self) -> std::io::Result<PathBuf> {
        let d = self.dir();
        std::fs::create_dir_all(&d)?;
        self.migrate();
        // Write the .gitignore, or add entries a newer kernway needs (e.g. the
        // private passwords file) to an existing one — never leave secrets committable.
        let gi = d.join(".gitignore");
        let current = std::fs::read_to_string(&gi).unwrap_or_default();
        let missing: Vec<&str> = GITIGNORE.lines().filter(|l| !l.starts_with('#') && !l.is_empty() && !current.lines().any(|c| c.trim() == *l)).collect();
        if current.is_empty() {
            std::fs::write(gi, GITIGNORE)?;
        } else if !missing.is_empty() {
            let sep = if current.ends_with('\n') { "" } else { "\n" };
            std::fs::write(gi, format!("{current}{sep}{}\n", missing.join("\n")))?;
        }
        Ok(d)
    }

    /// Rename files written by older kernway versions to today's names.
    pub fn migrate(&self) {
        let (old, new) = (self.file(OLD_PROJECT), self.file(PROJECT));
        if old.is_file() && !new.exists() {
            let _ = std::fs::rename(old, new);
        }
    }

    pub fn read(&self, name: &str) -> Option<J> {
        let text = std::fs::read_to_string(self.file(name)).ok()?;
        serde_json::from_str(&crate::dap::config::strip_jsonc(&text)).ok()
    }

    /// Value of one top-level key of a settings file.
    pub fn get_key(&self, name: &str, key: &str) -> Option<J> {
        self.read(name)?.get(key).cloned()
    }

    /// Replace one top-level key, keeping the rest of the file (`J::Null` removes it).
    pub fn set_key(&self, name: &str, key: &str, value: J) -> std::io::Result<()> {
        let mut doc = match self.read(name) {
            Some(J::Object(m)) => m,
            _ => Map::new(),
        };
        if value.is_null() {
            doc.remove(key);
        } else {
            doc.insert(key.to_string(), value);
        }
        self.write(name, &J::Object(doc))
    }

    /// Atomic pretty-printed write.
    pub fn write(&self, name: &str, v: &J) -> std::io::Result<()> {
        let d = self.ensure()?;
        let tmp = d.join(format!(".{name}.tmp"));
        std::fs::write(&tmp, serde_json::to_string_pretty(v).unwrap_or_default() + "\n")?;
        std::fs::rename(tmp, d.join(name))
    }

    /// `.kernway/logs/`, created on demand.
    pub fn logs_dir(&self) -> std::io::Result<PathBuf> {
        let d = self.ensure()?.join(LOGS);
        std::fs::create_dir_all(&d)?;
        Ok(d)
    }

    /// Path of a file relative to the project, with `/` separators (portable in shared files).
    pub fn rel(&self, p: &Path) -> Option<String> {
        Some(p.strip_prefix(&self.root).ok()?.to_string_lossy().replace('\\', "/"))
    }
}

/// Append-only JSONL writer for event streams.
pub struct JsonlLog {
    file: std::io::BufWriter<std::fs::File>,
    pub path: PathBuf,
}

impl JsonlLog {
    pub fn create(dir: &Path, stem: &str) -> std::io::Result<Self> {
        let safe: String = stem.chars().map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
        let ts = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let path = dir.join(format!("{safe}-{ts}.jsonl"));
        let file = std::fs::OpenOptions::new().create(true).append(true).open(&path)?;
        Ok(Self { file: std::io::BufWriter::new(file), path })
    }

    pub fn append(&mut self, v: &J) {
        use std::io::Write;
        let _ = writeln!(self.file, "{v}");
        let _ = self.file.flush();
    }
}

/// Defaults written into a new `project.json` (documents what can be set).
/// The agent chat's own permission asks (Claude Code's Bash, Write…) the
/// person said not to ask about again in this project ("Don't ask again" on
/// the card), kept in the personal workspace.json. kernway's own actions go
/// by [`AGENT_ACTIONS`] instead.
pub const AGENT_ALLOWED: &str = "agentAllowed";

/// Agents' run actions (debug, run, push…) allowed in this project: kernway
/// asks "Allow agent action?" the first time only; once allowed, later ones
/// run without asking. Personal (workspace.json), per project.
pub const AGENT_ACTIONS: &str = "agentActionsAllowed";

pub fn agent_actions_allowed(root: &Path) -> bool {
    let of = |root: &Path| ProjectDir::new(root).get_key(WORKSPACE, AGENT_ACTIONS).and_then(|v| v.as_bool());
    of(root).or_else(|| main_checkout(root).and_then(|m| of(&m))).unwrap_or(false)
}

/// The project a git worktree belongs to: what the person allowed there holds
/// in its worktrees, which have no config of their own. Only when that
/// repository names this worktree itself, in its own `.git/worktrees` — what
/// a folder writes about itself (its `.git` file, and any place that file
/// names) proves nothing.
fn main_checkout(root: &Path) -> Option<std::path::PathBuf> {
    let w = crate::git::linked_worktree(root)?;
    let back = std::fs::read_to_string(w.git_dir.join("gitdir")).ok()?;
    if w.git_dir.parent()?.canonicalize().ok()? != w.main.join(".git").join("worktrees").canonicalize().ok()? {
        return None;
    }
    let same = |a: &Path, b: &Path| matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b);
    same(Path::new(back.trim()), &w.top.join(".git")).then_some(w.main)
}

pub fn set_agent_actions_allowed(root: &Path, on: bool) -> std::io::Result<()> {
    // "Ask again" in a worktree is said outright: with no answer of its own
    // the project's "allowed" would hold there.
    let off = if main_checkout(root).is_some() { J::Bool(false) } else { J::Null };
    ProjectDir::new(root).set_key(WORKSPACE, AGENT_ACTIONS, if on { J::Bool(true) } else { off })
}

/// The agent chat's last choice in this project (`.kernway/agent.json`).
pub fn agent_choice(root: &Path) -> Option<J> {
    ProjectDir::new(root).read(AGENT)
}

/// Keep the agent chat's choice (agent, model, effort, mode) for this project.
pub fn set_agent_choice(root: &Path, choice: &J) -> std::io::Result<()> {
    let p = ProjectDir::new(root);
    for (k, v) in choice.as_object().into_iter().flatten() {
        p.set_key(AGENT, k, v.clone())?;
    }
    Ok(())
}

/// `mcp__kernway__debug_start` → `debug_start`: one name per action.
pub fn agent_action(tool: &str) -> &str {
    tool.strip_prefix("mcp__kernway__").unwrap_or(tool)
}

pub fn agent_allowed(root: &Path) -> Vec<String> {
    ProjectDir::new(root).get_key(WORKSPACE, AGENT_ALLOWED).and_then(|v| v.as_array().map(|a| a.iter().filter_map(|t| t.as_str().map(String::from)).collect())).unwrap_or_default()
}

pub fn agent_is_allowed(root: &Path, tool: &str) -> bool {
    agent_allowed(root).iter().any(|t| t == agent_action(tool))
}

/// Add (`allow`) or take back one action; an empty list removes the key.
pub fn set_agent_allowed(root: &Path, tool: &str, allow: bool) -> std::io::Result<()> {
    let mut v = agent_allowed(root);
    let t = agent_action(tool).to_string();
    v.retain(|x| *x != t);
    if allow {
        v.push(t);
        v.sort();
    }
    let value = if v.is_empty() { J::Null } else { J::from(v) };
    ProjectDir::new(root).set_key(WORKSPACE, AGENT_ALLOWED, value)
}

pub fn default_settings() -> J {
    json!({ "probes": crate::probes::builtin_packs() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_merged_and_gitignore_written() {
        let root = std::env::temp_dir().join(format!("kw-ws-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let p = ProjectDir::new(&root);
        assert!(!p.dir().exists(), "nothing is created by just looking");
        p.set_key(WORKSPACE, "breakpoints", json!([1, 2])).unwrap();
        p.set_key(WORKSPACE, "openFiles", json!(["a.java"])).unwrap();
        assert_eq!(p.get_key(WORKSPACE, "breakpoints"), Some(json!([1, 2])), "other keys survive");
        p.set_key(WORKSPACE, "openFiles", J::Null).unwrap();
        assert!(p.get_key(WORKSPACE, "openFiles").is_none());
        assert!(std::fs::read_to_string(p.file(".gitignore")).unwrap().contains("workspace.json"));
        // An old .gitignore gets the entries it lacks.
        std::fs::write(p.file(".gitignore"), "workspace.json\nlogs/\n").unwrap();
        p.ensure().unwrap();
        let gi = std::fs::read_to_string(p.file(".gitignore")).unwrap();
        assert!(gi.contains("connections.private.json") && gi.matches("workspace.json").count() == 1, "{gi}");
        let mut log = JsonlLog::create(&p.logs_dir().unwrap(), "Spring Boot: shop").unwrap();
        log.append(&json!({ "kind": "sql" }));
        log.append(&json!({ "kind": "http" }));
        let text = std::fs::read_to_string(&log.path).unwrap();
        assert_eq!(text.lines().count(), 2);
        assert!(log.path.file_name().unwrap().to_string_lossy().starts_with("Spring_Boot__shop-"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn old_settings_file_is_renamed() {
        let root = std::env::temp_dir().join(format!("kw-ws-mig-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join(DIR)).unwrap();
        std::fs::write(root.join(DIR).join("settings.json"), r#"{"probes": []}"#).unwrap();
        let p = ProjectDir::new(&root);
        p.migrate();
        assert!(p.file(PROJECT).is_file() && !p.file("settings.json").exists());
        assert_eq!(p.get_key(PROJECT, "probes"), Some(serde_json::json!([])));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Purpose: a project allowed once is not asked again in its worktrees.
    /// Input: a repository allowed in its workspace.json with a real worktree;
    /// a folder whose own `.git` file claims to be one. Expected: the worktree
    /// allowed, its own later "no" kept, the claiming folder not allowed.
    #[test]
    fn a_worktree_has_its_projects_permission() {
        use super::*;
        let t = std::env::temp_dir().join(format!("kernway-wt-allow-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&t);
        let (main, wt, fake) = (t.join("main"), t.join("wt"), t.join("fake"));
        std::fs::create_dir_all(&main).unwrap();
        std::fs::create_dir_all(&fake).unwrap();
        let git = |args: &[&str]| assert!(std::process::Command::new("git").arg("-C").arg(&main).args(args).output().unwrap().status.success(), "{args:?}");
        git(&["init", "-q"]);
        git(&["-c", "user.name=t", "-c", "user.email=t@example.invalid", "commit", "-q", "--allow-empty", "-m", "one"]);
        git(&["worktree", "add", "-q", "-b", "side", wt.to_str().unwrap()]);
        assert!(!agent_actions_allowed(&wt), "nothing allowed yet");
        set_agent_actions_allowed(&main, true).unwrap();
        assert!(agent_actions_allowed(&main) && agent_actions_allowed(&wt));
        std::fs::copy(wt.join(".git"), fake.join(".git")).unwrap();
        assert!(!agent_actions_allowed(&fake), "a copied .git file is not the worktree");
        // A folder that writes both sides of the link itself.
        let own = fake.join("g/worktrees/x");
        std::fs::create_dir_all(&own).unwrap();
        std::fs::write(fake.join(".git"), "gitdir: g/worktrees/x\n").unwrap();
        std::fs::write(own.join("gitdir"), format!("{}\n", fake.join(".git").display())).unwrap();
        std::fs::write(own.join("commondir"), format!("{}\n", main.join(".git").display())).unwrap();
        assert!(!agent_actions_allowed(&fake), "the repository does not name it");
        set_agent_actions_allowed(&wt, false).unwrap();
        assert!(!agent_actions_allowed(&wt), "asked again in the worktree, though its project is allowed");
        assert!(agent_actions_allowed(&main));
        let _ = std::fs::remove_dir_all(&t);
    }

}
