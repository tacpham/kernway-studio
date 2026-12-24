//! Git history through the `git` command line (no library, any repository
//! git itself understands): file history (following renames), blame
//! (annotate — with the editor's unsaved text), the history of a line range
//! (`git log -L`), a file at a revision, and a commit's diff of one file.
//!
//! Everything runs `git -C <repo>`; outputs are machine formats (`--porcelain`,
//! `%x1f`-separated fields), never the human ones.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Commit {
    pub hash: String,
    pub short: String,
    pub author: String,
    pub email: String,
    /// ISO 8601 (`2026-11-27T08:40:12+07:00`).
    pub date: String,
    pub subject: String,
    /// The file's path in that commit (it may have been renamed since).
    pub path: Option<String>,
    /// `git log -L`: the patch of the selected lines in that commit.
    pub patch: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct BlameLine {
    /// 1-based line in the current text.
    pub line: u32,
    pub hash: String,
    pub author: String,
    /// Unix seconds.
    pub time: i64,
    pub summary: String,
    /// The line is not committed yet (`0000000…`).
    pub uncommitted: bool,
}

fn git(repo: &Path, args: &[&str], stdin: Option<&str>) -> Result<String, String> {
    let mut cmd = studio_sys::process::command("git");
    cmd.arg("-C").arg(repo).args(args).stdout(Stdio::piped()).stderr(Stdio::piped());
    cmd.stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() });
    // No pager, no colours, stable English messages.
    cmd.env("GIT_PAGER", "cat").env("LC_ALL", "C").env("GIT_TERMINAL_PROMPT", "0");
    let mut child = cmd.spawn().map_err(|e| format!("git: {e} (is git installed?)"))?;
    if let (Some(input), Some(mut w)) = (stdin, child.stdin.take()) {
        let input = input.to_string();
        std::thread::spawn(move || {
            let _ = w.write_all(input.as_bytes());
        });
    }
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The repository containing `path` (its top-level folder).
pub fn root(path: &Path) -> Option<PathBuf> {
    root_why(path).ok()
}

/// The repository containing `path`, or why there is none — git's own
/// words: "not a git repository", or "detected dubious ownership" (a folder
/// another Windows account created; git refuses it until it is trusted).
pub fn root_why(path: &Path) -> Result<PathBuf, String> {
    let dir = if path.is_dir() { path } else { path.parent().ok_or("no folder")? };
    let top = git(dir, &["rev-parse", "--show-toplevel"], None)?;
    let top = PathBuf::from(top.trim());
    if top.as_os_str().is_empty() { Err("git gave no repository folder".into()) } else { Ok(top) }
}

/// `path` relative to the repository, with `/` separators (what git wants).
fn rel(repo: &Path, path: &Path) -> String {
    let canon = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    let r = canon(path);
    let base = canon(repo);
    r.strip_prefix(&base).unwrap_or(&r).to_string_lossy().replace('\\', "/")
}

const SEP: char = '\u{1f}';
const FMT: &str = "--format=%x1e%H%x1f%h%x1f%an%x1f%ae%x1f%aI%x1f%s";

fn parse_log(out: &str, with_patch: bool) -> Vec<Commit> {
    out.split('\u{1e}')
        .filter(|r| !r.trim().is_empty())
        .filter_map(|rec| {
            let (head, rest) = rec.split_once('\n').unwrap_or((rec, ""));
            let f: Vec<&str> = head.split(SEP).collect();
            if f.len() < 6 {
                return None;
            }
            let mut c = Commit { hash: f[0].into(), short: f[1].into(), author: f[2].into(), email: f[3].into(), date: f[4].into(), subject: f[5].into(), ..Default::default() };
            // --name-status / --name-only after the header: the path in that commit.
            for l in rest.lines() {
                let t = l.trim();
                if t.is_empty() {
                    continue;
                }
                if with_patch {
                    break;
                }
                let name = t.rsplit('\t').next().unwrap_or(t);
                c.path = Some(name.to_string());
                break;
            }
            if with_patch {
                c.patch = rest.trim_start_matches('\n').to_string();
            }
            Some(c)
        })
        .collect()
}

/// Commits that changed `file` (renames followed) or anything in a folder,
/// newest first.
pub fn file_log(file: &Path, max: usize) -> Result<Vec<Commit>, String> {
    let repo = root(file).ok_or("not in a Git repository")?;
    let n = format!("-n{max}");
    let r = rel(&repo, file);
    let r = if r.is_empty() { ".".to_string() } else { r };
    let mut args = vec!["log", "--name-only", &n, FMT];
    if file.is_file() {
        args.insert(1, "--follow");
    }
    args.extend(["--", &r]);
    let out = git(&repo, &args, None)?;
    let mut v = parse_log(&out, false);
    if !file.is_file() {
        // A folder: the commit diff is filtered by the folder, not by one file in it.
        for c in &mut v {
            c.path = Some(r.clone());
        }
    }
    Ok(v)
}

/// `file` relative to its repository (git's spelling).
pub fn relative(repo: &Path, file: &Path) -> String {
    rel(repo, file)
}

/// Commits that changed lines `from..=to` (1-based) of `file`, with the
/// patch of those lines in each.
pub fn line_log(file: &Path, from: u32, to: u32, max: usize) -> Result<Vec<Commit>, String> {
    let repo = root(file).ok_or("not in a Git repository")?;
    let range = format!("-L{from},{to}:{}", rel(&repo, file));
    let n = format!("-n{max}");
    let out = git(&repo, &["log", &n, FMT, &range], None)?;
    Ok(parse_log(&out, true))
}

/// Who last changed each line. `contents`: the editor's text (unsaved edits
/// show as not committed), else the file on disk.
pub fn blame(file: &Path, contents: Option<&str>) -> Result<Vec<BlameLine>, String> {
    let repo = root(file).ok_or("not in a Git repository")?;
    let r = rel(&repo, file);
    let out = match contents {
        Some(c) => git(&repo, &["blame", "--porcelain", "--contents", "-", "--", &r], Some(c))?,
        None => git(&repo, &["blame", "--porcelain", "--", &r], None)?,
    };
    // Porcelain: a header per line "<hash> <orig> <final> [<n>]", commit
    // details the first time a hash appears, then "\t<line text>".
    let mut info: std::collections::HashMap<String, (String, i64, String)> = std::collections::HashMap::new();
    let mut out_lines = vec![];
    let mut cur: Option<(String, u32)> = None;
    let mut fields = (String::new(), 0i64, String::new());
    for l in out.lines() {
        if let Some(text) = l.strip_prefix('\t') {
            let _ = text;
            if let Some((hash, line)) = cur.take() {
                let e = info.entry(hash.clone()).or_insert_with(|| fields.clone()).clone();
                let uncommitted = hash.chars().all(|c| c == '0');
                out_lines.push(BlameLine { line, uncommitted, author: if uncommitted { "You".into() } else { e.0 }, time: e.1, summary: if uncommitted { "Not committed yet".into() } else { e.2 }, hash });
            }
            continue;
        }
        let mut parts = l.split(' ');
        let first = parts.next().unwrap_or("");
        if first.len() == 40 && first.chars().all(|c| c.is_ascii_hexdigit()) {
            let fin = parts.nth(1).and_then(|x| x.parse().ok()).unwrap_or(0);
            if let Some(e) = info.get(first) {
                fields = e.clone();
            } else {
                fields = (String::new(), 0, String::new());
            }
            cur = Some((first.to_string(), fin));
        } else if let Some(v) = l.strip_prefix("author ") {
            fields.0 = v.to_string();
        } else if let Some(v) = l.strip_prefix("author-time ") {
            fields.1 = v.trim().parse().unwrap_or(0);
        } else if let Some(v) = l.strip_prefix("summary ") {
            fields.2 = v.to_string();
            if let Some((h, _)) = &cur {
                info.insert(h.clone(), fields.clone());
            }
        }
    }
    Ok(out_lines)
}

/// The file's text at a revision (`path` as it was named in that commit).
pub fn show(repo: &Path, rev: &str, path: &str) -> Result<String, String> {
    git(repo, &["show", &format!("{rev}:{path}")], None)
}

/// The patch of one file in one commit (against its first parent).
pub fn commit_diff(repo: &Path, rev: &str, path: &str) -> Result<String, String> {
    let out = git(repo, &["show", "--format=", "-M", rev, "--", path], None)?;
    // A rename: git shows nothing under the new path alone — ask without the path filter.
    if out.trim().is_empty() {
        return git(repo, &["show", "--format=", "-M", "--stat", "-p", rev], None);
    }
    Ok(out)
}

/// The full commit message and stats.
pub fn commit_details(repo: &Path, rev: &str) -> Result<String, String> {
    git(repo, &["show", "--stat", "--format=commit %H%nAuthor: %an <%ae>%nDate:   %aI%n%n%B", rev], None)
}

/// "3 days ago"-style age of a unix time.
pub fn age(time: i64, now: i64) -> String {
    let d = (now - time).max(0);
    match d {
        0..=59 => "just now".into(),
        60..=3599 => format!("{} min ago", d / 60),
        3600..=86_399 => format!("{} h ago", d / 3600),
        86_400..=2_591_999 => format!("{} days ago", d / 86_400),
        2_592_000..=31_535_999 => format!("{} months ago", d / 2_592_000),
        _ => format!("{} years ago", d / 31_536_000),
    }
}

/// `2026-11-27T08:40:12+07:00` → `2026-11-27 08:40`.
pub fn short_date(iso: &str) -> String {
    iso.get(..16).map(|s| s.replace('T', " ")).unwrap_or_else(|| iso.to_string())
}

/// A linked worktree (`git worktree add`): a checkout of its own, of a
/// repository whose main checkout is elsewhere. Its `.git` is a file
/// `gitdir: <main>/.git/worktrees/<name>`; that folder's `commondir` leads
/// back to the repository's `.git`.
#[derive(Clone, Debug, PartialEq)]
pub struct Linked {
    /// The worktree's top folder (the one holding the `.git` file).
    pub top: PathBuf,
    /// The main checkout's folder.
    pub main: PathBuf,
    /// The worktree's name in the repository (`.git/worktrees/<name>`).
    pub name: String,
    /// `<main>/.git/worktrees/<name>`: its HEAD, index, locks.
    pub git_dir: PathBuf,
}

impl Linked {
    /// The repository's name: the main checkout's folder name.
    pub fn repository(&self) -> String {
        self.main.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| self.main.display().to_string())
    }

    /// The branch checked out in the worktree now (None: a detached HEAD).
    /// Read from its HEAD file: cheap enough to ask whenever it is shown.
    pub fn branch(&self) -> Option<String> {
        head_branch(&self.git_dir)
    }

    /// `kernway-lang [phase7] · worktree of /…/kernway-lang` — the title's
    /// and the project switcher's words for it.
    pub fn label(&self) -> String {
        let branch = self.branch().unwrap_or_else(|| "detached HEAD".into());
        format!("{} [{branch}] · worktree of {}", self.repository(), self.main.display())
    }
}

/// The branch a git dir's HEAD names (`ref: refs/heads/x` → `x`).
pub fn head_branch(git_dir: &Path) -> Option<String> {
    let head = std::fs::read_to_string(git_dir.join("HEAD")).ok()?;
    head.trim().strip_prefix("ref: refs/heads/").map(str::to_string)
}

/// The linked worktree `path` is in, if it is one — None in a main
/// checkout, a plain clone, a submodule (its `.git` file leads to
/// `.git/modules/…`, not `worktrees/`) or outside git. Reads the files git
/// writes (no `git` run: the title asks it).
pub fn linked_worktree(path: &Path) -> Option<Linked> {
    let start = if path.is_dir() { path } else { path.parent()? };
    // The nearest `.git`: a folder there means a main checkout.
    let top = start.ancestors().find(|a| a.join(".git").exists())?;
    let dot_git = top.join(".git");
    if dot_git.is_dir() {
        return None;
    }
    let text = std::fs::read_to_string(&dot_git).ok()?;
    let gd = text.lines().find_map(|l| l.strip_prefix("gitdir:"))?.trim();
    let git_dir = if Path::new(gd).is_absolute() { PathBuf::from(gd) } else { top.join(gd) };
    let git_dir = git_dir.canonicalize().unwrap_or(git_dir);
    // `<common>/worktrees/<name>`; `commondir` (usually `../..`) says where `<common>` is.
    let name = git_dir.file_name()?.to_string_lossy().into_owned();
    if git_dir.parent()?.file_name()? != "worktrees" {
        return None;
    }
    let common = match std::fs::read_to_string(git_dir.join("commondir")) {
        Ok(c) if Path::new(c.trim()).is_absolute() => PathBuf::from(c.trim()),
        Ok(c) => git_dir.join(c.trim()),
        Err(_) => git_dir.parent()?.parent()?.to_path_buf(),
    };
    let common = common.canonicalize().unwrap_or(common);
    // A bare repository's worktrees have no main checkout: the repository itself stands for it.
    let main = if common.file_name().is_some_and(|n| n == ".git") { common.parent()?.to_path_buf() } else { common };
    Some(Linked { top: top.to_path_buf(), main, name, git_dir })
}

/// The linked worktrees of `root`'s own repository that lie inside `root`
/// (`.claude/worktrees/x`, `wt/feat`): the same code once more, so the code
/// index and the searches of `root` leave them out. Not `root` itself when
/// it is one, nor submodules and other repositories (this repository does not
/// list them). Reads git's records (`<common>/worktrees/<name>/gitdir`), no
/// `git` run. Paths as `root` is written.
pub fn worktrees_inside(root: &Path) -> Vec<PathBuf> {
    let find = || -> Option<Vec<PathBuf>> {
        let top = root.ancestors().find(|a| a.join(".git").exists())?;
        let dot_git = top.join(".git");
        let git_dir = if dot_git.is_dir() {
            dot_git
        } else {
            let text = std::fs::read_to_string(&dot_git).ok()?;
            top.join(text.lines().find_map(|l| l.strip_prefix("gitdir:"))?.trim())
        };
        let linked = std::fs::read_to_string(git_dir.join("commondir")).ok();
        let common = linked.as_ref().map(|c| git_dir.join(c.trim())).unwrap_or_else(|| git_dir.clone());
        // A bare repository with its worktrees beside it (`shop/.bare`,
        // `shop/main`, `shop/feat`): `shop` has no code but theirs.
        // (`git sparse-checkout` moves the setting to `config.worktree`.)
        let bare = || ["config", "config.worktree"].iter().any(|f| std::fs::read_to_string(common.join(f)).is_ok_and(|c| c.lines().any(|l| l.split_whitespace().collect::<String>().eq_ignore_ascii_case("bare=true"))));
        if linked.is_none() && bare() {
            return None;
        }
        let real = root.canonicalize().ok()?;
        let mut v: Vec<PathBuf> = std::fs::read_dir(common.join("worktrees"))
            .ok()?
            .flatten()
            .filter_map(|e| {
                // The worktree's `.git` file, absolute or from this folder.
                let at = std::fs::read_to_string(e.path().join("gitdir")).ok()?;
                let wt = e.path().join(at.trim()).parent()?.canonicalize().ok()?;
                let inside = wt.strip_prefix(&real).ok()?;
                (!inside.as_os_str().is_empty()).then(|| root.join(inside))
            })
            .collect();
        v.sort();
        Some(v)
    };
    find().unwrap_or_default()
}

/// [`worktrees_inside`] as paths from `root`, `/`-separated (for people and agents).
pub fn worktrees_inside_rel(root: &Path) -> Vec<String> {
    worktrees_inside(root).iter().filter_map(|w| Some(w.strip_prefix(root).ok()?.to_string_lossy().replace('\\', "/"))).collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Purpose: W1 — a linked worktree is known as one (main path, name,
    /// branch), from its top folder or a folder inside it; a plain clone
    /// and the main checkout are not worktrees.
    /// Input: a repo on `main`, `git worktree add -b feat <tmp>/wt`, and a
    /// `git clone` of it, all in a temp dir.
    /// Expected: wt → Linked { main: repo, name: "wt", branch "feat" } (also
    /// from wt/sub); after `git switch -c other` in wt the branch reads
    /// "other"; repo and the clone → None.
    #[test]
    fn linked_worktree_is_known() {
        let dir = std::env::temp_dir().join(format!("kw-git-wt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let repo = dir.join("lang");
        std::fs::create_dir_all(&repo).unwrap();
        run(&repo, &["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("a.txt"), "a\n").unwrap();
        run(&repo, &["add", "."]);
        run(&repo, &["commit", "-q", "-m", "first"]);
        let wt = dir.join("wt");
        run(&repo, &["worktree", "add", "-q", "-b", "feat", wt.to_str().unwrap()]);
        std::fs::create_dir_all(wt.join("sub")).unwrap();
        run(&dir, &["clone", "-q", repo.to_str().unwrap(), dir.join("clone").to_str().unwrap()]);

        let canon = |p: &Path| p.canonicalize().unwrap();
        let l = linked_worktree(&wt).expect("wt is a linked worktree");
        assert_eq!(canon(&l.main), canon(&repo));
        assert_eq!(canon(&l.top), canon(&wt));
        assert_eq!(l.name, "wt");
        assert_eq!(l.repository(), "lang");
        assert_eq!(l.branch().as_deref(), Some("feat"));
        assert!(l.label().starts_with("lang [feat] · worktree of ") && l.label().ends_with("lang"), "{}", l.label());
        assert_eq!(linked_worktree(&wt.join("sub")).map(|l| l.name), Some("wt".into()), "from a folder inside it");
        run(&wt, &["switch", "-q", "-c", "other"]);
        assert_eq!(l.branch().as_deref(), Some("other"), "the branch is read as it is now");
        assert_eq!(linked_worktree(&repo), None, "the main checkout");
        assert_eq!(linked_worktree(&dir.join("clone")), None, "a plain clone");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Purpose: W4 — which worktrees inside a project are the project twice.
    /// Input: `nested_checkouts`; its worktree, a folder of it and its other
    /// repository as the root; a bare repository with its worktrees beside it.
    /// Expected: both of the project's own (the hidden one too), not the
    /// other repository's nor the submodule; none inside the worktree; from
    /// `wt`, the one in it; the other repository's is outside it; none for
    /// the bare one's folder, whose only code they are.
    #[test]
    fn worktrees_inside_a_project_are_its_own_only() {
        let root = nested_checkouts("inside");
        assert_eq!(worktrees_inside_rel(&root), [".claude/worktrees/x", "wt/feat"]);
        assert_eq!(worktrees_inside(&root.join("wt/feat")), Vec::<PathBuf>::new());
        assert_eq!(worktrees_inside_rel(&root.join("wt")), ["feat"]);
        assert_eq!(worktrees_inside(&root.join("vendor/lib")), Vec::<PathBuf>::new());
        assert_eq!(worktrees_inside(&root.join("sub")), Vec::<PathBuf>::new());
        assert_eq!(worktrees_inside(root.parent().unwrap()), Vec::<PathBuf>::new(), "not in a repository");
        let bare = root.parent().unwrap().join("bare");
        std::fs::create_dir_all(&bare).unwrap();
        run(&bare, &["clone", "-q", "--bare", root.to_str().unwrap(), ".bare"]);
        std::fs::write(bare.join(".git"), "gitdir: ./.bare\n").unwrap();
        run(&bare, &["worktree", "add", "-q", "main"]);
        assert_eq!(worktrees_inside(&bare), Vec::<PathBuf>::new(), "the only code there is");
        // `git sparse-checkout` moves `bare = true` to `config.worktree`.
        run(&bare.join("main"), &["sparse-checkout", "init"]);
        assert_eq!(worktrees_inside(&bare), Vec::<PathBuf>::new(), "still the only code there is");
        let _ = std::fs::remove_dir_all(root.parent().unwrap());
    }

    /// A project with, inside it: linked worktrees of its own (`wt/feat`,
    /// and `.claude/worktrees/x`, in a hidden folder), an unrelated
    /// repository (`vendor/lib`) with a worktree of its own
    /// (`vendor/lib-wt`) and a submodule (`sub`). Each holds `total.py`,
    /// declaring `total`. Its root.
    pub(crate) fn nested_checkouts(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("kw-nested-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let make = |p: &Path| {
            std::fs::create_dir_all(p).unwrap();
            run(p, &["init", "-q", "-b", "main"]);
            std::fs::write(p.join("total.py"), "def total():\n    return 1\n").unwrap();
            run(p, &["add", "."]);
            run(p, &["commit", "-q", "-m", "first"]);
        };
        let root = dir.join("shop");
        let other = dir.join("other");
        make(&root);
        make(&other);
        run(&root, &["-c", "protocol.file.allow=always", "submodule", "add", "-q", other.to_str().unwrap(), "sub"]);
        run(&root, &["commit", "-q", "-m", "submodule"]);
        run(&root, &["worktree", "add", "-q", "-b", "feat", "wt/feat"]);
        run(&root, &["worktree", "add", "-q", "-b", "x", ".claude/worktrees/x"]);
        make(&root.join("vendor/lib"));
        run(&root.join("vendor/lib"), &["worktree", "add", "-q", "-b", "y", "../lib-wt"]);
        root.canonicalize().unwrap()
    }

    fn run(dir: &Path, args: &[&str]) {
        let st = studio_sys::process::command("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .env("GIT_AUTHOR_NAME", "Lan")
            .env("GIT_AUTHOR_EMAIL", "lan@example.com")
            .env("GIT_COMMITTER_NAME", "Lan")
            .env("GIT_COMMITTER_EMAIL", "lan@example.com")
            .output()
            .unwrap();
        assert!(st.status.success(), "{args:?}: {}", String::from_utf8_lossy(&st.stderr));
    }

    #[test]
    fn history_blame_and_line_history() {
        let dir = std::env::temp_dir().join(format!("kw-git-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        run(&dir, &["init", "-q", "-b", "main"]);
        let f = dir.join("a.sql");
        std::fs::write(&f, "SELECT 1;\nSELECT 2;\nSELECT 3;\n").unwrap();
        run(&dir, &["add", "."]);
        run(&dir, &["commit", "-q", "-m", "first"]);
        std::fs::write(&f, "SELECT 1;\nSELECT 22;\nSELECT 3;\n").unwrap();
        run(&dir, &["commit", "-q", "-am", "change line 2"]);
        // A rename is followed.
        run(&dir, &["mv", "a.sql", "b.sql"]);
        run(&dir, &["commit", "-q", "-m", "rename"]);
        let b = dir.join("b.sql");
        assert_eq!(root(&b).unwrap().canonicalize().unwrap(), dir.canonicalize().unwrap());
        let log = file_log(&b, 50).unwrap();
        assert_eq!(log.iter().map(|c| c.subject.as_str()).collect::<Vec<_>>(), ["rename", "change line 2", "first"]);
        assert_eq!(log[2].path.as_deref(), Some("a.sql"), "old name in the old commit");
        assert_eq!(log[0].author, "Lan");
        assert_eq!(show(&dir, &log[2].hash, "a.sql").unwrap(), "SELECT 1;\nSELECT 2;\nSELECT 3;\n");
        assert!(commit_diff(&dir, &log[1].hash, "a.sql").unwrap().contains("+SELECT 22;"));
        // Blame with an unsaved edit on line 3.
        let bl = blame(&b, Some("SELECT 1;\nSELECT 22;\nSELECT 333;\n")).unwrap();
        assert_eq!(bl.len(), 3);
        assert_eq!(bl[0].summary, "first");
        assert_eq!(bl[1].summary, "change line 2");
        assert!(bl[2].uncommitted && bl[2].summary == "Not committed yet");
        // History of line 2 only.
        let lines = line_log(&b, 2, 2, 50).unwrap();
        assert_eq!(lines.iter().map(|c| c.subject.as_str()).collect::<Vec<_>>(), ["change line 2", "first"]);
        assert!(lines[0].patch.contains("+SELECT 22;"), "{}", lines[0].patch);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ages() {
        assert_eq!(age(0, 3 * 86_400 + 5), "3 days ago");
        assert_eq!(short_date("2026-11-27T08:40:12+07:00"), "2026-11-27 08:40");
    }
}
