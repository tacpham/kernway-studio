# Worktrees: kernway knows them

AI agents work in git worktrees (Claude Code's `isolation: worktree`,
`git worktree add` for a branch per task). Kernway treats every folder as a
project of its own today: it does not know that a folder is a worktree,
of which repository, on which branch, nor that a repository has others.

Seen 2026-12-24: the person opened `wt6c` — a worktree of kernway-lang on
branch `phase7`, in an agent's scratchpad (`git -C kernway-lang worktree
list` lists it beside `wt7` on `s1g1`). Kernway showed it as an unrelated
project; `src/` mentions "worktree" only in a `git restore` flag.

## What is made, each with its test, done when it passes

- [x] W1 A worktree is known as one. Opening a linked worktree (its `.git`
      is a file `gitdir: …/worktrees/<name>`) shows the repository's name,
      the worktree's branch and a mark "worktree of <main path>" in the
      title and the project switcher; the git views work in it as in the
      main checkout. Test: a repo with a linked worktree made in a temp
      dir — opened as a project, it reports main path, branch and that it
      is linked; a plain clone reports none.
- [x] W2 The repository's worktrees in one list: in the Git tool window,
      every worktree of the repository (path, branch, head, changed files,
      ahead/behind the main branch, locked/prunable), with Open in a
      window, Compare with the main branch (a diff view), Remove (asks
      first; refuses with unsaved changes) and Prune. Test: three
      worktrees listed with their branches and counts; remove refuses a
      dirty one.
- [ ] ~~W3~~ **Dropped** (the person rejected sharing the main checkout's
      settings and index with a worktree; only the agent actions'
      permission is inherited, and that is done). Was: A worktree inherits its repository's kernway settings: run
      configurations, the code index's linked folders, and the agent
      actions' permission come from the main checkout's `.kernway/` unless
      the worktree has its own. Test: a run configuration made in main
      shows in a fresh worktree; one made in the worktree stays there.
- [x] W4 Worktrees inside a project are not the project twice: folders
      that are linked worktrees (e.g. `.claude/worktrees/*`,
      `.worktrees/*`) are shown as worktrees, not walked by the code index,
      search or the file watcher of the main project. Test: a project with
      a nested worktree — code_search finds a name once, not twice.
- [ ] W5 Agents and their worktrees: in the agents' view (Events, K5 of
      kernway-studio-ultimate's docs/KERNWAY-FIT.md) each agent shows the
      worktree and branch it works in, when it has one. Test: a sub-agent
      run with a worktree shows its path and branch.
- [ ] ~~W6~~ **Dropped** (the person rejected answering a worktree's calls
      from the main window and sharing its index; the permission alone is
      inherited, done). Was: Tools called on a worktree: an MCP tool given `project` = a
      linked worktree (or a `worktree` argument) works on it from the main
      repository's window — no new empty window, the permission, index
      (only the files that differ re-read), run/debug configurations and
      language servers of the repository. Reported by the kernway-lang
      session 2026-12-24: such a call opened a new empty window,
      agent_actions_allowed=false, the index rebuilt from scratch, no run
      configurations. Test: a call with project = a fresh worktree answers
      from the main window with the repository's run configurations.

## How W1 and W2 are built (for review; ticks are the reviewer's)

- **W1** — `git::linked_worktree(path)` (src/git.rs) reads the files git
  writes: the nearest `.git`; a *file* `gitdir: <common>/worktrees/<name>`
  with that folder's `commondir` → the main checkout. No `git` run, so the
  title can ask; a `.git` folder (main checkout, plain clone) or a submodule's
  `gitdir: …/modules/…` is not a worktree. The branch is read from the
  worktree's own `HEAD` each time it is shown, so a checkout inside it shows.
  `Project::open` keeps it (`Project::worktree`); the window title reads
  `kernway — kernway-lang [phase7] · worktree of /…/kernway-lang — <file>`,
  the toolbar's project switcher `kernway-lang [phase7]` with "Worktree
  "wt6c" of …" and Open Main Checkout in New Window in its menu. The git
  views run `git -C <folder>`, which git resolves for a worktree itself.
  Tests: `git::tests::linked_worktree_is_known`; status, commit and compare
  inside worktrees in `vcs::tests::worktrees_listed_with_counts_and_remove_refuses_dirty`.
- **W2** — `vcs::worktrees(repo)` parses `git worktree list --porcelain`
  (`vcs::parse_worktrees`) and adds per worktree: changed files (`status`)
  and `rev-list --left-right --count <main branch>...HEAD`. The Git tool
  window (bottom) has tabs **Log | Worktrees** (src/modules/git/worktrees.rs);
  the list is read when the tab opens and on Refresh (no timer). Right-click:
  Open in New Window (double-click too), Compare with <main branch>
  (`vcs::compare_with`: merge base → the files now, diff on the right), Copy
  Path, Remove Worktree… (a dialog; refused — greyed with the reason — for
  the main checkout, locked, changed files, the one open in this window,
  and a detached HEAD no ref contains — `for-each-ref --contains` empty —
  whose commits removing would leave on nothing; `vcs::remove_worktree`
  refuses the same on its own and never forces). The dialog says the
  ignored files (.env, local databases, build output) go with the folder
  and how many (`git status --ignored --porcelain`, a folder counts once).
  Nothing runs git while drawing: the list, which entry is this window's
  project, and the Compare diff (held as `Arc<str>`, cut at 2 MB with a
  line saying so) come from worker threads; the MCP tools answer through
  `mcp_wait` the same way.
  Prune in the tab's header. MCP: `git_worktrees` (list, `compare`),
  `git_worktree_prune`, `git_worktree_remove_dialog` (the person confirms);
  `git_state.worktrees`. Tests: `vcs::tests::worktree_porcelain_is_parsed`,
  `vcs::tests::worktrees_listed_with_counts_and_remove_refuses_dirty` (three
  worktrees with branches and counts; a dirty one refused and kept; prune),
  `vcs::tests::remove_refuses_detached_commits_on_no_branch`,
  `modules::git::worktrees::tests::remove_is_refused_for_dirty_main_locked_and_open`,
  `…::remove_dialog_names_ignored_files`, `…::compare_diff_is_capped`.
- **W4** — `git::worktrees_inside(root)` lists the linked worktrees of the
  project's own repository inside it, from git's records
  (`<common>/worktrees/<name>/gitdir`; no `git` run). The code index
  (`codeindex.rs`), Find / Replace in Files and Go to File
  (`search::walked`) do not go into them. (Hidden folders such as
  `.claude/worktrees` were never walked; `wt/feat` was, and gave each name
  twice.) Kept: the worktree that is itself the project, submodules, other
  repositories and their worktrees, and a bare repository's worktrees
  beside it (`shop/.bare`, `shop/main`: the only code there is). Shown by
  `code_index_state.worktrees_not_indexed` and the Code Index dialog.
  Tests: `git::tests::worktrees_inside_a_project_are_its_own_only`,
  `search::tests::a_worktree_inside_the_project_is_not_searched_with_it`,
  `codeindex::tests::a_worktree_inside_the_project_is_not_indexed_with_it`,
  `worktrees_inside_the_project_are_named_and_not_indexed` (ui_acceptance).

## Order

W1 and W2 now (git views and the title: nothing else is editing them).
W3 and W6 are dropped (see above). W4 after the
`.kwl` index work, W5 after the Events work — each of those touches the
same files.
