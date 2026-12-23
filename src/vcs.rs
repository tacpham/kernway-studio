//! Git, writing: what IntelliJ's Commit tool window and Git menu do — the
//! changes (status), commit (the files ticked, amend), rollback, branches
//! (switch, new, delete, merge, rebase), fetch / pull / push, stash, and
//! merge conflicts (the three versions, the conflicted regions, resolved).
//!
//! Everything goes through the `git` program, so the user's configuration,
//! hooks, credential helpers and SSH keys apply. Nothing ever asks on a
//! terminal: a missing credential is an error to show, not a hang.
//! (Reading — history, annotate — is `crate::git`.)

use std::io::Write;
use std::path::Path;
use std::process::Stdio;

/// Run git in `repo`; its stdout, or its stderr as the error. One at a
/// time: the window's refresh (`status`) must not race a commit for the
/// index lock ("index.lock exists").
fn run(repo: &Path, args: &[&str], stdin: Option<&str>) -> Result<String, String> {
    static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let mut cmd = studio_sys::process::command("git");
    // Reading never takes the index lock (a terminal's git can run alongside).
    if matches!(args.first(), Some(&"status") | Some(&"diff") | Some(&"log") | Some(&"for-each-ref") | Some(&"show") | Some(&"rev-parse") | Some(&"stash") if args.first() != Some(&"stash") || args.get(1) == Some(&"list")) {
        cmd.env("GIT_OPTIONAL_LOCKS", "0");
    }
    cmd.arg("-C").arg(repo).args(args).stdout(Stdio::piped()).stderr(Stdio::piped());
    cmd.stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() });
    // No pager, no colours, English messages, never a prompt (an SSH key
    // with a passphrase or a missing token fails instead of hanging).
    cmd.env("GIT_PAGER", "cat").env("LC_ALL", "C").env("GIT_TERMINAL_PROMPT", "0").env("GIT_EDITOR", "true").env("GIT_MERGE_AUTOEDIT", "no");
    if std::env::var_os("GIT_SSH_COMMAND").is_none() {
        cmd.env("GIT_SSH_COMMAND", "ssh -o BatchMode=yes");
    }
    let mut child = cmd.spawn().map_err(|e| format!("git: {e} (is git installed?)"))?;
    if let (Some(input), Some(mut w)) = (stdin, child.stdin.take()) {
        let input = input.to_string();
        std::thread::spawn(move || {
            let _ = w.write_all(input.as_bytes());
        });
    }
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(if err.is_empty() { stdout.trim().to_string() } else { err });
    }
    Ok(stdout)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Modified,
    Added,
    Deleted,
    Renamed,
    /// Not tracked yet (IntelliJ's "Unversioned Files").
    Untracked,
    /// Both sides changed it in a merge / rebase.
    Conflicted,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Change {
    /// Relative to the repository, `/`-separated.
    pub path: String,
    /// A rename's old path.
    pub from: Option<String>,
    pub kind: Kind,
    /// Some of it is already staged (`git add`).
    pub staged: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum State {
    #[default]
    Clean,
    Merging,
    Rebasing,
    CherryPicking,
    Reverting,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Status {
    /// The current branch (None: a detached HEAD).
    pub branch: Option<String>,
    pub head: String,
    pub upstream: Option<String>,
    pub ahead: u32,
    pub behind: u32,
    pub changes: Vec<Change>,
    pub state: State,
}

/// The working tree's changes and the branch (`git status --porcelain=v2`).
pub fn status(repo: &Path) -> Result<Status, String> {
    let out = run(repo, &["status", "--porcelain=v2", "--branch", "-z", "--untracked-files=all"], None)?;
    let mut s = Status::default();
    let mut parts = out.split('\0').peekable();
    while let Some(p) = parts.next() {
        if p.is_empty() {
            continue;
        }
        if let Some(h) = p.strip_prefix("# ") {
            if let Some(b) = h.strip_prefix("branch.head ") {
                s.branch = (b != "(detached)").then(|| b.to_string());
            } else if let Some(o) = h.strip_prefix("branch.oid ") {
                s.head = o.chars().take(10).collect();
            } else if let Some(u) = h.strip_prefix("branch.upstream ") {
                s.upstream = Some(u.to_string());
            } else if let Some(ab) = h.strip_prefix("branch.ab ") {
                let mut it = ab.split_whitespace();
                s.ahead = it.next().and_then(|a| a.trim_start_matches('+').parse().ok()).unwrap_or(0);
                s.behind = it.next().and_then(|b| b.trim_start_matches('-').parse().ok()).unwrap_or(0);
            }
            continue;
        }
        let f: Vec<&str> = p.splitn(9, ' ').collect();
        match f[0] {
            "1" if f.len() >= 9 => {
                let xy = f[1].as_bytes();
                let kind = match (xy[0], xy[1]) {
                    (b'A', _) => Kind::Added,
                    (b'D', _) | (_, b'D') => Kind::Deleted,
                    _ => Kind::Modified,
                };
                s.changes.push(Change { path: f[8].to_string(), from: None, kind, staged: xy[0] != b'.' });
            }
            "2" => {
                // `2 XY sub mH mI mW hH hI Xscore path` then the old path.
                let f: Vec<&str> = p.splitn(10, ' ').collect();
                let from = parts.next().map(str::to_string);
                if f.len() >= 10 {
                    s.changes.push(Change { path: f[9].to_string(), from, kind: Kind::Renamed, staged: f[1].as_bytes()[0] != b'.' });
                }
            }
            "u" => {
                let f: Vec<&str> = p.splitn(11, ' ').collect();
                if let Some(path) = f.get(10) {
                    s.changes.push(Change { path: path.to_string(), from: None, kind: Kind::Conflicted, staged: false });
                }
            }
            "?" => s.changes.push(Change { path: p[2..].to_string(), from: None, kind: Kind::Untracked, staged: false }),
            _ => {}
        }
    }
    let git_dir = run(repo, &["rev-parse", "--git-dir"], None).map(|d| repo.join(d.trim())).unwrap_or_else(|_| repo.join(".git"));
    s.state = if git_dir.join("MERGE_HEAD").exists() {
        State::Merging
    } else if git_dir.join("rebase-merge").exists() || git_dir.join("rebase-apply").exists() {
        State::Rebasing
    } else if git_dir.join("CHERRY_PICK_HEAD").exists() {
        State::CherryPicking
    } else if git_dir.join("REVERT_HEAD").exists() {
        State::Reverting
    } else {
        State::Clean
    };
    s.changes.sort_by(|a, b| (a.kind != Kind::Conflicted, a.kind == Kind::Untracked, &a.path).cmp(&(b.kind != Kind::Conflicted, b.kind == Kind::Untracked, &b.path)));
    Ok(s)
}

/// The file as committed (HEAD), if it is.
pub fn head_text(repo: &Path, path: &str) -> Option<String> {
    run(repo, &["show", &format!("HEAD:{path}")], None).ok()
}

/// The unified diff of a change against HEAD (an untracked file: all added).
pub fn diff(repo: &Path, c: &Change) -> Result<String, String> {
    match c.kind {
        Kind::Untracked => {
            // `--no-index` exits 1 when there are differences.
            let out = studio_sys::process::command("git").arg("-C").arg(repo).args(["diff", "--no-color", "--no-index", "--", "/dev/null", &c.path]).env("LC_ALL", "C").output().map_err(|e| e.to_string())?;
            Ok(String::from_utf8_lossy(&out.stdout).into_owned())
        }
        _ => run(repo, &["diff", "--no-color", "HEAD", "--", &c.path], None).or_else(|_| run(repo, &["diff", "--no-color", "--cached", "--", &c.path], None)),
    }
}

/// The last commit's message (to amend it).
pub fn last_message(repo: &Path) -> String {
    run(repo, &["log", "-1", "--format=%B"], None).map(|s| s.trim_end().to_string()).unwrap_or_default()
}

/// Put `dir` under Git (`git init`), as IntelliJ's Create Git Repository.
pub fn init(dir: &Path) -> Result<String, String> {
    run(dir, &["init"], None)
}

/// Commit exactly `files` (relative paths) with `message`; `amend` replaces
/// the last commit. Untracked files among them are added first. Returns
/// the new commit's short hash.
pub fn commit(repo: &Path, message: &str, files: &[String], amend: bool) -> Result<String, String> {
    if message.trim().is_empty() {
        return Err("the commit message is empty".into());
    }
    if files.is_empty() && !amend {
        return Err("no files selected".into());
    }
    if !files.is_empty() {
        let mut add = vec!["add", "-A", "--"];
        add.extend(files.iter().map(String::as_str));
        run(repo, &add, None)?;
    }
    let mut args = vec!["commit", "-F", "-"];
    if amend {
        args.push("--amend");
    }
    // Only the files ticked, whatever else is staged.
    if !files.is_empty() {
        args.push("--only");
        args.push("--");
        args.extend(files.iter().map(String::as_str));
    }
    run(repo, &args, Some(message))?;
    Ok(run(repo, &["rev-parse", "--short", "HEAD"], None)?.trim().to_string())
}

/// Throw away the changes of `files`: tracked ones back to HEAD, added
/// ones unstaged (their content stays on disk), untracked ones untouched.
pub fn rollback(repo: &Path, changes: &[Change]) -> Result<(), String> {
    let tracked: Vec<&str> = changes.iter().filter(|c| matches!(c.kind, Kind::Modified | Kind::Deleted | Kind::Renamed)).map(|c| c.path.as_str()).collect();
    if !tracked.is_empty() {
        let mut a = vec!["restore", "--staged", "--worktree", "--source=HEAD", "--"];
        a.extend(tracked.iter());
        // A rename: the old path comes back too.
        let olds: Vec<&str> = changes.iter().filter_map(|c| c.from.as_deref()).collect();
        a.extend(olds.iter());
        run(repo, &a, None)?;
        for c in changes.iter().filter(|c| c.kind == Kind::Renamed) {
            let _ = std::fs::remove_file(repo.join(&c.path));
        }
    }
    let added: Vec<&str> = changes.iter().filter(|c| c.kind == Kind::Added).map(|c| c.path.as_str()).collect();
    if !added.is_empty() {
        let mut a = vec!["rm", "--cached", "--quiet", "--"];
        a.extend(added.iter());
        run(repo, &a, None)?;
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq)]
pub struct Branch {
    /// `main`, or `origin/main` for a remote one.
    pub name: String,
    pub remote: bool,
    pub current: bool,
    pub upstream: Option<String>,
    /// `[ahead 1, behind 2]` as git prints it.
    pub track: String,
    pub subject: String,
}

pub fn branches(repo: &Path) -> Result<Vec<Branch>, String> {
    let out = run(repo, &["for-each-ref", "--format=%(HEAD)\x1f%(refname)\x1f%(refname:short)\x1f%(upstream:short)\x1f%(upstream:track)\x1f%(contents:subject)", "refs/heads", "refs/remotes"], None)?;
    Ok(out
        .lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split('\x1f').collect();
            if f.len() < 6 || f[1].ends_with("/HEAD") {
                return None;
            }
            Some(Branch { name: f[2].to_string(), remote: f[1].starts_with("refs/remotes/"), current: f[0] == "*", upstream: (!f[3].is_empty()).then(|| f[3].to_string()), track: f[4].to_string(), subject: f[5].to_string() })
        })
        .collect())
}

/// Switch to `name`; a remote branch (`origin/x`) gets a local one tracking it.
pub fn checkout(repo: &Path, name: &str, remote: bool) -> Result<(), String> {
    if remote {
        let local = name.split_once('/').map(|(_, b)| b).unwrap_or(name);
        if run(repo, &["rev-parse", "--verify", "--quiet", &format!("refs/heads/{local}")], None).is_ok() {
            return run(repo, &["switch", local], None).map(|_| ());
        }
        return run(repo, &["switch", "--track", name], None).map(|_| ());
    }
    run(repo, &["switch", name], None).map(|_| ())
}

/// A new branch from the current commit, switched to.
pub fn new_branch(repo: &Path, name: &str) -> Result<(), String> {
    run(repo, &["switch", "-c", name], None).map(|_| ())
}

pub fn delete_branch(repo: &Path, name: &str, force: bool) -> Result<(), String> {
    run(repo, &["branch", if force { "-D" } else { "-d" }, name], None).map(|_| ())
}

/// Merge `name` into the current branch: Ok(conflicted files), empty when it merged cleanly.
pub fn merge(repo: &Path, name: &str) -> Result<Vec<String>, String> {
    match run(repo, &["merge", "--no-edit", name], None) {
        Ok(_) => Ok(vec![]),
        Err(e) => {
            let c = conflicted(repo);
            if c.is_empty() { Err(e) } else { Ok(c) }
        }
    }
}

/// Rebase the current branch onto `name`: Ok(conflicted files of the step it stopped at).
pub fn rebase(repo: &Path, name: &str) -> Result<Vec<String>, String> {
    match run(repo, &["rebase", name], None) {
        Ok(_) => Ok(vec![]),
        Err(e) => {
            let c = conflicted(repo);
            if c.is_empty() { Err(e) } else { Ok(c) }
        }
    }
}

/// Go on after resolving (merge: commit; rebase / cherry-pick: continue), or give up.
pub fn continue_or_abort(repo: &Path, state: State, abort: bool) -> Result<(), String> {
    let (cmd, flag) = match state {
        State::Merging => ("merge", if abort { "--abort" } else { "--continue" }),
        State::Rebasing => ("rebase", if abort { "--abort" } else { "--continue" }),
        State::CherryPicking => ("cherry-pick", if abort { "--abort" } else { "--continue" }),
        State::Reverting => ("revert", if abort { "--abort" } else { "--continue" }),
        State::Clean => return Ok(()),
    };
    run(repo, &[cmd, flag], None).map(|_| ())
}

fn conflicted(repo: &Path) -> Vec<String> {
    run(repo, &["diff", "--name-only", "--diff-filter=U"], None).map(|o| o.lines().map(str::to_string).collect()).unwrap_or_default()
}

pub fn fetch(repo: &Path) -> Result<String, String> {
    run(repo, &["fetch", "--all", "--prune"], None)
}

/// Update Project: pull the current branch's upstream (merging, as git's
/// default, or as the user configured). Its output.
pub fn pull(repo: &Path) -> Result<String, String> {
    run(repo, &["pull", "--no-edit"], None)
}

/// Push the current branch; without an upstream, to `origin` and set it.
pub fn push(repo: &Path, force: bool) -> Result<String, String> {
    let st = status(repo)?;
    let mut args = vec!["push", "--porcelain"];
    if force {
        args.push("--force-with-lease");
    }
    if st.upstream.is_none() {
        let branch = st.branch.ok_or("not on a branch (detached HEAD)")?;
        let remote = run(repo, &["remote"], None)?.lines().next().map(str::to_string).ok_or("this repository has no remote")?;
        let mut a: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        a.extend(["-u".into(), remote, branch]);
        let refs: Vec<&str> = a.iter().map(String::as_str).collect();
        return run(repo, &refs, None);
    }
    run(repo, &args, None)
}

/// Where Push sends the current branch, as the Push dialog shows it
/// ("main → origin/main"), or why it cannot (detached HEAD, no remote).
/// Same choice as [`push`]: the upstream, else the first remote (new branch).
pub fn push_target(repo: &Path) -> Result<String, String> {
    let st = status(repo)?;
    let branch = st.branch.ok_or("Not on a branch (detached HEAD): check out a branch to push")?;
    if let Some(u) = st.upstream {
        return Ok(format!("{branch} → {u}"));
    }
    let remote = run(repo, &["remote"], None)?.lines().next().map(str::to_string).ok_or("This repository has no remote: add one (git remote add origin <url>) to push")?;
    Ok(format!("{branch} → {remote}/{branch} (new: set as its upstream)"))
}

/// The commits push would send (`git log @{u}..`), newest first: (hash, subject).
pub fn outgoing(repo: &Path) -> Vec<(String, String)> {
    let range = if run(repo, &["rev-parse", "--abbrev-ref", "@{u}"], None).is_ok() { "@{u}..HEAD".to_string() } else { "HEAD".to_string() };
    run(repo, &["log", "--format=%h\x1f%s", "-50", &range], None).map(|o| o.lines().filter_map(|l| l.split_once('\x1f').map(|(h, s)| (h.to_string(), s.to_string()))).collect()).unwrap_or_default()
}

#[derive(Clone, Debug, PartialEq)]
pub struct Stash {
    pub index: usize,
    pub message: String,
}

pub fn stash(repo: &Path, message: &str, untracked: bool) -> Result<(), String> {
    let mut a = vec!["stash", "push"];
    if untracked {
        a.push("--include-untracked");
    }
    if !message.trim().is_empty() {
        a.extend(["-m", message]);
    }
    run(repo, &a, None).map(|_| ())
}

pub fn stashes(repo: &Path) -> Vec<Stash> {
    run(repo, &["stash", "list", "--format=%gs"], None).map(|o| o.lines().enumerate().map(|(index, m)| Stash { index, message: m.to_string() }).collect()).unwrap_or_default()
}

/// Apply stash `i` (`pop`: and drop it).
pub fn unstash(repo: &Path, i: usize, pop: bool) -> Result<(), String> {
    run(repo, &["stash", if pop { "pop" } else { "apply" }, &format!("stash@{{{i}}}")], None).map(|_| ())
}

pub fn drop_stash(repo: &Path, i: usize) -> Result<(), String> {
    run(repo, &["stash", "drop", &format!("stash@{{{i}}}")], None).map(|_| ())
}

// ---------------------------------------------------------------- conflicts

/// A conflicted file's text, in pieces.
#[derive(Clone, Debug, PartialEq)]
pub enum Piece {
    Same(String),
    Conflict { ours: String, base: Option<String>, theirs: String, ours_label: String, theirs_label: String },
}

/// Split a file with conflict markers (`<<<<<<<`, `|||||||`, `=======`, `>>>>>>>`).
pub fn conflicts(text: &str) -> Vec<Piece> {
    let mut out = vec![];
    let mut same = String::new();
    let mut lines = text.split_inclusive('\n').peekable();
    while let Some(l) = lines.next() {
        if let Some(label) = l.strip_prefix("<<<<<<<") {
            let (mut ours, mut base, mut theirs) = (String::new(), None::<String>, String::new());
            let mut part = 0; // 0 ours, 1 base, 2 theirs
            let mut theirs_label = String::new();
            let mut closed = false;
            for m in lines.by_ref() {
                if m.starts_with("|||||||") && part == 0 {
                    part = 1;
                    base = Some(String::new());
                } else if m.starts_with("=======") && part < 2 {
                    part = 2;
                } else if let Some(t) = m.strip_prefix(">>>>>>>").filter(|_| part == 2) {
                    theirs_label = t.trim().to_string();
                    closed = true;
                    break;
                } else {
                    match part {
                        0 => ours.push_str(m),
                        1 => base.get_or_insert_default().push_str(m),
                        _ => theirs.push_str(m),
                    }
                }
            }
            if !closed {
                // Not a real conflict (a lone marker in the text): keep it as is.
                same.push_str(l);
                same.push_str(&ours);
                continue;
            }
            if !same.is_empty() {
                out.push(Piece::Same(std::mem::take(&mut same)));
            }
            out.push(Piece::Conflict { ours, base, theirs, ours_label: label.trim().to_string(), theirs_label });
        } else {
            same.push_str(l);
        }
    }
    if !same.is_empty() {
        out.push(Piece::Same(same));
    }
    out
}

/// How one conflict was resolved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pick {
    Ours,
    Theirs,
    /// Ours, then theirs.
    Both,
    /// Still to choose.
    None,
}

/// The file with each conflict replaced by what was picked (None keeps the markers).
pub fn resolve(pieces: &[Piece], picks: &[Pick]) -> String {
    let mut s = String::new();
    let mut k = 0;
    for p in pieces {
        match p {
            Piece::Same(t) => s.push_str(t),
            Piece::Conflict { ours, base, theirs, ours_label, theirs_label } => {
                match picks.get(k).copied().unwrap_or(Pick::None) {
                    Pick::Ours => s.push_str(ours),
                    Pick::Theirs => s.push_str(theirs),
                    Pick::Both => {
                        s.push_str(ours);
                        s.push_str(theirs);
                    }
                    Pick::None => {
                        s.push_str(&format!("<<<<<<< {ours_label}\n{ours}"));
                        if let Some(b) = base {
                            s.push_str(&format!("|||||||\n{b}"));
                        }
                        s.push_str(&format!("=======\n{theirs}>>>>>>> {theirs_label}\n"));
                    }
                }
                k += 1;
            }
        }
    }
    s
}

/// Mark a resolved file as such (`git add`).
pub fn mark_resolved(repo: &Path, path: &str) -> Result<(), String> {
    run(repo, &["add", "--", path], None).map(|_| ())
}

/// Accept one side for the whole file (`git checkout --ours/--theirs` + add).
pub fn accept_side(repo: &Path, path: &str, ours: bool) -> Result<(), String> {
    run(repo, &["checkout", if ours { "--ours" } else { "--theirs" }, "--", path], None)?;
    mark_resolved(repo, path)
}

// ---- Worktrees (`git worktree`): every checkout of one repository ----

/// One checkout of the repository, as `git worktree list --porcelain` gives
/// it (the source of truth), with its changes and where it stands against
/// the main checkout's branch.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Worktree {
    pub path: std::path::PathBuf,
    /// The commit checked out (full hash; empty in a bare entry).
    pub head: String,
    /// The branch checked out (None: a detached HEAD, or bare).
    pub branch: Option<String>,
    /// The first entry: the main checkout (or the bare repository).
    pub main: bool,
    pub bare: bool,
    /// `git worktree lock`ed — with its reason, empty when none was given.
    pub locked: Option<String>,
    /// Git can prune it (its folder is gone) — with git's reason.
    pub prunable: Option<String>,
    /// Changed files (tracked and untracked), when its folder is there.
    pub changes: Option<usize>,
    /// Commits it has that the main branch has not, and the reverse.
    pub ahead: u32,
    pub behind: u32,
    /// A detached HEAD that no branch, tag or other ref contains: removing
    /// the worktree would leave its commits on nothing (only the reflog).
    pub unreachable: bool,
    /// Ignored files and folders in it (`.env`, local databases, build
    /// output): Remove deletes them with the folder. A folder counts once.
    pub ignored: Option<usize>,
}

/// `git worktree list --porcelain` → its entries, in git's order (the main
/// checkout first). Counts are left empty: [`worktrees`] fills them.
pub fn parse_worktrees(text: &str) -> Vec<Worktree> {
    let mut v: Vec<Worktree> = vec![];
    for line in text.lines() {
        let (key, value) = line.split_once(' ').unwrap_or((line, ""));
        if key == "worktree" {
            v.push(Worktree { path: value.into(), main: v.is_empty(), ..Default::default() });
            continue;
        }
        let Some(w) = v.last_mut() else { continue };
        match key {
            "HEAD" => w.head = value.to_string(),
            "branch" => w.branch = Some(value.strip_prefix("refs/heads/").unwrap_or(value).to_string()),
            "bare" => w.bare = true,
            "locked" => w.locked = Some(value.to_string()),
            "prunable" => w.prunable = Some(value.to_string()),
            _ => {}
        }
    }
    v
}

/// Every worktree of the repository `repo` is a checkout of (any of them
/// will do), each with its changed files and ahead / behind the main
/// checkout's branch. Runs git once per worktree: call it off the UI thread.
pub fn worktrees(repo: &Path) -> Result<Vec<Worktree>, String> {
    let mut v = parse_worktrees(&run(repo, &["worktree", "list", "--porcelain"], None)?);
    let base = v.first().and_then(|m| m.branch.clone());
    for w in v.iter_mut().filter(|w| !w.bare && w.prunable.is_none() && w.path.is_dir()) {
        w.changes = status(&w.path).ok().map(|s| s.changes.len());
        if !w.main {
            w.unreachable = w.branch.is_none() && unreachable_head(&w.path, &w.head);
            w.ignored = ignored_count(&w.path);
        }
        if let Some(b) = &base
            && !w.main
            && let Ok(out) = run(&w.path, &["rev-list", "--left-right", "--count", &format!("refs/heads/{b}...HEAD")], None)
        {
            let mut it = out.split_whitespace().map(|n| n.parse().unwrap_or(0));
            w.behind = it.next().unwrap_or(0);
            w.ahead = it.next().unwrap_or(0);
        }
    }
    Ok(v)
}

/// A detached `head` no ref (branch, tag, remote branch) contains.
fn unreachable_head(path: &Path, head: &str) -> bool {
    !head.is_empty() && run(path, &["for-each-ref", "--count=1", "--contains", head, "--format=%(refname)"], None).is_ok_and(|o| o.trim().is_empty())
}

/// Ignored entries in a worktree (`git status --ignored`; an ignored folder is one).
fn ignored_count(path: &Path) -> Option<usize> {
    run(path, &["status", "--porcelain", "--ignored"], None).ok().map(|o| o.lines().filter(|l| l.starts_with("!! ")).count())
}

/// The main checkout's branch: what the other worktrees are compared with.
pub fn main_branch(list: &[Worktree]) -> Option<&str> {
    list.first().and_then(|m| m.branch.as_deref())
}

/// Compare with the main branch: what the worktree at `path` changes since
/// it left `base` (its merge base with it) up to its files now — commits
/// and what is not committed yet.
pub fn compare_with(path: &Path, base: &str) -> Result<String, String> {
    let mb = run(path, &["merge-base", &format!("refs/heads/{base}"), "HEAD"], None)?;
    run(path, &["diff", "--stat", "--patch", "--no-color", mb.trim()], None)
}

/// Remove a linked worktree (its folder and git's record of it). Refused
/// for the main checkout, a locked one, and one with changes — what is not
/// committed would be lost; never forced.
pub fn remove_worktree(repo: &Path, path: &Path) -> Result<(), String> {
    let list = parse_worktrees(&run(repo, &["worktree", "list", "--porcelain"], None)?);
    let same = |a: &Path| a == path || a.canonicalize().ok() == path.canonicalize().ok();
    let w = list.iter().find(|w| same(&w.path)).ok_or_else(|| format!("{} is not a worktree of this repository", path.display()))?;
    if w.main {
        return Err("This is the main checkout: it cannot be removed as a worktree".into());
    }
    if let Some(why) = &w.locked {
        return Err(if why.is_empty() { "It is locked (git worktree unlock first)".into() } else { format!("It is locked: {why}") });
    }
    if w.branch.is_none() && !w.bare && path.is_dir() && unreachable_head(path, &w.head) {
        let short: String = w.head.chars().take(8).collect();
        return Err(format!("Its detached HEAD {short} is on no branch — removing it would leave those commits on nothing; make a branch there first"));
    }
    if path.is_dir() {
        let n = status(path)?.changes.len();
        if n > 0 {
            return Err(format!("It has {n} changed file{} — commit or roll them back first; removing would lose them", if n == 1 { "" } else { "s" }));
        }
    }
    run(repo, &["worktree", "remove", &w.path.to_string_lossy()], None).map(|_| ())
}

/// Prune: forget the worktrees whose folders are gone. git's report of what it pruned.
pub fn prune_worktrees(repo: &Path) -> Result<String, String> {
    run(repo, &["worktree", "prune", "--verbose"], None).map(|o| o.trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    /// Purpose: W2 — the porcelain list is read as git writes it: main first,
    /// branches without `refs/heads/`, detached, bare, locked (with or
    /// without a reason) and prunable entries.
    /// Input: a hand-written `git worktree list --porcelain` output.
    /// Expected: 4 entries, the flags as written.
    #[test]
    fn worktree_porcelain_is_parsed() {
        let text = "worktree /r/main\nHEAD aaaa\nbranch refs/heads/main\n\nworktree /t/wt1\nHEAD bbbb\nbranch refs/heads/phase7\nlocked agent at work\n\nworktree /t/wt2\nHEAD cccc\ndetached\nprunable gitdir file points to non-existent location\n\nworktree /t/wt3\nHEAD dddd\nbranch refs/heads/x\nlocked\n";
        let v = parse_worktrees(text);
        assert_eq!(v.len(), 4);
        assert!(v[0].main && !v[1].main);
        assert_eq!(v[0].branch.as_deref(), Some("main"));
        assert_eq!(main_branch(&v), Some("main"));
        assert_eq!((v[1].branch.as_deref(), v[1].locked.as_deref()), (Some("phase7"), Some("agent at work")));
        assert_eq!((v[2].branch.as_deref(), v[2].head.as_str()), (None, "cccc"));
        assert!(v[2].prunable.as_deref().unwrap().contains("non-existent"));
        assert_eq!(v[3].locked.as_deref(), Some(""), "locked without a reason");
    }

    /// Purpose: W2 — the Git window's worktree list: every worktree with its
    /// branch, changed files and ahead/behind the main branch; Remove asks
    /// git only for a clean one (refuses a dirty one, the main checkout);
    /// Compare shows the worktree's change; Prune forgets a deleted folder.
    /// Input: a repo on main + `worktree add -b a` (1 commit ahead, clean) +
    /// `-b b` (2 untracked/modified files, main 1 commit ahead of it).
    /// Expected: three entries main/a/b; a: ahead 1, 0 changes; b: 2 changes,
    /// behind 1; remove b refused (folder still there), remove main refused,
    /// remove a works; a third worktree deleted by hand is prunable and gone
    /// after prune.
    #[test]
    fn worktrees_listed_with_counts_and_remove_refuses_dirty() {
        let d = repo("worktrees");
        write(&d, "f.txt", "1\n");
        commit(&d, "base", &["f.txt".into()], false).unwrap();
        let top = d.parent().unwrap().join(format!("kw-vcs-{}-wts", std::process::id()));
        let _ = std::fs::remove_dir_all(&top);
        std::fs::create_dir_all(&top).unwrap();
        let (a, b) = (top.join("a"), top.join("b"));
        run(&d, &["worktree", "add", "-q", "-b", "a", a.to_str().unwrap()], None).unwrap();
        run(&d, &["worktree", "add", "-q", "-b", "b", b.to_str().unwrap()], None).unwrap();
        write(&a, "g.txt", "g\n");
        commit(&a, "on a", &["g.txt".into()], false).unwrap();
        write(&b, "f.txt", "changed\n");
        write(&b, "new.txt", "n\n");
        write(&d, "h.txt", "h\n");
        commit(&d, "on main", &["h.txt".into()], false).unwrap();

        let v = worktrees(&b).unwrap();
        assert_eq!(v.iter().map(|w| w.branch.as_deref().unwrap_or("")).collect::<Vec<_>>(), ["main", "a", "b"], "listed from any worktree");
        assert_eq!((v[1].ahead, v[1].behind, v[1].changes), (1, 1, Some(0)));
        assert_eq!((v[2].ahead, v[2].behind, v[2].changes), (0, 1, Some(2)));
        assert_eq!(v[0].changes, Some(0));
        assert!(compare_with(&a, "main").unwrap().contains("+g"), "a's change since it left main");
        assert!(compare_with(&b, "main").unwrap().contains("+changed"), "b's uncommitted change too");

        let e = remove_worktree(&d, &b).unwrap_err();
        assert!(e.contains("2 changed files"), "{e}");
        assert!(b.is_dir(), "a dirty worktree stays");
        assert!(remove_worktree(&d, &d).unwrap_err().contains("main checkout"));
        remove_worktree(&d, &a).unwrap();
        assert!(!a.exists());

        let c = top.join("c");
        run(&d, &["worktree", "add", "-q", "-b", "c", c.to_str().unwrap()], None).unwrap();
        std::fs::remove_dir_all(&c).unwrap();
        let v = worktrees(&d).unwrap();
        assert!(v.iter().any(|w| w.branch.as_deref() == Some("c") && w.prunable.is_some()), "{v:?}");
        prune_worktrees(&d).unwrap();
        assert_eq!(worktrees(&d).unwrap().iter().map(|w| w.branch.clone().unwrap_or_default()).collect::<Vec<_>>(), ["main", "b"]);
        let _ = std::fs::remove_dir_all(&top);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Purpose: W2 review — Remove must not lose commits or say nothing of
    /// ignored files: a clean worktree on a detached HEAD with a commit no
    /// ref contains is refused; once a branch holds it, it may go. Ignored
    /// files are counted (the dialog names them).
    /// Input: a repo on main; `worktree add --detach d`; a commit in d; an
    /// ignored `.env` and an ignored `build/` folder in d.
    /// Expected: d listed unreachable with 2 ignored; remove refused, d kept;
    /// after `branch keep <head>` it is reachable and removed.
    #[test]
    fn remove_refuses_detached_commits_on_no_branch() {
        let d = repo("detached");
        write(&d, ".gitignore", ".env\nbuild/\n");
        commit(&d, "base", &[".gitignore".into()], false).unwrap();
        let wt = d.parent().unwrap().join(format!("kw-vcs-{}-det", std::process::id()));
        let _ = std::fs::remove_dir_all(&wt);
        run(&d, &["worktree", "add", "-q", "--detach", wt.to_str().unwrap()], None).unwrap();
        write(&wt, "x.txt", "x\n");
        commit(&wt, "only here", &["x.txt".into()], false).unwrap();
        write(&wt, ".env", "SECRET=1\n");
        write(&wt, "build/out.bin", "b\n");
        let v = worktrees(&d).unwrap();
        let w = v.iter().find(|w| !w.main).unwrap();
        assert!(w.branch.is_none() && w.unreachable, "{w:?}");
        assert_eq!((w.changes, w.ignored), (Some(0), Some(2)));
        let e = remove_worktree(&d, &wt).unwrap_err();
        assert!(e.contains("on no branch"), "{e}");
        assert!(wt.join("x.txt").exists(), "kept");
        let head = w.head.clone();
        run(&d, &["branch", "keep", &head], None).unwrap();
        assert!(!worktrees(&d).unwrap().iter().any(|w| w.unreachable));
        remove_worktree(&d, &wt).unwrap();
        assert!(!wt.exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    fn repo(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("kw-vcs-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        for a in [&["init", "-q", "-b", "main"][..], &["config", "user.email", "t@example.com"], &["config", "user.name", "T"], &["config", "commit.gpgsign", "false"]] {
            run(&d, a, None).unwrap();
        }
        d
    }

    fn write(d: &Path, p: &str, t: &str) {
        let f = d.join(p);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(f, t).unwrap();
    }

    #[test]
    fn status_commit_only_the_ticked_files_amend_rollback() {
        let d = repo("commit");
        write(&d, "a.txt", "1\n");
        write(&d, "b.txt", "1\n");
        commit(&d, "first", &["a.txt".into(), "b.txt".into()], false).unwrap();
        write(&d, "a.txt", "2\n");
        write(&d, "b.txt", "2\n");
        write(&d, "new/c.txt", "c\n");
        let s = status(&d).unwrap();
        assert_eq!(s.branch.as_deref(), Some("main"));
        assert_eq!(s.changes.iter().map(|c| (c.path.as_str(), c.kind)).collect::<Vec<_>>(), [("a.txt", Kind::Modified), ("b.txt", Kind::Modified), ("new/c.txt", Kind::Untracked)]);
        assert!(diff(&d, &s.changes[0]).unwrap().contains("+2"));
        assert!(diff(&d, &s.changes[2]).unwrap().contains("+c"));
        // Only a.txt and the new file.
        commit(&d, "second\n\nbody", &["a.txt".into(), "new/c.txt".into()], false).unwrap();
        let s = status(&d).unwrap();
        assert_eq!(s.changes.iter().map(|c| c.path.as_str()).collect::<Vec<_>>(), ["b.txt"]);
        assert_eq!(last_message(&d), "second\n\nbody");
        // Amend: b.txt into the same commit, a new message.
        commit(&d, "second, with b", &["b.txt".into()], true).unwrap();
        assert!(status(&d).unwrap().changes.is_empty());
        assert_eq!(run(&d, &["rev-list", "--count", "HEAD"], None).unwrap().trim(), "2");
        assert_eq!(last_message(&d), "second, with b");
        // Rollback: back to HEAD; a renamed file comes back under its old name.
        write(&d, "a.txt", "changed\n");
        run(&d, &["mv", "b.txt", "bb.txt"], None).unwrap();
        let s = status(&d).unwrap();
        assert!(s.changes.iter().any(|c| c.kind == Kind::Renamed && c.from.as_deref() == Some("b.txt")), "{:?}", s.changes);
        rollback(&d, &s.changes).unwrap();
        assert!(status(&d).unwrap().changes.is_empty(), "{:?}", status(&d).unwrap().changes);
        assert_eq!(std::fs::read_to_string(d.join("a.txt")).unwrap(), "2\n");
        assert!(commit(&d, "  ", &["a.txt".into()], false).is_err(), "an empty message");
    }

    #[test]
    fn branches_merge_conflicts_and_resolve() {
        let d = repo("merge");
        write(&d, "f.txt", "top\nmiddle\nend\n");
        commit(&d, "base", &["f.txt".into()], false).unwrap();
        new_branch(&d, "feature").unwrap();
        write(&d, "f.txt", "top\nfeature line\nend\n");
        commit(&d, "feature", &["f.txt".into()], false).unwrap();
        checkout(&d, "main", false).unwrap();
        write(&d, "f.txt", "top\nmain line\nend\n");
        commit(&d, "main", &["f.txt".into()], false).unwrap();
        let bs = branches(&d).unwrap();
        assert_eq!(bs.iter().map(|b| (b.name.as_str(), b.current)).collect::<Vec<_>>(), [("feature", false), ("main", true)]);
        // A conflict.
        assert_eq!(merge(&d, "feature").unwrap(), ["f.txt"]);
        let s = status(&d).unwrap();
        assert_eq!(s.state, State::Merging);
        assert_eq!(s.changes[0].kind, Kind::Conflicted);
        let text = std::fs::read_to_string(d.join("f.txt")).unwrap();
        let pieces = conflicts(&text);
        assert_eq!(pieces.len(), 3, "{pieces:?}");
        assert!(matches!(&pieces[1], Piece::Conflict { ours, theirs, .. } if ours == "main line\n" && theirs == "feature line\n"));
        assert_eq!(resolve(&pieces, &[Pick::None]), text, "unresolved: the markers back");
        assert_eq!(resolve(&pieces, &[Pick::Both]), "top\nmain line\nfeature line\nend\n");
        std::fs::write(d.join("f.txt"), resolve(&pieces, &[Pick::Theirs])).unwrap();
        mark_resolved(&d, "f.txt").unwrap();
        continue_or_abort(&d, State::Merging, false).unwrap();
        let s = status(&d).unwrap();
        assert_eq!((s.state, s.changes.len()), (State::Clean, 0));
        assert_eq!(std::fs::read_to_string(d.join("f.txt")).unwrap(), "top\nfeature line\nend\n");
        delete_branch(&d, "feature", false).unwrap();
        assert_eq!(branches(&d).unwrap().len(), 1);
    }

    #[test]
    fn push_pull_with_a_remote_and_stash() {
        let remote = std::env::temp_dir().join(format!("kw-vcs-{}-remote.git", std::process::id()));
        let _ = std::fs::remove_dir_all(&remote);
        run(&std::env::temp_dir(), &["init", "-q", "--bare", "-b", "main", remote.to_str().unwrap()], None).unwrap();
        let a = repo("a");
        run(&a, &["remote", "add", "origin", remote.to_str().unwrap()], None).unwrap();
        write(&a, "x.txt", "1\n");
        commit(&a, "one", &["x.txt".into()], false).unwrap();
        assert_eq!(outgoing(&a).len(), 1, "nothing pushed yet");
        // No upstream yet: set.
        push(&a, false).unwrap();
        let s = status(&a).unwrap();
        assert_eq!((s.upstream.as_deref(), s.ahead), (Some("origin/main"), 0));
        assert!(outgoing(&a).is_empty());
        // Another clone pushes; `a` pulls it.
        let b = std::env::temp_dir().join(format!("kw-vcs-{}-b", std::process::id()));
        let _ = std::fs::remove_dir_all(&b);
        run(&std::env::temp_dir(), &["clone", "-q", remote.to_str().unwrap(), b.to_str().unwrap()], None).unwrap();
        for c in [&["config", "user.email", "t@example.com"][..], &["config", "user.name", "T"], &["config", "commit.gpgsign", "false"]] {
            run(&b, c, None).unwrap();
        }
        write(&b, "x.txt", "2\n");
        commit(&b, "two", &["x.txt".into()], false).unwrap();
        push(&b, false).unwrap();
        fetch(&a).unwrap();
        assert_eq!(status(&a).unwrap().behind, 1);
        pull(&a).unwrap();
        assert_eq!(std::fs::read_to_string(a.join("x.txt")).unwrap(), "2\n");
        // Stash and back.
        write(&a, "x.txt", "wip\n");
        write(&a, "y.txt", "new\n");
        stash(&a, "work in progress", true).unwrap();
        assert!(status(&a).unwrap().changes.is_empty());
        assert_eq!(stashes(&a).iter().map(|s| s.message.as_str()).collect::<Vec<_>>(), ["On main: work in progress"]);
        unstash(&a, 0, true).unwrap();
        assert_eq!(std::fs::read_to_string(a.join("x.txt")).unwrap(), "wip\n");
        assert!(stashes(&a).is_empty());
        // A remote branch: checked out tracking it.
        run(&b, &["switch", "-q", "-c", "topic"], None).unwrap();
        push(&b, false).unwrap();
        fetch(&a).unwrap();
        stash(&a, "", true).unwrap();
        checkout(&a, "origin/topic", true).unwrap();
        assert_eq!(status(&a).unwrap().branch.as_deref(), Some("topic"));
        assert_eq!(status(&a).unwrap().upstream.as_deref(), Some("origin/topic"));
    }
}
