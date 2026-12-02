# kernway studio — rules for working on this repo

These are standing decisions of the project owner. Follow them without being
reminded; check your work against them before reporting it done.

## Before coding

- **A new module starts with a plan:** write the plan (what it does, the
  two ways to configure it, its MCP tools, its tests) and wait for the
  owner's approval before writing code.
- **A new module ships with its test suite** — not done without it:
  scenarios in `tests/fixtures/modules/<module>/*.json` (run by
  `tests/module_suite.rs`) covering each of its MCP tools — the normal
  path, wrong input, the errors it must give — against the real thing
  (Docker, a real browser…); UI acceptance tests for its windows and
  dialogs; in Ultimate also a flow in `selftest/flows/<module>.flow.yaml`
  that drives it through the window. Each case says its purpose, input and
  expected result, and is checked to fail once by breaking the code.

## Windows and dialogs (every one, every time)

- **Always through `src/dialog.rs` (`dialog::show`)** — never a bare
  `egui::Window` for a dialog. Sizes come from `dialog::Size`, buttons from
  `dialog::button` / the footer.
- **Always a native OS window.** A dialog is a real OS window (traffic
  lights on macOS), kept above kernway's main window (child window on macOS,
  owned window on Windows). It is drawn inside the main window only where a
  second window cannot exist (the headless UI tests); there it still looks
  native: macOS → red / yellow / green dots on the left, title centred;
  Windows / Linux → title left, × right. No egui default × on macOS.
- **Laid out by `dialog::form`, sized to its content.** Fields reach the right
  margin, labels on their field's line, one type scale (13 / 12 secondary);
  no hand-picked widths. The UI tests fail on a dialog whose content overflows
  or has to scroll.
- **Centred** over kernway's main window (native) or the screen area
  (embedded). **Every popup dims the UI behind it** — in both modes, the main
  window gets a dark scrim that swallows clicks (`dialog::scrim`); a click on
  it brings the dialog back to the front.
- **Never open an OS window (file/folder picker) while one of our dialogs is
  still up** — close it first, open the picker a frame or two later (it froze
  the app on macOS). Default pickers to the home folder, not Documents
  (macOS asks a privacy permission for Documents).
- **Anatomy:** body with 16 px margins, scrolls when it does not fit; footer
  pinned to the bottom; buttons right-aligned, primary (filled accent)
  right-most; extra actions (Test connection, Copy…) on the footer's left.
- **Keyboard:** the first input has focus when the dialog opens (and again
  after an error such as a wrong password); Enter submits (handle it on the
  field's `lost_focus()` — egui consumes the key); Esc / closing = Cancel.
- **Validation:** missing / wrong fields are marked red with a short reason
  under the field; the primary button stays disabled until the form is valid.
- **Every way a user can reach it:** for anything about leaving / closing,
  check the close button, Cmd+Q, app menu Quit, Dock ▸ Quit (macOS quit
  event), opening another folder; and each answer (primary, Cancel then
  again, the destructive one).
- **UI acceptance tests:** each dialog / flow gets tests in
  `tests/ui_acceptance.rs` (egui_kittest: find by label, click, type, close
  the window) — they run in CI on every OS. A test must fail when the
  behaviour is broken (check by breaking it once).
- **Verify before reporting:** open the dialog in the running app through
  the automation tools, capture it with `screenshot {"window": "<its title>"}`,
  check position, title bar, focus, Enter / Esc, then show the screenshot.

## Menus (every one: menu bar, right-click, navigator, module)

- Every submenu is `chrome::submenu_row`: drawn like the other rows, arrow at the right
  edge, opens on hover or click. Never `ui.menu_button` inside a menu (it draws a framed
  button with the arrow by the text). `ui.menu_button` stays only for a toolbar dropdown.
- One text column per menu, as in IntelliJ: a row with an icon puts it in the icon column
  (`menu_items::chrome_menu_item`, `icons::menu_item`, `nav_tree::item`); a row without
  one leaves that column empty (`menu_items::text_item`, `nav_tree::plain`,
  `chrome::Lead::Gap`). Menus with no icons at all (Main Menu) use `chrome::Lead::Text`.
  Never a bare `ui.button` in a menu that has icon rows.
- Module items go through the same helpers (`App::module_menu_items`), so they look like
  kernway's own.

## Every feature

- **Same look for every language and tool:** colours only through the theme's
  token roles (`Palette::tok`), never per-language colours; same debug views,
  same log rendering, same file-badge style. See `docs/ARCHITECTURE.md`.
- **Two ways to configure** anything (HTTP requests, database connections,
  SFTP…): a file *and* a form (dropdown of the type + the fields it needs) —
  two views of one model, like the Run/Debug configuration dialog.
- **MCP tools in the first version** of each feature (`src/automation/mod.rs`
  + `src/app/automation.rs`), with clear descriptions and the right risk level
  (Read / Edit / Run). Test them through the MCP client.
- **Secrets** (passwords, hosts, tokens) only in the encrypted
  `.kernway/secrets.json` (`src/vault`), never in plain files; agents cannot
  unlock it.
- **kernway framework first:** before adding a library, check
  `~/Documents/GitHub/kernway/crates` (HTTP client, MySQL, PostgreSQL, runtime…)
  and use it if it fits.
- **Test against real services** (Docker for servers and databases), then clean
  up (containers, volumes, images you pulled, build caches) — disk is limited.
- Code and comments in **English**, explaining the *why*; general background
  goes to `docs/KNOWLEDGE.md`.

## Files in `.kernway/`

`project.json` (how the project loads), `launch.json` (run/debug),
`workspace.json` (personal, git-ignored), `secrets.json` (encrypted),
`logs/`, `agent/` (git-ignored). Keep these names.
