# Git

## How to use

Commit, push, pull and read history without leaving the editor.

* **⌘0** — the **Commit** window: the changed files (tick what goes in), the message, Commit / Commit and Push; branches, stash, rollback; merge conflicts with *Ours / Theirs / Resolve…*.
* **⌘K** Commit…, **⇧⌘K** Push… (shows the commits and where they go), **⌘T** Update Project (pull).
* The **Git** window: history of a file, a folder or the selected lines; **Annotate** shows who changed each line, in the gutter.

<!-- GENERATED below by scripts/module-docs.py from the running kernway: do not edit by hand -->

## Where to find it

* **Commit — changes, branches, push  ⌘0** — tool window, left side
* **Git — history, annotate** — tool window, bottom side
* Git ▸ **Commit…** · `⌘K`
* Git ▸ **Push…** · `⇧⌘K`
* Git ▸ **Update Project** · `⌘T`
* Git ▸ **Commit Tool Window** · `⌘0`

## For agents (MCP)

Every action above is also a tool, so an agent connected to kernway can do it. State: `git_state`. Read tools only look; Edit tools change files or settings; Run tools start something.

| Tool | Risk | What it does |
|---|---|---|
| `git_state` | Read | The git module: the Commit window (open, repository, branch, the changes listed and ticked, the message, a Git action running, the last action's outcome) and the Git history window (what it shows, the commits listed). |
| `git_status` | Read | The project's Git status: branch, upstream, ahead / behind, merge or rebase in progress, and the changed files (M modified, A added, D deleted, R renamed, U untracked, C conflicted). |
| `git_commit` | Edit | Commit, as the Commit window does: `files` (relative paths; default: every changed tracked file, not untracked ones), `message`, `amend`. Saves open files first. |
| `git_push` | Run | Push the current branch (no upstream yet: to origin, and set it). force=true is --force-with-lease. |
| `git_pull` | Run | Update Project: pull the current branch's upstream (open files saved first; what is not committed goes to Local History). |
| `git_branch` | Edit | Branches: action list \| checkout \| create \| delete \| merge (into the current one) \| rebase (the current one onto it); `name`; `remote`=true checks a remote branch out tracking it. |
| `git_history` | Read | Commits that changed a file (renames followed) or a folder, newest first — or, with from_line/to_line (1-based), only the commits that changed those lines, each with the patch of those lines (git log -L). show=true also opens the Git window on it. |
| `git_blame` | Read | Who last changed each line of a file and in which commit (git blame on the editor's text, so unsaved lines show as not committed). Optional from_line/to_line. show=true turns the annotate column on in the editor. |
| `git_show` | Read | One commit: its message and stats and the change of `path` in it (or of every file without path); with content=true, the whole file as it was in that commit instead. |
| `git_commit_window` | Read | Open (or close) the Commit tool window; focus_message=true opens it with the message field focused (⌘K). |
| `git_push_dialog` | Read | Show the Push dialog (the commits that would be pushed) for the person to confirm. |
| `git_rollback_dialog` | Read | Ask the person to roll back the ticked (or selected) changes of the Commit window. |
| `git_annotate` | Read | Turn the annotate (git blame) column on or off for a file in the editor (it opens the file). |
| `git_history_window` | Read | Show a file's or folder's history in the Git window (from_line/to_line, 1-based: of those lines only). |

_Module `git` 1.0.0._
