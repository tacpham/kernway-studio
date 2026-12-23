//! The git module: Git in kernway studio, as in IntelliJ.
//!
//! * **Commit** tool window (left, ⌘0 / Alt+0): branch and its menu, Update
//!   Project (⌘T), Push (⇧⌘K), Stash, the changes to tick, Rollback (⌥⌘Z),
//!   conflicts to resolve, the message and Commit (⌘K) — `commit.rs`;
//! * **Git** tool window (bottom): the history of a file, a folder or some
//!   lines, with each commit's change; the **annotate** column in the editor
//!   (git blame, refreshed as you type) — `history.rs`; its **Worktrees**
//!   tab: every worktree of the repository, Open / Compare / Remove / Prune
//!   — `worktrees.rs` (docs/WORKTREES.md W2);
//! * a **Git** menu, and Git items on the Project tree's, the tabs' and the
//!   editor's right-click menus;
//! * MCP: `git_state`, `git_status`, `git_commit`, `git_push`, `git_pull`,
//!   `git_branch`, `git_history`, `git_blame`, `git_show`, and the tools the
//!   menus run.
//!
//! The git plumbing is the core's libraries `src/git.rs` (history, blame)
//! and `src/vcs.rs` (status, commit, branches, conflicts). Before an action
//! rewrites files, what is not committed goes to Local History.

mod commit;
mod history;
mod worktrees;

use crate::chrome::Icon;
use crate::git;
use crate::module::{Command, ContextAt, Decor, Glyph, Host, McpReply, McpTool, Menu, Module, Risk, Side, TabId, ToolWindow};
use eframe::egui;
use serde_json::{Value as J, json};
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

const ID: &str = "git";
/// The history window (bottom).
const HISTORY_WINDOW: &str = "git";
/// The Commit window (left).
const COMMIT_WINDOW: &str = "git-commit";

/// A worktree tool's answer, and the worktree whose Remove dialog it opens.
type WtAnswer = Result<(J, Option<crate::vcs::Worktree>), String>;

#[derive(Default)]
pub struct Git {
    h: history::HistoryView,
    c: commit::CommitUi,
    /// The Git window's Worktrees tab (and which tab is on).
    w: worktrees::WorktreesView,
    /// The Commit window is open (as of the last frame).
    commit_shown: bool,
    /// Folder → inside a Git work tree (asked once: menus are drawn every frame).
    in_repo: RefCell<HashMap<PathBuf, bool>>,
    /// An agent's Git action waits for its outcome.
    waiting: Option<u64>,
    /// A worktree tool's answer, computed off the UI thread: (token, its channel).
    wt_waiting: Option<(u64, std::sync::mpsc::Receiver<WtAnswer>)>,
    next: u64,
    /// The open project's folder: Push / Update Project need it under Git.
    project: Option<PathBuf>,
}

fn obj(props: J, required: &[&str]) -> J {
    json!({ "type": "object", "properties": props, "required": required })
}

fn tool(name: &'static str, risk: Risk, description: &'static str, params: J) -> McpTool {
    McpTool { screen: false, name, group: "git", risk, description, params }
}

/// A path an agent gave: absolute, or in the project; it must exist.
fn existing(host: &dyn Host, p: &str) -> Result<PathBuf, String> {
    let path = PathBuf::from(p);
    let path = if path.is_absolute() { path } else { host.project_root().map(|r| r.join(&path)).unwrap_or(path) };
    if path.exists() { Ok(path) } else { Err(format!("no file {}", path.display())) }
}

impl Git {
    /// Whether `p` is inside a Git work tree (cached per folder).
    fn tracked(&self, p: &Path) -> bool {
        let dir = if p.is_dir() { p.to_path_buf() } else { p.parent().map(Path::to_path_buf).unwrap_or_default() };
        *self.in_repo.borrow_mut().entry(dir.clone()).or_insert_with(|| git::root(&dir).is_some())
    }

    /// The Git items of a file's right-click menu (tree, tab: in a Git submenu).
    fn file_items(&self, path: &Path, is_dir: bool, submenu: bool) -> Vec<Command> {
        if !self.tracked(path) {
            return vec![];
        }
        let item = |c: Command| if submenu { c.submenu("Git") } else { c };
        let mut v = vec![item(Command::new("git_history_window", json!({ "path": path }), if is_dir { "Show History of Folder" } else { "Show History" }).icon(Icon::Glyph(Glyph::History)))];
        if !is_dir {
            let label = if self.h.blame.contains_key(path) { "Close Annotations" } else { "Annotate with Git Blame" };
            v.push(item(Command::new("git_annotate", json!({ "path": path }), label).icon(Icon::Glyph(Glyph::Git))));
        }
        v
    }

    /// Start an agent's Git action; the answer comes with `mcp_wait`.
    fn later(&mut self, host: &mut dyn Host, name: &str, timeout: u64, f: impl FnOnce(&Path) -> Result<String, String> + Send + 'static) -> McpReply {
        match self.tool_job(host, name, f) {
            Ok(()) => {
                self.next += 1;
                self.waiting = Some(self.next);
                McpReply::Later { token: self.next, timeout: Duration::from_millis(timeout) }
            }
            Err(e) => McpReply::Done(Err(e)),
        }
    }

    fn branch_tool(&mut self, a: &J, host: &mut dyn Host) -> McpReply {
        let ms = |d: u64| a["timeout_ms"].as_u64().unwrap_or(d);
        let repo = match self.repo_for_tool(host) {
            Ok(r) => r,
            Err(e) => return McpReply::Done(Err(e)),
        };
        let name = a["name"].as_str().unwrap_or("").to_string();
        if a["action"].as_str() != Some("list") && name.is_empty() {
            return McpReply::Done(Err("`name` is needed".into()));
        }
        match a["action"].as_str().unwrap_or("") {
            "list" => McpReply::Done(crate::vcs::branches(&repo).map(|v| {
                json!({ "branches": v.into_iter().map(|b| json!({ "name": b.name, "remote": b.remote, "current": b.current, "upstream": b.upstream, "track": b.track, "subject": b.subject })).collect::<Vec<_>>() })
            })),
            "checkout" => {
                let remote = a["remote"].as_bool().unwrap_or(false);
                self.later(host, "Checkout", ms(60_000), move |r| crate::vcs::checkout(r, &name, remote).map(|_| format!("on {name}")))
            }
            "create" => self.later(host, "New Branch", ms(60_000), move |r| crate::vcs::new_branch(r, &name).map(|_| format!("on {name}"))),
            "delete" => self.later(host, "Delete Branch", ms(60_000), move |r| crate::vcs::delete_branch(r, &name, false).map(|_| format!("deleted {name}"))),
            action @ ("merge" | "rebase") => {
                let merge = action == "merge";
                self.later(host, if merge { "Merge" } else { "Rebase" }, ms(120_000), move |r| {
                    let c = if merge { crate::vcs::merge(r, &name)? } else { crate::vcs::rebase(r, &name)? };
                    Ok(if c.is_empty() { "done".into() } else { format!("conflicts in: {}", c.join(", ")) })
                })
            }
            other => McpReply::Done(Err(format!("unknown action {other:?}: list, checkout, create, delete, merge, rebase"))),
        }
    }

    fn history_tool(&mut self, a: &J, host: &mut dyn Host) -> Result<J, String> {
        let line = |k: &str| a[k].as_u64().map(|v| v.max(1) as u32);
        let p = existing(host, a["path"].as_str().ok_or("`path` is needed")?)?;
        let limit = a["limit"].as_u64().unwrap_or(50).clamp(1, 2000) as usize;
        let range = match (line("from_line"), line("to_line")) {
            (Some(f), t) => Some((f, t.unwrap_or(f).max(f))),
            (None, Some(t)) => Some((t, t)),
            _ => None,
        };
        let commits = match range {
            Some((f, t)) => git::line_log(&p, f, t, limit)?,
            None => git::file_log(&p, limit)?,
        };
        if a["show"].as_bool() == Some(true) {
            self.show_history(&p, range, host);
        }
        let list: Vec<J> = commits
            .iter()
            .map(|c| {
                let mut v = json!({ "hash": c.hash, "short": c.short, "author": c.author, "email": c.email, "date": c.date, "subject": c.subject, "path": c.path });
                if range.is_some() {
                    v["patch"] = json!(c.patch);
                }
                v
            })
            .collect();
        Ok(json!({ "path": p, "lines": range.map(|(f, t)| json!([f, t])), "commits": list }))
    }

    fn blame_tool(&mut self, a: &J, host: &mut dyn Host) -> Result<J, String> {
        let line = |k: &str| a[k].as_u64().map(|v| v.max(1) as u32);
        let p = existing(host, a["path"].as_str().ok_or("`path` is needed")?)?;
        // The editor's text when the file is open (unsaved lines: not committed).
        let text = self.h.blame.get(&p).and_then(|(tab, _, _)| host.tab_text(*tab)).or_else(|| host.file_text(&p));
        let lines = git::blame(&p, text.as_deref())?;
        let (f, t) = (line("from_line").unwrap_or(1), line("to_line").unwrap_or(u32::MAX));
        if a["show"].as_bool() == Some(true) && !self.h.blame.contains_key(&p) {
            self.toggle_annotate(&p, host);
        }
        let out: Vec<J> = lines
            .iter()
            .filter(|l| l.line >= f && l.line <= t)
            .map(|l| json!({ "line": l.line, "hash": if l.uncommitted { "" } else { l.hash.as_str() }, "author": l.author, "time": l.time, "summary": l.summary, "uncommitted": l.uncommitted }))
            .collect();
        Ok(json!({ "path": p, "lines": out }))
    }

    /// The Git window: Log (history) and Worktrees tabs.
    fn git_window(&mut self, ui: &mut egui::Ui, host: &mut dyn Host) {
        use worktrees::GitTab;
        ui.horizontal(|ui| {
            for (t, label) in [(GitTab::Log, "Log"), (GitTab::Worktrees, "Worktrees")] {
                if ui.selectable_label(self.w.tab == t, label).clicked() && self.w.tab != t {
                    self.w.tab = t;
                    if t == GitTab::Worktrees {
                        self.worktrees_load(host);
                    }
                }
            }
        });
        match self.w.tab {
            GitTab::Log => self.history_window(ui, host),
            GitTab::Worktrees => self.worktrees_window(ui, host),
        }
    }

    /// A worktree tool's git runs on a worker; its answer comes with `mcp_wait`.
    fn wt_later(&mut self, host: &dyn Host, f: impl FnOnce(&Path) -> WtAnswer + Send + 'static) -> McpReply {
        let Some(project) = host.project_root().or_else(|| self.project.clone()) else { return McpReply::Done(Err("no project open".into())) };
        let (tx, rx) = std::sync::mpsc::channel();
        let ctx = host.ctx().clone();
        std::thread::spawn(move || {
            let _ = tx.send(f(&project));
            ctx.request_repaint();
        });
        self.next += 1;
        self.wt_waiting = Some((self.next, rx));
        McpReply::Later { token: self.next, timeout: Duration::from_millis(120_000) }
    }

    fn worktrees_tool(&mut self, a: &J, host: &mut dyn Host) -> McpReply {
        let compare = match a["compare"].as_str().map(|p| existing(host, p)).transpose() {
            Ok(c) => c,
            Err(e) => return McpReply::Done(Err(e)),
        };
        if a["show"].as_bool() == Some(true) {
            self.w.tab = worktrees::GitTab::Worktrees;
            self.worktrees_load(host);
            host.show_tool_window(HISTORY_WINDOW);
        }
        self.wt_later(host, move |project| {
            let (repo, _, list) = worktrees::read_list(project);
            let list = list?;
            let base = crate::vcs::main_branch(&list).map(str::to_string);
            let mut out = json!({ "repository": repo, "main_branch": base, "worktrees": list.iter().map(worktrees::worktree_json).collect::<Vec<_>>() });
            if let Some(path) = compare {
                let b = base.ok_or("the main checkout is not on a branch: nothing to compare with")?;
                out["compare"] = json!({ "path": path, "with": b, "diff": &*worktrees::cap_diff(crate::vcs::compare_with(&path, &b)?) });
            }
            Ok((out, None))
        })
    }

    fn worktree_remove_ask(&mut self, a: &J, host: &mut dyn Host) -> McpReply {
        let Some(p) = a["path"].as_str().map(str::to_string) else { return McpReply::Done(Err("`path` is needed".into())) };
        self.wt_later(host, move |project| {
            let (repo, here, list) = worktrees::read_list(project);
            let list = list?;
            let path = PathBuf::from(&p);
            let canon = |x: &Path| x.canonicalize().unwrap_or_else(|_| x.to_path_buf());
            let w = list.iter().find(|w| canon(&w.path) == canon(&path)).ok_or_else(|| format!("{p} is not a worktree of {}", repo.unwrap_or_default().display()))?.clone();
            if let Some(why) = worktrees::remove_refusal(&w, here.as_ref() == Some(&w.path)) {
                return Err(why);
            }
            Ok((json!({ "shown": "Remove Worktree", "path": path, "ignored": w.ignored }), Some(w)))
        })
    }

    fn show_tool(&self, a: &J, host: &dyn Host) -> Result<J, String> {
        let rev = a["rev"].as_str().ok_or("`rev` is needed")?;
        let path = a["path"].as_str().map(|p| existing(host, p)).transpose()?;
        let base = path.clone().or_else(|| host.project_root()).ok_or("give `path` (no project open)")?;
        let repo = git::root(&base).ok_or("not in a Git repository")?;
        if a["content"].as_bool() == Some(true) {
            let p = path.ok_or("content needs `path`")?;
            let text = git::show(&repo, rev, &git::relative(&repo, &p))?;
            return Ok(json!({ "rev": rev, "path": p, "content": text }));
        }
        let head = git::commit_details(&repo, rev)?;
        let filter = path.as_ref().map(|p| git::relative(&repo, p)).unwrap_or_else(|| ".".into());
        let patch = git::commit_diff(&repo, rev, &filter)?;
        Ok(json!({ "rev": rev, "commit": head, "patch": patch }))
    }
}

impl Module for Git {
    /// Another project: nothing of the one left (its repository, its changes,
    /// its history) stays in the Commit and Git windows.
    fn on_event(&mut self, event: &crate::module::Event, _host: &mut dyn Host) {
        if let crate::module::Event::ProjectOpened(root) = event {
            self.project = Some(root.clone());
            self.c = commit::CommitUi::default();
            self.h = history::HistoryView::default();
            self.w = worktrees::WorktreesView::default();
            self.in_repo.borrow_mut().clear();
            self.waiting = None;
            self.wt_waiting = None;
        }
    }

    fn id(&self) -> &'static str {
        ID
    }

    fn description(&self) -> &'static str {
        "Git: the Commit window (changes, branches, push, pull, stash, conflicts), file / folder / line history, annotate (blame) in the editor."
    }

    fn commands(&self) -> Vec<Command> {
        let k = commit::keys();
        let git = |c: Command, i: usize| c.keys(k[i].0, k[i].1).menu(Menu::Own("Git"));
        // Push / Update Project need a repository: greyed out without one
        // (they did nothing). Commit… still opens, offering Create Git Repository.
        let repo = self.project.as_deref().is_some_and(|r| self.tracked(r));
        let mut v = vec![
            git(Command::new("git_commit_window", json!({ "focus_message": true }), "Commit…").icon(Icon::Glyph(Glyph::Git)), 0),
            git(Command::new("git_push_dialog", json!({}), "Push…").icon(Icon::ArrowUp), 1).enabled(repo),
            git(Command::new("git_pull", json!({}), "Update Project").icon(Icon::ArrowDown), 2).enabled(repo),
            git(Command::new("git_commit_window", json!({}), "Commit Tool Window"), 4),
        ];
        // ⌥⌘Z is the Commit window's (elsewhere it is the editor's).
        if self.commit_shown {
            v.push(git(Command::new("git_rollback_dialog", json!({}), "Rollback…"), 3));
        }
        v
    }

    fn context_menu(&self, at: &ContextAt, host: &dyn Host) -> Vec<Command> {
        match at {
            ContextAt::File { path, is_dir } => self.file_items(path, *is_dir, true),
            ContextAt::Tab(tab) => host.tab_path(*tab).map(|p| self.file_items(&p, false, true)).unwrap_or_default(),
            ContextAt::Editor { tab, .. } => {
                let Some(p) = host.tab_path(*tab) else { return vec![] };
                let mut v = self.file_items(&p, false, false);
                if !v.is_empty()
                    && let Some((a, b)) = host.tab_lines(*tab)
                {
                    let what = if a == b { "Show History for Line" } else { "Show History for Selection" };
                    v.push(Command::new("git_history_window", json!({ "path": p, "from_line": a + 1, "to_line": b + 1 }), what).icon(Icon::Glyph(Glyph::History)));
                }
                v
            }
        }
    }

    fn decorations(&mut self, tab: TabId, host: &mut dyn Host) -> Decor {
        let Some(p) = host.tab_path(tab) else { return Decor::default() };
        Decor { annotations: self.annotations(&p), ..Default::default() }
    }

    fn annotation_clicked(&mut self, tab: TabId, line: usize, host: &mut dyn Host) {
        if host.tab_path(tab).is_some_and(|p| self.h.blame.contains_key(&p)) {
            self.show_line_commit(tab, line, host);
        }
    }

    fn tool_windows(&self) -> Vec<ToolWindow> {
        let k = commit::keys()[4];
        vec![
            ToolWindow { id: COMMIT_WINDOW, side: Side::Left, icon: Icon::Glyph(Glyph::Git), tip: format!("Commit — changes, branches, push  {}", crate::module::key_text(k.0, k.1)), order: 40 },
            ToolWindow { id: HISTORY_WINDOW, side: Side::Bottom, icon: Icon::History, tip: "Git — history, annotate, worktrees".into(), order: 30 },
        ]
    }

    fn tool_window_ui(&mut self, id: &str, ui: &mut egui::Ui, host: &mut dyn Host) {
        if id == COMMIT_WINDOW {
            self.commit_window(ui, host);
        } else {
            self.git_window(ui, host);
        }
    }

    fn tool_window_opened(&mut self, id: &str, host: &mut dyn Host) {
        if id == COMMIT_WINDOW && !self.commit_shown {
            // Opened by its stripe icon: read the repository (or say why it cannot).
            self.commit_open(host, false);
        }
    }

    fn mcp_tools(&self) -> Vec<McpTool> {
        let timeout = json!({ "type": "integer" });
        vec![
            tool("git_state", Risk::Read, "The git module: the Commit window (open, repository, branch, the changes listed and ticked, the message, a Git action running, the last action's outcome) and the Git history window (what it shows, the commits listed).", obj(json!({}), &[])),
            tool("git_status", Risk::Read, "The project's Git status: branch, upstream, ahead / behind, merge or rebase in progress, and the changed files (M modified, A added, D deleted, R renamed, U untracked, C conflicted).", obj(json!({}), &[])),
            tool("git_commit", Risk::Edit, "Commit, as the Commit window does: `files` (relative paths; default: every changed tracked file, not untracked ones), `message`, `amend`. Saves open files first.",
                obj(json!({ "message": { "type": "string" }, "files": { "type": "array", "items": { "type": "string" } }, "amend": { "type": "boolean" }, "timeout_ms": timeout }), &["message"])),
            tool("git_push", Risk::Run, "Push the current branch (no upstream yet: to origin, and set it). force=true is --force-with-lease.", obj(json!({ "force": { "type": "boolean" }, "timeout_ms": timeout }), &[])),
            tool("git_pull", Risk::Run, "Update Project: pull the current branch's upstream (open files saved first; what is not committed goes to Local History).", obj(json!({ "timeout_ms": timeout }), &[])),
            tool("git_branch", Risk::Edit, "Branches: action list | checkout | create | delete | merge (into the current one) | rebase (the current one onto it); `name`; `remote`=true checks a remote branch out tracking it.",
                obj(json!({ "action": { "type": "string" }, "name": { "type": "string" }, "remote": { "type": "boolean" }, "timeout_ms": timeout }), &["action"])),
            tool("git_history", Risk::Read, "Commits that changed a file (renames followed) or a folder, newest first — or, with from_line/to_line (1-based), only the commits that changed those lines, each with the patch of those lines (git log -L). show=true also opens the Git window on it.",
                obj(json!({ "path": { "type": "string" }, "from_line": { "type": "integer" }, "to_line": { "type": "integer" }, "limit": { "type": "integer", "description": "default 50" }, "show": { "type": "boolean" } }), &["path"])),
            tool("git_blame", Risk::Read, "Who last changed each line of a file and in which commit (git blame on the editor's text, so unsaved lines show as not committed). Optional from_line/to_line. show=true turns the annotate column on in the editor.",
                obj(json!({ "path": { "type": "string" }, "from_line": { "type": "integer" }, "to_line": { "type": "integer" }, "show": { "type": "boolean" } }), &["path"])),
            tool("git_show", Risk::Read, "One commit: its message and stats and the change of `path` in it (or of every file without path); with content=true, the whole file as it was in that commit instead.",
                obj(json!({ "rev": { "type": "string" }, "path": { "type": "string" }, "content": { "type": "boolean" } }), &["rev"])),
            tool("git_worktrees", Risk::Read, "The repository's worktrees (git worktree list): each one's path, branch, head, changed files, ahead / behind the main checkout's branch, main / bare / locked / prunable. compare=<worktree path>: its diff against the main branch since it left it (commits and what is not committed). show=true opens the Git window's Worktrees tab.",
                obj(json!({ "compare": { "type": "string" }, "show": { "type": "boolean" } }), &[])),
            tool("git_worktree_prune", Risk::Edit, "Prune: forget the worktrees whose folders are gone (git worktree prune); git's report.", obj(json!({}), &[])),
            tool("git_worktree_remove_dialog", Risk::Read, "Ask the person to remove a worktree (its folder; the branch stays): the Remove Worktree dialog. Refused for the main checkout, a locked one, one with changes, the one open in this window.",
                obj(json!({ "path": { "type": "string" } }), &["path"])).on_screen(),
            tool("git_init", Risk::Edit, "Create Git Repository: put the project folder under Git (git init), when it is not in a repository yet.", obj(json!({}), &[])),
            tool("git_commit_window", Risk::Read, "Open (or close) the Commit tool window; focus_message=true opens it with the message field focused (⌘K).", obj(json!({ "focus_message": { "type": "boolean" } }), &[])).on_screen(),
            tool("git_push_dialog", Risk::Read, "Show the Push dialog (the commits that would be pushed) for the person to confirm.", obj(json!({}), &[])).on_screen(),
            tool("git_rollback_dialog", Risk::Read, "Ask the person to roll back the ticked (or selected) changes of the Commit window.", obj(json!({}), &[])).on_screen(),
            tool("git_annotate", Risk::Read, "Turn the annotate (git blame) column on or off for a file in the editor (it opens the file).", obj(json!({ "path": { "type": "string" } }), &["path"])).on_screen(),
            tool("git_history_window", Risk::Read, "Show a file's or folder's history in the Git window (from_line/to_line, 1-based: of those lines only).",
                obj(json!({ "path": { "type": "string" }, "from_line": { "type": "integer" }, "to_line": { "type": "integer" } }), &["path"])).on_screen(),
        ]
    }

    fn mcp_call(&mut self, tool: &str, a: &J, host: &mut dyn Host) -> Option<McpReply> {
        let ms = |d: u64| a["timeout_ms"].as_u64().unwrap_or(d);
        let r = match tool {
            "git_state" => {
                let (branch, changes, resolving, busy) = self.commit_state();
                Ok(json!({
                    "commit_window": self.commit_shown,
                    "repository": self.c.repo,
                    "not_under_git": self.c.no_repo,
                    "branch": branch,
                    "changes": changes,
                    "message": self.c.message,
                    "resolving": resolving,
                    "busy": busy,
                    "error": self.c.error,
                    "last": self.c.last.as_ref().map(|(n, r)| json!({ "action": n, "ok": r.is_ok(), "output": r.as_ref().unwrap_or_else(|e| e) })),
                    "history": self.history_state().map(|(subjects, diff)| json!({ "commits": subjects, "change": diff })),
                    "annotated": self.h.blame.keys().collect::<Vec<_>>(),
                    "worktrees": self.worktrees_state(),
                }))
            }
            "git_status" => self.repo_for_tool(host).and_then(|repo| {
                let st = crate::vcs::status(&repo)?;
                let changes: Vec<J> = st.changes.iter().map(|c| json!({ "path": c.path, "from": c.from, "kind": format!("{:?}", c.kind), "staged": c.staged })).collect();
                Ok(json!({ "repository": repo, "branch": st.branch, "upstream": st.upstream, "ahead": st.ahead, "behind": st.behind, "state": format!("{:?}", st.state), "changes": changes }))
            }),
            "git_commit" => {
                let Some(msg) = a["message"].as_str().map(str::to_string) else { return Some(McpReply::Done(Err("`message` is needed".into()))) };
                let files: Result<Vec<String>, String> = match a["files"].as_array() {
                    Some(v) => Ok(v.iter().filter_map(|f| f.as_str().map(str::to_string)).collect()),
                    None => self.repo_for_tool(host).and_then(|repo| {
                        Ok(crate::vcs::status(&repo)?.changes.into_iter().filter(|c| !matches!(c.kind, crate::vcs::Kind::Untracked | crate::vcs::Kind::Conflicted)).map(|c| c.path).collect())
                    }),
                };
                let files = match files {
                    Ok(f) => f,
                    Err(e) => return Some(McpReply::Done(Err(e))),
                };
                let amend = a["amend"].as_bool().unwrap_or(false);
                host.save_all("before a commit (agent)");
                return Some(self.later(host, "Commit", ms(120_000), move |r| crate::vcs::commit(r, &msg, &files, amend).map(|h| format!("committed {h}"))));
            }
            "git_push" => {
                let force = a["force"].as_bool().unwrap_or(false);
                return Some(self.later(host, "Push", ms(300_000), move |r| crate::vcs::push(r, force)));
            }
            "git_pull" => {
                host.save_all("before Update Project");
                return Some(self.later(host, "Update Project", ms(300_000), crate::vcs::pull));
            }
            "git_branch" => return Some(self.branch_tool(a, host)),
            "git_worktrees" => return Some(self.worktrees_tool(a, host)),
            "git_worktree_prune" => return Some(self.wt_later(host, |project| {
                let top = git::root(project).ok_or("the project is not in a Git repository")?;
                Ok((json!({ "pruned": crate::vcs::prune_worktrees(&top)? }), None))
            })),
            "git_worktree_remove_dialog" => return Some(self.worktree_remove_ask(a, host)),
            "git_init" => self.commit_init(host).map(|repo| json!({ "repository": repo })),
            "git_history" => self.history_tool(a, host),
            "git_blame" => self.blame_tool(a, host),
            "git_show" => self.show_tool(a, host),
            "git_commit_window" => {
                self.commit_open(host, a["focus_message"].as_bool() == Some(true));
                Ok(json!({ "commit_window": self.commit_shown }))
            }
            "git_push_dialog" => {
                self.commit_push_dialog(host);
                Ok(json!({ "shown": "Push Commits" }))
            }
            "git_rollback_dialog" => {
                self.commit_rollback_selected();
                Ok(json!({ "shown": self.c.rollback.is_some() }))
            }
            "git_annotate" => existing(host, a["path"].as_str().unwrap_or_default()).map(|p| {
                self.toggle_annotate(&p, host);
                json!({ "annotated": self.h.blame.contains_key(&p) })
            }),
            "git_history_window" => existing(host, a["path"].as_str().unwrap_or_default()).map(|p| {
                let line = |k: &str| a[k].as_u64().map(|v| v.max(1) as u32);
                let range = line("from_line").map(|f| (f, line("to_line").unwrap_or(f)));
                self.show_history(&p, range, host);
                json!({ "shown": p })
            }),
            _ => return None,
        };
        Some(McpReply::Done(r))
    }

    fn mcp_wait(&mut self, token: u64, host: &mut dyn Host) -> Option<Result<J, String>> {
        if self.wt_waiting.as_ref().is_some_and(|(t, _)| *t == token) {
            let r = self.wt_waiting.as_ref()?.1.try_recv().ok()?;
            self.wt_waiting = None;
            return Some(r.map(|(answer, confirm)| {
                if let Some(w) = confirm {
                    // Remove asks the person; the list is read again so the dialog's refusals are current.
                    self.w.confirm = Some(w);
                    self.worktrees_load(host);
                } else if answer.get("pruned").is_some() {
                    self.worktrees_load(host);
                }
                answer
            }));
        }
        if self.waiting != Some(token) {
            return None;
        }
        let (name, r) = self.c.last.take()?;
        self.waiting = None;
        Some(r.map(|out| json!({ "action": name, "output": out.trim() })))
    }

    fn poll(&mut self, host: &mut dyn Host) {
        self.commit_shown = host.tool_window_open(COMMIT_WINDOW);
        self.commit_poll(host);
        self.history_poll(host);
        self.worktrees_poll(host);
    }

    fn dialogs(&mut self, ctx: &egui::Context, host: &mut dyn Host) {
        self.commit_dialogs(ctx, host);
        self.worktree_dialogs(ctx, host);
    }

    fn probe(&mut self, query: &str, args: &J, _host: &mut dyn Host) -> Option<J> {
        match query {
            "commit" => {
                let (branch, rows, resolving, busy) = self.commit_state();
                Some(json!({ "branch": branch, "rows": rows, "resolving": resolving, "busy": busy }))
            }
            "whole_repo" => {
                self.c.whole_repo = args["on"].as_bool().unwrap_or(false);
                Some(json!({}))
            }
            "worktrees" => Some(self.worktrees_state()),
            "history" => Some(self.history_state().map(|(s, d)| json!({ "commits": s, "change": d })).unwrap_or(J::Null)),
            _ => None,
        }
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}
