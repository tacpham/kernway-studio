//! UI acceptance tests: the real app, driven like a user would — find a button
//! by its name, click it, type, close the window — through AccessKit
//! (egui_kittest), headless, on every OS in CI.
//!
//! Covered here (quick sessions, see src/app/scratch.rs):
//! * HTTP / Database open with no project → a quick session, HTTP on Manual;
//! * leaving an untouched session (close button, Cmd+Q / Quit) → no question,
//!   folder removed;
//! * leaving with work in memory (edited Manual request) → "Save Quick
//!   Session?" — via the close button, Cmd+Q / Dock ▸ Quit (macOS), and
//!   opening another folder; Cancel keeps it and asks again next time;
//!   Don't Save removes it and lets the window close;
//! * Save… → the request is written to `requests.http` in the chosen folder;
//!   with a database connection, a master password is asked and the saved
//!   `secrets.json` opens with it (and holds no plain password).
//!
//!
//! SQL editor (src/modules/db/sql_editor.rs): a PL/SQL file gets the connection /
//! Run / Simulate toolbar and a tables summary; Simulate… lists the file's
//! procedures and functions with their parameters and starts a simulated
//! debug session with them.
//!
//!
//! Database (src/modules/db: nav.rs, panel.rs, complete.rs): connections
//! grouped in folders with their environment; a change on production is
//! confirmed before it runs; leaving with uncommitted changes asks Commit /
//! Roll Back / Cancel; completion lists the cached object names; Spec / Body
//! switch between a package's two files.
//!
//! Each test gets its own HOME (scratch sessions, settings); kittest has one
//! window, so egui draws the dialogs inside it (the app itself always opens
//! them as OS windows). The OS folder picker is answered by `KERNWAY_TEST_PICK_FOLDER`.

#![allow(clippy::disallowed_methods)] // a test starts its tools itself (no window to keep quiet)

use eframe::egui::{self, ViewportCommand, ViewportEvent, ViewportId};
use egui_kittest::kittest::{By, Queryable};
use egui_kittest::Harness;
use kernway::app::App;
use std::path::PathBuf;
use std::sync::Mutex;
#[path = "support/db.rs"]
mod db_support;
use db_support::DbTest;

/// Tests share process-wide environment variables: one at a time.
static ENV: Mutex<()> = Mutex::new(());

struct Ui {
    harness: Harness<'static, App>,
    home: PathBuf,
}

/// Times to look again within a minute: a test waits by the clock, not by a
/// number of frames (3 s of them were too few while other programs built).
fn a_minute() -> impl Iterator<Item = ()> {
    let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
    std::iter::from_fn(move || (std::time::Instant::now() < end).then_some(()))
}

impl Ui {
    /// A fresh app with an empty home folder and nothing open (welcome screen).
    fn start(name: &str) -> Self {
        let home = std::env::temp_dir().join(format!("kw-ui-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        // SAFETY: tests holding ENV are the only ones touching the environment.
        unsafe {
            for k in ["HOME", "USERPROFILE", "APPDATA", "XDG_CONFIG_HOME"] {
                std::env::set_var(k, &home);
            }
            // The person's real keychain is never touched: "remembered" keys go here.
            std::env::set_var("KERNWAY_KEYCHAIN", home.join("keychain"));
            std::env::remove_var("KERNWAY_TEST_PICK_FOLDER");
            // Schemas only from what a test keeps for them (no network in tests).
            std::env::set_var("KERNWAY_OFFLINE", "1");
            // No real docker (a test that wants one points this at a fake).
            std::env::set_var("KERNWAY_DOCKER", home.join("no-docker"));
            // No real Claude Code (the Agent window would start it).
            std::env::set_var("KERNWAY_CLAUDE", home.join("no-claude"));
            // (Left by a test that failed: the next ones got the chat view.)
            std::env::remove_var("KERNWAY_CLAUDE_SDK_CHAT");
        }
        #[cfg(target_os = "macos")]
        kernway::macos_quit::reset();
        let harness = Harness::builder()
            .with_size(egui::vec2(1280.0, 800.0))
            // ⌘ ⇧ in macOS shortcut labels come from the system font in the
            // real app; the headless harness has only the bundled fonts.
            .allow_missing_glyphs()
            .build_eframe(|cc| App::new(cc, vec![]));
        let mut ui = Self { harness, home };
        ui.frames(4);
        ui
    }

    fn frames(&mut self, n: usize) {
        self.harness.run_steps(n);
    }

    /// Frames until `done`; false after a minute. By the clock, not a number
    /// of frames: a program just written takes seconds to start on a busy
    /// machine (macOS checks it first).
    fn until(&mut self, mut done: impl FnMut(&mut Self) -> bool) -> bool {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
        loop {
            self.frames(1);
            if done(self) {
                return true;
            }
            if std::time::Instant::now() > end {
                return false;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    fn click(&mut self, label: &str) {
        self.harness.get_by_label(label).click();
        self.frames(4);
    }

    /// Click the button with exactly this label (dialog buttons share words with titles).
    fn button(&mut self, label: &str) {
        self.harness.get(By::new().role(egui::accesskit::Role::Button).label(label)).click();
        self.frames(4);
    }

    /// Click the first node whose label contains `part`.
    fn click_part(&mut self, part: &str) {
        self.harness.query_all_by_label_contains(part).next().unwrap_or_else(|| panic!("nothing labelled …{part}…")).click();
        self.frames(4);
    }

    fn has(&self, label_part: &str) -> bool {
        self.harness.query_all_by_label_contains(label_part).next().is_some()
    }

    /// The text field currently holding `value`.
    fn field<'a>(&'a self, value: &'a str) -> egui_kittest::Node<'a> {
        self.harness.get(By::new().role(egui::accesskit::Role::TextInput).value(value))
    }

    fn has_field(&self, value: &str) -> bool {
        self.harness.query(By::new().role(egui::accesskit::Role::TextInput).value(value)).is_some()
    }

    fn scratch_dirs(&self) -> Vec<PathBuf> {
        std::fs::read_dir(self.home.join(".kernway-studio/scratch")).map(|rd| rd.flatten().map(|e| e.path()).collect()).unwrap_or_default()
    }

    /// The user clicks the window's close button (or Alt+F4 / Ctrl+W on the frame).
    fn close_window(&mut self) {
        self.harness.input_mut().viewports.entry(ViewportId::ROOT).or_default().events.push(ViewportEvent::Close);
        self.harness.step();
    }

    /// Did the last frame ask the OS to keep the window open / close it?
    fn sent(&self, want: &ViewportCommand) -> bool {
        self.harness.output().viewport_output.get(&ViewportId::ROOT).is_some_and(|v| v.commands.contains(want))
    }

    /// Open HTTP from the tool stripe and change the Manual request's URL.
    fn edit_manual_request(&mut self) {
        self.click("HTTP — requests (.http files and forms), load tests");
        let url = self.field("http://localhost:8080/");
        url.focus();
        url.type_text("api/orders");
        self.frames(4);
    }
}

impl Drop for Ui {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.home);
        // Every dialog this test opened was balanced: its content fit (no
        // scroll bar at its size, nothing wider than the dialog).
        let problems = kernway::dialog::layout_problems();
        if !problems.is_empty() && !std::thread::panicking() {
            panic!("dialog layout:\n{}", problems.join("\n"));
        }
    }
}

#[test]
fn http_with_no_project_starts_a_quick_session_on_the_manual_form() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("http");
    assert!(ui.scratch_dirs().is_empty());
    ui.click("HTTP — requests (.http files and forms), load tests");
    assert_eq!(ui.scratch_dirs().len(), 1, "a quick session folder");
    assert!(ui.has_field("http://localhost:8080/"), "the request form is shown");
    assert!(ui.has("HTTP Request"), "as a tab in the centre (the biggest area)");
    assert!(!ui.has("HTTP — send requests, load tests"), "no HTTP window at the bottom any more");
}

#[test]
fn database_with_no_project_needs_no_master_password() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("db");
    assert!(!ui.has("Database — connections, SQL console"), "one Database button only: the navigator");
    ui.click("Database Navigator — connections by folder, tables, packages…");
    assert_eq!(ui.scratch_dirs().len(), 1);
    assert!(!ui.has("Master Password"), "no password dialog for a quick session");
    assert!(ui.has("New connection"), "connections can be created right away");
}

#[test]
fn closing_an_untouched_quick_session_asks_nothing_and_removes_it() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("untouched");
    ui.click("HTTP — requests (.http files and forms), load tests");
    ui.close_window();
    ui.frames(2);
    assert!(!ui.has("Save Quick Session?"));
    assert!(!ui.sent(&ViewportCommand::CancelClose), "the window may close");
    assert!(ui.scratch_dirs().is_empty(), "folder removed");
}

#[test]
fn closing_with_unsaved_work_asks_cancel_keeps_it_dont_save_removes_it() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("close");
    ui.edit_manual_request();
    ui.close_window();
    assert!(ui.sent(&ViewportCommand::CancelClose), "closing is held back");
    ui.frames(3);
    assert!(ui.has("Save Quick Session?"));
    assert!(ui.has("HTTP request in the Manual form"), "says what would be lost");
    // Cancel: nothing lost, and the next close asks again.
    ui.click("Cancel");
    assert!(!ui.has("Save Quick Session?"));
    assert_eq!(ui.scratch_dirs().len(), 1);
    ui.close_window();
    ui.frames(3);
    assert!(ui.has("Save Quick Session?"), "asks again");
    // Don't Save: folder gone, the window is told to close.
    ui.harness.get_by_label("Don't Save").click();
    ui.harness.step();
    assert!(ui.sent(&ViewportCommand::Close));
    assert!(ui.scratch_dirs().is_empty());
}

/// Cmd+Q, the app menu's Quit and Dock ▸ Quit reach the app as AppKit's
/// "should the app quit?", not as a window close.
#[cfg(target_os = "macos")]
#[test]
fn quitting_on_macos_asks_too() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("cmdq");
    // Nothing open: quitting is not held back.
    assert!(kernway::macos_quit::quit_requested());
    ui.edit_manual_request();
    assert!(!kernway::macos_quit::quit_requested(), "quit cancelled while work is unsaved");
    ui.frames(3);
    assert!(ui.has("Save Quick Session?"));
    ui.harness.get_by_label("Don't Save").click();
    ui.harness.step();
    assert!(kernway::macos_quit::quit_requested(), "answered: the quit goes through");
    assert!(ui.scratch_dirs().is_empty());
}

#[test]
fn opening_another_folder_asks_first() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("switch");
    let other = ui.home.join("other");
    std::fs::create_dir_all(&other).unwrap();
    ui.edit_manual_request();
    // Through the same path as File ▸ Open Folder / the project switcher.
    ui.harness.state_mut().open_folder_for_test(other.clone());
    ui.frames(3);
    assert!(ui.has("Before another folder opens"));
    ui.click("Don't Save");
    assert!(ui.scratch_dirs().is_empty());
    assert_eq!(ui.harness.state().project_root_for_test().as_deref(), Some(other.canonicalize().unwrap().as_path()));
}

#[test]
fn save_writes_the_manual_request_into_the_chosen_folder() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("save");
    let target = ui.home.join("kept");
    std::fs::create_dir_all(&target).unwrap();
    unsafe { std::env::set_var("KERNWAY_TEST_PICK_FOLDER", &target) };
    ui.edit_manual_request();
    ui.close_window();
    ui.frames(3);
    ui.click("Save…");
    ui.frames(4);
    let http = std::fs::read_to_string(target.join("requests.http")).expect("requests.http written");
    assert!(http.contains("GET http://localhost:8080/api/orders"), "{http}");
    assert!(ui.scratch_dirs().is_empty(), "quick session removed after saving");
}

#[test]
fn save_with_a_connection_asks_a_master_password_and_encrypts_with_it() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("secrets");
    let target = ui.home.join("kept");
    std::fs::create_dir_all(&target).unwrap();
    unsafe { std::env::set_var("KERNWAY_TEST_PICK_FOLDER", &target) };
    ui.click("Database Navigator — connections by folder, tables, packages…");
    ui.harness.state_mut().db_connection_for_test("shop", "127.0.0.1", 3306, "root", "p@ss-SECRET");
    ui.frames(2);
    ui.close_window();
    ui.frames(3);
    assert!(ui.has("database connections"));
    ui.click("Save…");
    ui.frames(4);
    assert!(ui.has("Set Master Password"), "a real password before the secrets leave the quick session");
    let pw = "lantern river coffee bicycle";
    let fields = ui.harness.get_all_by_role(egui::accesskit::Role::PasswordInput).collect::<Vec<_>>();
    assert_eq!(fields.len(), 2, "password + repeat");
    for f in &fields {
        f.focus();
        f.type_text(pw);
    }
    drop(fields);
    ui.frames(3);
    ui.click("Set");
    ui.frames(4);
    let dir = target.join(".kernway");
    let raw = std::fs::read_to_string(dir.join(kernway::vault::FILE)).expect("secrets.json saved");
    assert!(!raw.contains("p@ss-SECRET"), "no plain password on disk");
    let v = kernway::vault::Vault::open(&dir, pw).expect("opens with the new master password");
    assert_eq!(v.doc["connections"][0]["name"], "shop");
    assert!(ui.scratch_dirs().is_empty());
}

/// The vault module: a locked project asks for its master password; a wrong
/// one is refused in place; File and the status bar lock and unlock it again;
/// agents see the state and can only open the dialog for the person.
#[test]
fn a_locked_project_is_unlocked_locked_and_unlocked_again() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("vault");
    let proj = ui.home.join("locked");
    let dir = proj.join(".kernway");
    std::fs::create_dir_all(&dir).unwrap();
    let pw = "lantern river coffee bicycle";
    let mut v = kernway::vault::Vault::create(pw).unwrap();
    v.doc["connections"] = serde_json::json!([{ "name": "shop", "type": "mysql", "host": "127.0.0.1", "port": 3306, "user": "root", "password": "x" }]);
    v.save(&dir).unwrap();
    ui.harness.state_mut().open_folder_for_test(proj.clone());
    ui.frames(4);
    assert!(ui.has("Unlock Project Settings"), "asked on open");
    assert_eq!(mcp(&mut ui, "vault_state", serde_json::json!({})).unwrap()["dialog"]["kind"], "unlock");
    let typed = |ui: &mut Ui, text: &str| {
        let f = ui.harness.get_by_role(egui::accesskit::Role::PasswordInput);
        f.focus();
        f.type_text(text);
        ui.frames(2);
    };
    typed(&mut ui, "not it at all");
    ui.click("Unlock");
    ui.frames(3);
    assert!(ui.has("Wrong master password — try again."), "refused in place");
    assert_eq!(mcp(&mut ui, "vault_state", serde_json::json!({})).unwrap()["status"], "locked");
    // Declined: the source opens, the status bar offers to unlock later.
    ui.click("Open without settings");
    ui.frames(3);
    assert!(!ui.has("Unlock Project Settings"));
    assert_eq!(mcp(&mut ui, "vault_state", serde_json::json!({})).unwrap()["status"], "opened without");
    ui.click_part("Settings locked");
    ui.frames(3);
    assert!(ui.has("Unlock Project Settings"), "the status bar item asks again");
    typed(&mut ui, pw);
    ui.click("Unlock");
    ui.frames(3);
    assert!(!ui.has("Unlock Project Settings"));
    assert!(!ui.has("Settings locked"));
    assert_eq!(mcp(&mut ui, "vault_state", serde_json::json!({})).unwrap()["status"], "unlocked");
    // File ▸ Lock project settings.
    ui.click("Main Menu");
    ui.harness.get_by_label("File").hover();
    ui.frames(4);
    assert!(ui.has("Change master password…"));
    ui.click_part("Lock project settings");
    ui.frames(3);
    assert!(ui.has("Settings locked"));
    // An agent can't type the password: it opens the dialog for the person.
    assert!(mcp(&mut ui, "vault_set_password_dialog", serde_json::json!({})).is_err(), "it has one already");
    assert_eq!(mcp(&mut ui, "vault_unlock_dialog", serde_json::json!({})).unwrap()["shown"], "Unlock Project Settings");
    ui.frames(2);
    assert!(ui.has("Unlock Project Settings"));
}

/// The docker module, on a fake `docker`: the status bar counts the running
/// services, Services lists them and shows the selected one's logs, the Docker
/// menu and `docker_compose` run compose in the Run console.
#[test]
fn docker_services_are_listed_with_logs_and_driven_from_the_menu() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("docker");
    let proj = ui.home.join("stack");
    std::fs::create_dir_all(&proj).unwrap();
    std::fs::write(proj.join("compose.yaml"), "services:\n  db:\n    image: postgres\n  order:\n    build: .\n").unwrap();
    let fake = ui.home.join("docker");
    std::fs::write(
        &fake,
        r#"#!/bin/sh
case "$*" in
  *"config --services"*) printf 'db\norder\n' ;;
  *"ps -a --format json"*) echo '{"Name":"stack-db-1","Service":"db","State":"running","Health":"healthy","Image":"postgres","Publishers":[{"PublishedPort":5432,"TargetPort":5432}]}' ;;
  *" logs "*) echo "db-1  | database system is ready to accept connections" ;;
  *) echo "fake docker: $*" ;;
esac
"#,
    )
    .unwrap();
    #[cfg(unix)]
    std::fs::set_permissions(&fake, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    unsafe { std::env::set_var("KERNWAY_DOCKER", &fake) };
    ui.harness.state_mut().open_folder_for_test(proj.clone());
    for _ in a_minute() {
        ui.frames(1);
        if ui.has("1/2 running") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(ui.has("1/2 running"), "the status bar counts the running services");
    let st = mcp(&mut ui, "docker_state", serde_json::json!({})).unwrap();
    assert_eq!(st["services"][0]["container"]["ports"], "5432", "{st}");
    assert!(st["services"][1]["container"].is_null(), "order has no container yet: {st}");
    // The status item shows Services; selecting a service shows its logs.
    ui.click_part("1/2 running");
    ui.frames(3);
    assert!(ui.has("db    5432"), "the service with its port");
    ui.click_part("db    5432");
    for _ in a_minute() {
        ui.frames(1);
        if ui.has("ready to accept connections") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(ui.has("ready to accept connections"), "the selected service's logs");
    // Docker ▸ Compose Up runs in the Run console.
    ui.click("Main Menu");
    ui.harness.get_by_label("Docker").hover();
    ui.frames(4);
    ui.click_part("Compose Up");
    let r = mcp(&mut ui, "docker_compose", serde_json::json!({ "action": "restart", "services": ["db"] })).unwrap();
    assert_eq!(r["success"], true, "{r}");
    assert!(r["output_tail"].as_str().unwrap().contains("compose -f") && r["output_tail"].as_str().unwrap().contains("restart db"), "{r}");
    assert!(mcp(&mut ui, "docker_compose", serde_json::json!({ "action": "explode" })).is_err());
}

/// The terminal module: a shell on this computer in the bottom tool window,
/// started in the project's folder (or the folder right-clicked in the tree),
/// what an agent types runs, the screen can be read, the shell's end is shown.
#[test]
fn local_terminal_runs_a_shell_in_the_project() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("terminal");
    unsafe { std::env::set_var("KERNWAY_SHELL", "/bin/sh") };
    let proj = ui.home.join("shop");
    std::fs::create_dir_all(proj.join("api")).unwrap();
    std::fs::write(proj.join("api/marker.txt"), "x").unwrap();
    ui.harness.state_mut().open_folder_for_test(proj.clone());
    ui.frames(3);
    let screen = |ui: &mut Ui, id: u64| mcp(ui, "terminal_screen", serde_json::json!({ "session": id })).unwrap()["screen"].as_str().unwrap_or("").to_string();
    let wait_for = |ui: &mut Ui, id: u64, text: &str| {
        for _ in 0..300 {
            if screen(ui, id).contains(text) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        panic!("terminal never showed {text:?}: {}", screen(ui, id));
    };
    // View ▸ Terminal (Alt+F12) shows the window with a shell in the project.
    ui.harness.key_press_modifiers(egui::Modifiers::ALT, egui::Key::F12);
    ui.frames(4);
    let st = mcp(&mut ui, "terminal_state", serde_json::json!({})).unwrap();
    assert_eq!(st["window"], true, "{st}");
    let first = st["sessions"][0]["id"].as_u64().expect("a session");
    // Typed at once, no click on it first: the shell gets it.
    ui.harness.input_mut().events.push(egui::Event::Text("echo typed-$((6*7))".into()));
    ui.frames(2);
    ui.harness.input_mut().events.push(egui::Event::Key { key: egui::Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE });
    ui.frames(2);
    wait_for(&mut ui, first, "typed-42");
    assert!(ui.has("Terminal"), "the window's title");
    mcp(&mut ui, "terminal_send", serde_json::json!({ "text": "echo hello-$((40+2)); pwd" })).unwrap();
    wait_for(&mut ui, first, "hello-42");
    wait_for(&mut ui, first, "shop");
    // The Project tree's right-click menu: Open in Terminal on a folder.
    ui.harness.get(By::new().role(egui::accesskit::Role::TreeItem).label("api")).click_secondary();
    ui.frames(3);
    ui.click_part("Open in Terminal");
    ui.frames(3);
    let st = mcp(&mut ui, "terminal_state", serde_json::json!({})).unwrap();
    let second = st["sessions"][1]["id"].as_u64().expect("a second session");
    assert!(st["sessions"][1]["cwd"].as_str().unwrap().ends_with("api"), "{st}");
    assert_eq!(st["shown"], second);
    mcp(&mut ui, "terminal_send", serde_json::json!({ "text": "ls" })).unwrap();
    wait_for(&mut ui, second, "marker.txt");
    // The shell ends: said on screen, no more typing.
    mcp(&mut ui, "terminal_send", serde_json::json!({ "session": second, "text": "exit 3" })).unwrap();
    wait_for(&mut ui, second, "[Process completed with code 3]");
    assert!(mcp(&mut ui, "terminal_send", serde_json::json!({ "session": second, "text": "ls" })).is_err());
    mcp(&mut ui, "terminal_close", serde_json::json!({ "session": second })).unwrap();
    let st = mcp(&mut ui, "terminal_state", serde_json::json!({})).unwrap();
    assert_eq!(st["sessions"].as_array().unwrap().len(), 1, "{st}");
    unsafe { std::env::remove_var("KERNWAY_SHELL") };
}

#[test]
fn sql_file_has_a_toolbar_and_simulate_starts_a_session() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("sql");
    // An Oracle connection (nothing listens on this port: the session will fail to connect).
    ui.harness.state_mut().db_connection_json_for_test(serde_json::json!({ "name": "ora", "type": "oracle", "host": "127.0.0.1", "port": 9, "database": "FREEPDB1", "user": "u", "password": "p" }));
    let pkb = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("samples/sql-debug/oracle/order_pkg.pkb");
    ui.harness.state_mut().open_file_for_test(&pkb);
    ui.frames(4);
    assert!(ui.has("Run Statement"), "Run button");
    assert!(ui.has("Run Script"));
    assert!(ui.has("Tables: 5 read · 4 written"), "tables summary");
    ui.click("Simulate…");
    ui.frames(3);
    assert!(ui.has("Simulate Procedure"), "dialog");
    let combo = |v: &str| ui.harness.query_all(By::new().role(egui::accesskit::Role::ComboBox).value(v)).next().is_some();
    assert!(combo("function ORDER_PKG.CART_TOTAL"), "the first program is preselected");
    assert!(combo("ora  (Oracle)"), "the file's connection");
    assert!(ui.has("p_customer IN"), "its parameter");
    // Fill the parameter and go.
    let f = ui.field("");
    f.focus();
    f.type_text("1");
    ui.frames(2);
    ui.click("Simulate");
    ui.frames(4);
    assert!(!ui.has("Simulate Procedure"), "dialog closed");
    let cfg = ui.harness.state_mut().debug_config_for_test().expect("a configuration");
    assert_eq!(cfg["type"], "sql");
    assert_eq!(cfg["connection"], "ora");
    assert_eq!(cfg["program"], "ORDER_PKG.CART_TOTAL");
    assert_eq!(cfg["args"]["p_customer"], "1");
    assert_eq!(cfg["source"], pkb.display().to_string());
}

fn oracle(name: &str, folder: &str, env: &str) -> serde_json::Value {
    serde_json::json!({ "name": name, "type": "oracle", "host": "127.0.0.1", "port": 9, "database": "FREEPDB1", "user": "u", "password": "p", "folder": folder, "env": env })
}

#[test]
fn navigator_groups_connections_by_folder_with_their_environment() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("nav");
    for (n, f, e) in [("ABC-dev", "ABC", "dev"), ("ABC-prod", "ABC", "prod"), ("DEF-uat", "DEF", "uat"), ("local", "", "")] {
        ui.harness.state_mut().db_connection_json_for_test(oracle(n, f, e));
    }
    ui.click("Database Navigator — connections by folder, tables, packages…");
    assert!(ui.has("ABC  (2)"), "folder with its connections");
    assert!(ui.has("DEF  (1)"));
    for n in ["ABC-dev", "ABC-prod", "DEF-uat", "local"] {
        assert!(ui.has(n), "{n}");
    }
    assert!(ui.has("Oracle · prod"), "environment shown");
    // Collapse a folder.
    ui.click("ABC  (2)");
    assert!(!ui.has("ABC-dev"), "collapsed");
    assert!(ui.has("DEF-uat"));
}

#[test]
fn a_change_on_production_is_confirmed_first() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("prod");
    ui.harness.state_mut().db_connection_json_for_test(oracle("ABC-prod", "ABC", "prod"));
    let f = ui.home.join("fix.sql");
    std::fs::write(&f, "UPDATE orders SET status = 'X' WHERE id = 1;\n").unwrap();
    ui.harness.state_mut().sql_bind_for_test(&f, "ABC-prod");
    ui.harness.state_mut().open_file_for_test(&f);
    ui.frames(3);
    ui.click("Run Statement");
    ui.frames(3);
    assert!(ui.has("Run on Production?"), "asked");
    assert!(ui.has("UPDATE orders SET status = 'X' WHERE id = 1"), "shows the statement");
    assert_eq!(ui.harness.state_mut().db_pending_for_test(), None, "not sent yet");
    ui.click("Cancel");
    assert!(!ui.has("Run on Production?"));
    assert_eq!(ui.harness.state_mut().db_pending_for_test(), None, "cancelled: nothing ran");
    assert_eq!(ui.harness.state_mut().db_result_for_test(), None);
    ui.click("Run Statement");
    ui.frames(2);
    ui.click("Run");
    ui.frames(2);
    // Sent (nothing listens on this port: it waits, or the closed connection is reported).
    let st = ui.harness.state_mut();
    assert!(st.db_pending_for_test().is_some() || st.db_result_for_test().is_some_and(|r| r.contains("closed")), "confirmed: sent");
}

#[test]
fn leaving_with_uncommitted_changes_asks_commit_or_roll_back() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("tx");
    ui.harness.state_mut().db_connection_json_for_test(oracle("ABC-uat", "ABC", "uat"));
    ui.harness.state_mut().db_mark_uncommitted_for_test("ABC-uat", 2);
    ui.close_window();
    assert!(ui.sent(&ViewportCommand::CancelClose), "closing is held back");
    ui.frames(3);
    assert!(ui.has("Uncommitted Changes"));
    assert!(ui.has("2 changes are not committed to the database yet."));
    // Cancel: stay.
    ui.click("Cancel");
    assert!(!ui.has("Uncommitted Changes"));
    ui.close_window();
    ui.frames(3);
    assert!(ui.has("Uncommitted Changes"), "asks again");
    ui.harness.get_by_label("Roll Back").click();
    ui.frames(3);
    // Then the quick session question (it has a connection), and the window closes.
    assert!(ui.has("Save Quick Session?"), "next leave question");
}

#[cfg(target_os = "macos")]
#[test]
fn quitting_on_macos_asks_about_uncommitted_changes_too() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("txq");
    ui.harness.state_mut().db_connection_json_for_test(oracle("ABC-uat", "ABC", "uat"));
    ui.harness.state_mut().db_mark_uncommitted_for_test("ABC-uat", 1);
    ui.frames(2);
    assert!(!kernway::macos_quit::quit_requested(), "Cmd+Q is held back");
    ui.frames(3);
    assert!(ui.has("Uncommitted Changes"));
}

#[test]
fn completion_lists_cached_names_as_you_type() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("comp");
    ui.harness.state_mut().db_connection_json_for_test(oracle("ABC-dev", "ABC", "dev"));
    // The schema cache of an earlier session.
    let root = ui.harness.state().project_root_for_test().unwrap();
    let cache = root.join(".kernway/db/ABC-dev/.schema.json");
    std::fs::create_dir_all(cache.parent().unwrap()).unwrap();
    std::fs::write(&cache, r#"{"objects":[["CUSTOMERS","table",true],["CUSTOMER_PKG","package",true],["ORDERS","table",true]],"columns":{"ORDERS":[["ID","NUMBER",false],["STATUS","VARCHAR2(20)",false]]}}"#).unwrap();
    ui.harness.state_mut().db_open_for_test("ABC-dev");
    let f = ui.home.join("q.sql");
    std::fs::write(&f, "").unwrap();
    ui.harness.state_mut().sql_bind_for_test(&f, "ABC-dev");
    ui.harness.state_mut().open_file_for_test(&f);
    ui.frames(3);
    ui.harness.input_mut().events.push(egui::Event::Text("select * from cus".into()));
    ui.frames(3);
    assert!(ui.has("CUSTOMERS"), "table suggested");
    assert!(ui.has("CUSTOMER_PKG"), "package suggested");
    // Enter inserts it (lower case, as typed).
    ui.harness.input_mut().events.push(egui::Event::Key { key: egui::Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE });
    ui.frames(2);
    ui.harness.input_mut().events.push(egui::Event::Text(" c join orders o on o.".into()));
    ui.frames(3);
    assert!(ui.has("STATUS"), "columns of the alias' table (cached)");
}

#[test]
fn spec_and_body_switch_between_a_package_files() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("spec");
    let dir = ui.home.join("pkg");
    std::fs::create_dir_all(&dir).unwrap();
    let src = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("samples/sql-debug/oracle");
    for f in ["order_pkg.pks", "order_pkg.pkb"] {
        std::fs::copy(src.join(f), dir.join(f)).unwrap();
    }
    ui.harness.state_mut().open_file_for_test(&dir.join("order_pkg.pkb"));
    ui.frames(3);
    assert!(ui.has("Compile"), "a PL/SQL unit can be compiled");
    ui.click("Spec");
    ui.frames(2);
    assert!(ui.harness.state().active_file_for_test().unwrap().ends_with("order_pkg.pks"));
    ui.click("Body");
    ui.frames(2);
    assert!(ui.harness.state().active_file_for_test().unwrap().ends_with("order_pkg.pkb"));
}

#[test]
fn completion_after_an_alias_loads_columns_it_does_not_have_yet() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("comp2");
    ui.harness.state_mut().db_connection_json_for_test(oracle("ABC-dev", "ABC", "dev"));
    let root = ui.harness.state().project_root_for_test().unwrap();
    let cache = root.join(".kernway/db/ABC-dev/.schema.json");
    std::fs::create_dir_all(cache.parent().unwrap()).unwrap();
    std::fs::write(&cache, r#"{"objects":[["ORDERS","table",true]],"columns":{}}"#).unwrap();
    ui.harness.state_mut().db_open_for_test("ABC-dev");
    let f = ui.home.join("q2.sql");
    std::fs::write(&f, "").unwrap();
    ui.harness.state_mut().sql_bind_for_test(&f, "ABC-dev");
    ui.harness.state_mut().open_file_for_test(&f);
    ui.frames(3);
    // Typed key by key, like a person.
    for ch in "select * from orders o where o.".chars() {
        ui.harness.input_mut().events.push(egui::Event::Text(ch.to_string()));
        ui.frames(1);
    }
    ui.frames(2);
    assert!(ui.has("loading columns of orders"), "asked the database, says so");
}

#[test]
fn project_tree_right_click_creates_renames_and_deletes_files() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("tree");
    let proj = ui.home.join("proj");
    std::fs::create_dir_all(&proj).unwrap();
    std::fs::write(proj.join("a.sql"), "SELECT 1;\n").unwrap();
    ui.harness.state_mut().open_folder_for_test(proj.clone());
    ui.frames(6);
    // New File… from a file's menu: created next to it, opened.
    ui.harness.get_by_label("a.sql").click_secondary();
    ui.frames(3);
    assert!(ui.has("Copy Relative Path"), "file actions");
    ui.button("New File…");
    assert!(ui.has("New File"), "dialog");
    // The name field has the keyboard: typing goes straight in.
    kit(&mut ui, "type", serde_json::json!({ "text": "a.sql" })).unwrap();
    ui.frames(6);
    assert!(ui.has("Already exists here"), "a name taken is marked under the field");
    let create = kit(&mut ui, "tree", serde_json::json!({ "label": "Create", "role": "Button" })).unwrap();
    assert_eq!(create["widgets"][0]["disabled"], true, "and Create waits: {create}");
    kit(&mut ui, "type", serde_json::json!({ "label": "Name", "text": "b.sql", "clear": true })).unwrap();
    ui.frames(2);
    ui.button("Create");
    assert!(proj.join("b.sql").exists(), "created");
    assert!(ui.harness.state().active_file_for_test().unwrap().ends_with("b.sql"), "and opened");
    // Rename…
    ui.harness.get(By::new().role(egui::accesskit::Role::TreeItem).label("b.sql")).click_secondary();
    ui.frames(3);
    ui.button("Rename…");
    ui.frames(2);
    // The name without its extension is selected: typing replaces just that.
    kit(&mut ui, "type", serde_json::json!({ "text": "c" })).unwrap();
    ui.frames(6);
    ui.button("Rename");
    assert!(!proj.join("b.sql").exists() && proj.join("c.sql").exists(), "renamed, the extension kept");
    assert!(ui.harness.state().active_file_for_test().unwrap().ends_with("c.sql"), "the open tab follows");
    // Delete… asks first.
    ui.harness.get(By::new().role(egui::accesskit::Role::TreeItem).label("c.sql")).click_secondary();
    ui.frames(3);
    ui.button("Delete…");
    assert!(ui.has("Delete the file?"), "confirmation");
    assert!(proj.join("c.sql").exists(), "not yet");
    ui.button("Delete");
    assert!(!proj.join("c.sql").exists(), "deleted");
    // Kept in Local History: the delete is undone from there.
    ui.wait("recorded", |a| a.history_idle());
    let rx = ui.harness.state_mut().mcp_call_for_test("local_history", serde_json::json!({ "limit": 1 }));
    ui.frames(3);
    let h = rx.try_recv().expect("answered").expect("history");
    assert_eq!(h["entries"][0]["label"], "Deleted c.sql", "{h}");
    let rx = ui.harness.state_mut().mcp_call_for_test("local_history_undo", serde_json::json!({ "id": h["entries"][0]["decision"] }));
    ui.frames(3);
    rx.try_recv().expect("answered").expect("undone");
    assert!(proj.join("c.sql").exists(), "back");
}

#[test]
fn tab_menu_closes_the_other_tabs() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("tabs");
    for n in ["one.sql", "two.sql", "three.sql"] {
        let p = ui.home.join(n);
        std::fs::write(&p, "").unwrap();
        ui.harness.state_mut().open_file_for_test(&p);
    }
    ui.frames(3);
    ui.harness.get(By::new().role(egui::accesskit::Role::Tab).label("two.sql")).click_secondary();
    ui.frames(3);
    assert!(ui.has("Close Tabs to the Right"));
    ui.button("Close Other Tabs");
    let tabs: Vec<_> = ui.harness.query_all(By::new().role(egui::accesskit::Role::Tab)).collect();
    assert_eq!(tabs.len(), 1, "one tab left");
    assert!(ui.harness.state().active_file_for_test().unwrap().ends_with("two.sql"));
}

/// A repository with one file changed over three commits (line 2 twice).
fn git_repo(dir: &std::path::Path) -> PathBuf {
    let git = |args: &[&str]| {
        let o = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .env("GIT_AUTHOR_NAME", "Lan")
            .env("GIT_AUTHOR_EMAIL", "lan@example.com")
            .env("GIT_COMMITTER_NAME", "Lan")
            .env("GIT_COMMITTER_EMAIL", "lan@example.com")
            .output()
            .unwrap();
        assert!(o.status.success(), "{args:?}: {}", String::from_utf8_lossy(&o.stderr));
    };
    std::fs::create_dir_all(dir).unwrap();
    git(&["init", "-q", "-b", "main"]);
    let f = dir.join("orders.sql");
    std::fs::write(&f, "SELECT 1 FROM dual;\nSELECT 2 FROM dual;\nSELECT 3 FROM dual;\n").unwrap();
    git(&["add", "."]);
    git(&["commit", "-q", "-m", "create orders"]);
    std::fs::write(&f, "SELECT 1 FROM dual;\nSELECT 22 FROM dual;\nSELECT 3 FROM dual;\n").unwrap();
    git(&["commit", "-q", "-am", "fix line two"]);
    std::fs::write(&f, "SELECT 1 FROM dual;\nSELECT 22 FROM dual;\nSELECT 33 FROM dual;\n").unwrap();
    git(&["commit", "-q", "-am", "fix line three"]);
    f
}

impl Ui {
    /// Click the first widget whose label starts with `label` (menu items carry their shortcut).
    fn click_contains(&mut self, label: &str) {
        self.harness.query_all_by_label_contains(label).next().unwrap_or_else(|| panic!("{label} not found")).click();
        self.frames(4);
    }

    /// Click inside the editor's text (right of the gutter, near the top).
    fn click_text_area(&mut self, button: egui::PointerButton) {
        let r = self.harness.ctx.content_rect();
        let p = egui::pos2(r.center().x + 200.0, r.min.y + 140.0);
        self.harness.event(egui::Event::PointerMoved(p));
        self.harness.event(egui::Event::PointerButton { pos: p, button, pressed: true, modifiers: Default::default() });
        self.frames(1);
        self.harness.event(egui::Event::PointerButton { pos: p, button, pressed: false, modifiers: Default::default() });
        self.frames(4);
    }

    /// Run frames until `f` holds (git runs on a worker thread).
    /// By the clock, not a number of frames: 200 of them were 4 s, and
    /// PowerShell's debugger alone needs 3.5 s to stop on the first line.
    fn wait(&mut self, what: &str, f: impl Fn(&mut App) -> bool) {
        self.wait_secs(what, 60, f);
    }

    /// Like `wait`, for up to `secs` seconds (a debugger starting while the whole suite runs).
    fn wait_secs(&mut self, what: &str, secs: u64, f: impl Fn(&mut App) -> bool) {
        let t0 = std::time::Instant::now();
        while t0.elapsed() < std::time::Duration::from_secs(secs) {
            self.frames(1);
            if f(self.harness.state_mut()) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        panic!("timed out after {secs} s: {what}; status: {}", self.harness.state().status_for_test());
    }
}

#[test]
fn project_tree_git_show_history_lists_commits_and_shows_a_change() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("git-history");
    let proj = ui.home.join("repo");
    git_repo(&proj);
    ui.harness.state_mut().open_folder_for_test(proj.clone());
    ui.frames(6);
    ui.harness.get(By::new().role(egui::accesskit::Role::TreeItem).label("orders.sql")).click_secondary();
    ui.frames(3);
    ui.harness.get_by_label("Git").hover();
    ui.frames(4);
    ui.click("Show History");
    ui.wait("history", |a| a.git_history_for_test().is_some_and(|(_, d)| d.is_some()));
    let (subjects, diff) = ui.harness.state_mut().git_history_for_test().unwrap();
    assert_eq!(subjects, ["fix line three", "fix line two", "create orders"]);
    assert!(diff.unwrap().contains("+SELECT 33 FROM dual;"), "newest change shown first");
    assert!(ui.has("History of orders.sql"));
    // Another commit: its change.
    ui.harness.query_all_by_label_contains("fix line two").next().unwrap().click();
    ui.frames(2);
    ui.wait("diff", |a| a.git_history_for_test().is_some_and(|(_, d)| d.is_some_and(|d| d.contains("+SELECT 22"))));
}

#[test]
fn annotate_shows_who_changed_each_line_and_follows_edits() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("git-annotate");
    let proj = ui.home.join("repo");
    let f = git_repo(&proj);
    ui.harness.state_mut().open_folder_for_test(proj.clone());
    ui.harness.state_mut().open_file_for_test(&f);
    ui.frames(4);
    // From the tab's menu.
    ui.harness.get(By::new().role(egui::accesskit::Role::Tab).label("orders.sql")).click_secondary();
    ui.frames(3);
    ui.harness.get_by_label("Git").hover();
    ui.frames(4);
    ui.click("Annotate with Git Blame");
    ui.wait("blame", |a| !a.git_annotations_for_test().is_empty());
    let a = ui.harness.state_mut().git_annotations_for_test();
    assert_eq!(a.len(), 3);
    assert!(a[0].contains("Lan") && a[0].ends_with("create orders"), "{a:?}");
    assert!(a[1].ends_with("fix line two") && a[2].ends_with("fix line three"), "{a:?}");
    // An edit on line 1 (click in the text, type): annotated again, the line is not committed.
    ui.click_text_area(egui::PointerButton::Primary);
    ui.harness.state_mut().caret_for_test(0);
    ui.harness.event(egui::Event::Text("-- edited ".into()));
    ui.frames(2);
    ui.wait("re-annotate", |a| a.git_annotations_for_test().first().is_some_and(|l| l.starts_with("Not committed")));
    // Closing them: the column is gone.
    ui.harness.get(By::new().role(egui::accesskit::Role::Tab).label("orders.sql")).click_secondary();
    ui.frames(3);
    ui.harness.get_by_label("Git").hover();
    ui.frames(4);
    ui.click("Close Annotations");
    assert!(ui.harness.state_mut().git_annotations_for_test().is_empty());
}

#[test]
fn editor_history_for_line_lists_only_the_commits_of_that_line() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("git-lines");
    let proj = ui.home.join("repo");
    let f = git_repo(&proj);
    ui.harness.state_mut().open_folder_for_test(proj.clone());
    ui.harness.state_mut().open_file_for_test(&f);
    ui.frames(4);
    ui.harness.state_mut().caret_for_test(1);
    ui.frames(2);
    // Right-click in the text (not the gutter): the editor menu.
    ui.click_text_area(egui::PointerButton::Secondary);
    // The click moved the caret to where it landed: put it back on line 2.
    ui.harness.state_mut().caret_for_test(1);
    ui.click("Show History for Line");
    ui.wait("line history", |a| a.git_history_for_test().is_some_and(|(_, d)| d.is_some()));
    let (subjects, diff) = ui.harness.state_mut().git_history_for_test().unwrap();
    assert_eq!(subjects, ["fix line two", "create orders"], "line 3's commit is not listed");
    assert!(diff.unwrap().contains("+SELECT 22 FROM dual;"));
    assert!(ui.has("History of orders.sql, line 2"));
}

/// The Rust sample of samples/code-nav, copied (servers may write next to it),
/// served by the fake language server.
fn code_nav(ui: &mut Ui) -> PathBuf {
    let dst = ui.home.join("shop");
    let src = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("samples/code-nav/rust");
    for f in ["Cargo.toml", "src/lib.rs", "src/pricing.rs"] {
        std::fs::create_dir_all(dst.join(f).parent().unwrap()).unwrap();
        std::fs::copy(src.join(f), dst.join(f)).unwrap();
    }
    let fake = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fake_lsp.py");
    // SAFETY: tests holding ENV are the only ones touching the environment.
    unsafe { std::env::set_var("KERNWAY_LSP_RUST_ANALYZER", fake) };
    ui.harness.state_mut().open_folder_for_test(dst.clone());
    ui.frames(4);
    dst.canonicalize().unwrap()
}

/// (line, column) of `word` on the first line containing `marker`.
fn at(path: &std::path::Path, marker: &str, word: &str) -> (usize, usize) {
    let t = std::fs::read_to_string(path).unwrap();
    t.lines().enumerate().find_map(|(i, l)| if l.contains(marker) { l.find(word).map(|b| (i, b + 1)) } else { None }).unwrap()
}

#[test]
fn go_to_declaration_jumps_to_another_file_with_cmd_b() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("nav-decl");
    let root = code_nav(&mut ui);
    let lib = root.join("src/lib.rs");
    ui.harness.state_mut().open_file_for_test(&lib);
    ui.frames(3);
    ui.click_text_area(egui::PointerButton::Primary);
    let (l, c) = at(&lib, "lines.iter()", "line_total");
    ui.harness.state_mut().caret_at_for_test(l, c);
    ui.frames(1);
    ui.harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::B);
    ui.wait("jump", |a| a.active_file_for_test().is_some_and(|p| p.ends_with("pricing.rs")));
    let pricing = root.join("src/pricing.rs");
    let want = at(&pricing, "pub fn line_total", "line_total");
    assert_eq!(ui.harness.state().cursor_for_test().map(|c| c.0), Some(want.0), "on the declaration line");
    unsafe { std::env::remove_var("KERNWAY_LSP_RUST_ANALYZER") };
}

#[test]
fn find_usages_and_call_hierarchy_from_the_editor_menu() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("nav-usages");
    let root = code_nav(&mut ui);
    let pricing = root.join("src/pricing.rs");
    ui.harness.state_mut().open_file_for_test(&pricing);
    ui.frames(3);
    // Find Usages of price_of (right-click in the text → Find Usages).
    ui.click_text_area(egui::PointerButton::Secondary);
    let (l, c) = at(&pricing, "pub fn price_of", "price_of");
    ui.harness.state_mut().caret_at_for_test(l, c);
    ui.click_contains("Find Usages");
    ui.wait("usages", |a| a.usages_for_test().is_some());
    let (title, rows) = ui.harness.state().usages_for_test().unwrap();
    assert!(title.starts_with("Usages of price_of"), "{title}");
    assert_eq!(rows.len(), 2, "the call in price() and in line_total(): {rows:?}");
    assert!(ui.has("Usages of price_of"), "shown in the Usages window");
    // Clicking a usage opens it there.
    ui.harness.query_all_by_label_contains("price_of(&line.sku)").next().unwrap().click();
    ui.frames(3);
    let want = at(&pricing, "price_of(&line.sku)", "price_of").0;
    assert_eq!(ui.harness.state().cursor_for_test().map(|c| c.0), Some(want));
    // Call Hierarchy: price_of ← line_total ← order_total, expanded level by level.
    ui.harness.state_mut().caret_at_for_test(l, c);
    ui.click_text_area(egui::PointerButton::Secondary);
    ui.harness.state_mut().caret_at_for_test(l, c);
    ui.click_contains("Call Hierarchy");
    ui.wait("callers", |a| a.usages_for_test().is_some_and(|(t, r)| t == "callers" && r.len() > 1));
    let (_, rows) = ui.harness.state().usages_for_test().unwrap();
    assert!(rows.contains(&"  line_total".to_string()) && rows.contains(&"  price".to_string()), "{rows:?}");
    ui.harness.query_all_by_label("line_total  ").next().unwrap().click_secondary();
    ui.frames(1);
    ui.harness.query_all_by_label("line_total  ").next().unwrap().hover();
    let pos = ui.harness.query_all_by_label("line_total  ").next().unwrap().rect().left_center() - egui::vec2(10.0, 0.0);
    ui.harness.event(egui::Event::PointerMoved(pos));
    ui.harness.event(egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() });
    ui.frames(1);
    ui.harness.event(egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() });
    ui.wait("second level", |a| a.usages_for_test().is_some_and(|(_, r)| r.contains(&"    order_total".to_string())));
    unsafe { std::env::remove_var("KERNWAY_LSP_RUST_ANALYZER") };
}

#[test]
fn a_missing_language_server_is_offered_for_install_and_cancel_installs_nothing() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("nav-install");
    let f = ui.home.join("app.py");
    std::fs::write(&f, "def f():\n    return 1\n").unwrap();
    // SAFETY: tests holding ENV are the only ones touching the environment.
    unsafe {
        std::env::remove_var("KERNWAY_LSP_PYRIGHT");
        std::env::set_var("PATH", "/usr/bin:/bin");
    }
    ui.harness.state_mut().open_file_for_test(&f);
    ui.frames(3);
    ui.click_text_area(egui::PointerButton::Primary);
    ui.harness.key_press_modifiers(egui::Modifiers::ALT, egui::Key::F7);
    ui.frames(4);
    assert!(ui.has("Install pyright?"), "asked first");
    assert!(ui.has("kernway's own tools folder"));
    ui.button("Cancel");
    assert!(!ui.has("Install pyright?"));
    assert!(!ui.home.join("Library/Application Support/kernway/tools/pyright").exists(), "nothing installed");
}

#[test]
fn import_data_previews_the_file_maps_columns_by_name_and_guards_production() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("import");
    ui.harness.state_mut().db_connection_json_for_test(oracle("ABC-prod", "ABC", "prod"));
    ui.harness.state_mut().db_schema_for_test("ABC-prod", &["ORDERS"], "ORDERS", &[("ID", "NUMBER"), ("NAME", "VARCHAR2(60)"), ("CREATED", "DATE")]);
    let csv = ui.home.join("orders.csv");
    std::fs::write(&csv, "id,name,extra\r\n1,Ánh,x\r\n2,,y\r\n").unwrap();
    ui.harness.state_mut().transfer_import_for_test("ABC-prod", "ORDERS");
    ui.frames(3);
    assert!(ui.has("Import Data — ORDERS"));
    let f = ui.field("");
    f.focus();
    f.type_text(&csv.display().to_string());
    ui.frames(2);
    // Leaving the field reads the file.
    ui.harness.key_press(egui::Key::Tab);
    ui.frames(4);
    assert!(ui.has("Preview — first 2 rows"), "preview shown");
    assert!(ui.has("Ánh"), "values in the preview");
    assert_eq!(
        ui.harness.state_mut().transfer_mapping_for_test(),
        [("id".to_string(), "ID".to_string()), ("name".into(), "NAME".into()), ("extra".into(), String::new())],
        "matched by name, case-insensitive; no match → skip"
    );
    assert!(ui.has("Columns — 2 of 3 go into ORDERS"));
    // Production: not without the explicit tick.
    assert!(ui.has("ABC-prod is a production connection."));
    ui.button("Import");
    assert!(ui.has("Import Data — ORDERS"), "still open");
    assert!(ui.harness.state().status_for_test().contains("production"), "{}", ui.harness.state().status_for_test());
    ui.button("Cancel");
    assert!(!ui.has("Import Data — ORDERS"));
}

#[test]
fn export_schema_offers_sql_with_ddl_and_export_data_one_table_csv() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("export");
    ui.harness.state_mut().db_connection_json_for_test(oracle("ABC-dev", "ABC", "dev"));
    ui.harness.state_mut().db_schema_for_test("ABC-dev", &["CUSTOMERS", "ORDERS", "PRODUCTS"], "ORDERS", &[("ID", "NUMBER")]);
    // One table: CSV, only that table ticked.
    ui.harness.state_mut().transfer_export_for_test("ABC-dev", &["ORDERS"]);
    ui.frames(3);
    assert!(ui.has("Export Data — ABC-dev"));
    assert!(ui.has("Tables (1 of 3)"));
    assert!(ui.has("Writes <table>.csv"), "one CSV per table");
    assert!(!ui.has("CREATE TABLE (DDL)"), "DDL only for SQL");
    ui.click("All");
    assert!(ui.has("Tables (3 of 3)"));
    ui.button("Cancel");
    // The whole schema: a SQL script with DDL and data.
    ui.harness.state_mut().transfer_export_for_test("ABC-dev", &[]);
    ui.frames(3);
    assert!(ui.has("Tables (3 of 3)"));
    assert!(ui.has("CREATE TABLE (DDL)") && ui.has("One file for all tables"));
    assert!(ui.has("Writes ABC-dev.sql"));
    ui.button("Cancel");
}

#[test]
fn a_kwdiagram_file_opens_as_a_diagram_and_exports_png_svg() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("kwdiagram");
    let f = ui.home.join("shop.kwdiagram");
    std::fs::write(&f, serde_json::to_string_pretty(&serde_json::json!({
        "kernway": "diagram", "version": 1, "title": "Shop", "connection": "ABC-dev", "focus": null,
        "tables": [
            { "name": "CUSTOMERS", "x": 0, "y": 0, "columns": [{ "name": "ID", "type": "NUMBER", "pk": true, "fk": false }] },
            { "name": "ORDERS", "x": 300, "y": 0, "columns": [{ "name": "ID", "type": "NUMBER", "pk": true, "fk": false }, { "name": "CUSTOMER_ID", "type": "NUMBER", "pk": false, "fk": true }] }
        ],
        "relations": [{ "name": "FK1", "table": "ORDERS", "columns": ["CUSTOMER_ID"], "ref_table": "CUSTOMERS", "ref_columns": ["ID"] }]
    })).unwrap()).unwrap();
    // File ▸ Open: a diagram tab, not JSON text — no database needed.
    ui.harness.state_mut().open_file_for_test(&f);
    ui.frames(4);
    let (title, tables) = ui.harness.state_mut().diagram_for_test().expect("a diagram tab");
    assert_eq!(title, "Shop");
    assert_eq!(tables, ["CUSTOMERS", "ORDERS"]);
    assert!(ui.has("2 tables · 1 relations"));
    // The Export menu offers every format.
    ui.click("Export");
    for item in ["PNG image…", "SVG image…", "kernway diagram (.kwdiagram)…", "Mermaid (.mmd)…", "Copy as Mermaid"] {
        assert!(ui.has(item), "{item}");
    }
    ui.harness.key_press(egui::Key::Escape);
    for ext in ["png", "svg", "kwdiagram"] {
        let out = ui.home.join(format!("out.{ext}"));
        ui.harness.state_mut().diagram_export_for_test(&out).unwrap();
        assert!(std::fs::metadata(&out).unwrap().len() > 100, "{ext}");
    }
    // The exported .kwdiagram opens again the same.
    ui.harness.state_mut().open_file_for_test(&ui.home.join("out.kwdiagram"));
    ui.frames(3);
    assert_eq!(ui.harness.state_mut().diagram_for_test().unwrap().1, ["CUSTOMERS", "ORDERS"]);
}

#[test]
fn entity_code_from_a_diagram_in_java_then_python() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("codegen");
    let f = ui.home.join("shop.kwdiagram");
    std::fs::write(&f, serde_json::to_string(&serde_json::json!({
        "kernway": "diagram", "version": 1, "title": "Shop", "connection": "x", "focus": null,
        "tables": [
            { "name": "CUSTOMERS", "x": 0, "y": 0, "columns": [{ "name": "ID", "type": "NUMBER", "pk": true, "fk": false }, { "name": "NAME", "type": "VARCHAR2(100)", "pk": false, "fk": false }] },
            { "name": "ORDERS", "x": 300, "y": 0, "columns": [{ "name": "ID", "type": "NUMBER", "pk": true, "fk": false }, { "name": "CUSTOMER_ID", "type": "NUMBER", "pk": false, "fk": true }, { "name": "TOTAL", "type": "NUMBER(12,2)", "pk": false, "fk": false }] }
        ],
        "relations": [{ "name": "FK1", "table": "ORDERS", "columns": ["CUSTOMER_ID"], "ref_table": "CUSTOMERS", "ref_columns": ["ID"] }]
    })).unwrap()).unwrap();
    ui.harness.state_mut().open_file_for_test(&f);
    ui.frames(3);
    ui.click("Export");
    ui.click("Entity Code…");
    assert!(ui.has("Generate Entity Code"));
    assert!(ui.has("Tables (2 of 2)"));
    let files = ui.harness.state_mut().codegen_files_for_test().unwrap();
    assert_eq!(files.iter().map(|f| f.0.as_str()).collect::<Vec<_>>(), ["Customer.java", "Order.java"]);
    let order = &files[1].1;
    assert!(order.contains("@ManyToOne") && order.contains("private Customer customer;") && order.contains("private BigDecimal total;"), "{order}");
    assert!(ui.has("@Entity"), "the preview shows the code");
    // Another language: the preview and the package follow.
    ui.harness.get(By::new().role(egui::accesskit::Role::ComboBox).value("Java (JPA)")).click();
    ui.frames(3);
    ui.click("Python (SQLAlchemy)");
    let files = ui.harness.state_mut().codegen_files_for_test().unwrap();
    assert_eq!(files.len(), 1, "one Python module");
    assert!(files[0].1.contains("class Order(Base):") && files[0].1.contains("relationship("), "{}", files[0].1);
    assert!(ui.has_field("models"), "the module name follows the language");
    ui.button("Cancel");
    assert!(ui.harness.state_mut().codegen_files_for_test().is_none());
}

#[test]
fn double_clicking_a_table_opens_its_console_tab_with_results_under_the_query() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("console");
    // SQLite: a database file, no server.
    let db = ui.home.join("shop.db");
    {
        let cfg = kernway::db::ConnConfig { name: "lite".into(), kind: kernway::db::Kind::Sqlite, database: db.display().to_string(), auto_commit: true, ..Default::default() };
        let mut d = kernway::db::open(&cfg).unwrap();
        d.query("CREATE TABLE orders (id INTEGER PRIMARY KEY, customer TEXT)", 1).unwrap();
        d.query("INSERT INTO orders VALUES (10, 'Trần Ánh'), (11, 'Lê Bình')", 1).unwrap();
    }
    ui.harness.state_mut().db_connection_json_for_test(serde_json::json!({ "name": "lite", "type": "sqlite", "database": db.display().to_string() }));
    ui.harness.state_mut().db_open_for_test("lite");
    ui.harness.state_mut().db_query_table_for_test("lite", "orders");
    ui.wait("rows", |a| a.db_result_for_test().is_some_and(|r| r == "2 rows"));
    ui.frames(3);
    // The console is a tab in the middle, bound to the connection…
    let file = ui.harness.state().active_file_for_test().unwrap();
    assert!(file.ends_with(".kernway/db/lite/console.sql"), "{}", file.display());
    assert!(std::fs::read_to_string(&file).unwrap().contains("SELECT * FROM orders;"), "the query is in the console");
    // …its results are right under the query, not in the bottom window.
    assert!(ui.has("Results — lite"));
    assert!(ui.has("Trần Ánh") && ui.has("Lê Bình"));
    assert_eq!(ui.harness.state().bottom_window_for_test(), None, "the bottom window stays closed");
    // Hiding the results gives the editor the whole tab.
    ui.click("Hide results");
    assert!(!ui.has("Results — lite"));
}

impl Ui {
    /// Main Menu ▸ Run (the submenu stays open for the next click).
    fn run_menu(&mut self) {
        self.click("Main Menu");
        // The toolbar has a "Run" button too: hover each until the submenu shows.
        let n = self.harness.query_all_by_label("Run").count();
        for i in (0..n).rev() {
            self.harness.query_all_by_label("Run").nth(i).unwrap().hover();
            self.frames(4);
            if self.has("Run Tests with Coverage") {
                return;
            }
        }
        panic!("Main Menu ▸ Run did not open");
    }
}

/// Copy `samples/coverage/<name>` into the test's home (no build output in the repo).
fn coverage_sample(ui: &Ui, name: &str) -> PathBuf {
    let src = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("samples/coverage").join(name);
    let dst = ui.home.join(format!("cov-{name}"));
    fn cp(a: &std::path::Path, b: &std::path::Path) {
        std::fs::create_dir_all(b).unwrap();
        for e in std::fs::read_dir(a).unwrap().flatten() {
            if matches!(e.file_name().to_string_lossy().as_ref(), ".kernway" | "node_modules" | "target") {
                continue;
            }
            if e.path().is_dir() {
                cp(&e.path(), &b.join(e.file_name()));
            } else {
                std::fs::copy(e.path(), b.join(e.file_name())).unwrap();
            }
        }
    }
    cp(&src, &dst);
    std::fs::canonicalize(&dst).unwrap()
}

#[test]
fn run_tests_with_coverage_shows_the_report_tab_and_gutter_stripes() {
    if std::process::Command::new("node").arg("--version").output().is_err() {
        return eprintln!("skipped: needs Node.js");
    }
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("coverage");
    let proj = coverage_sample(&ui, "node");
    ui.harness.state_mut().open_folder_for_test(proj.clone());
    ui.frames(6);
    // Run ▸ Run Tests with Coverage.
    ui.run_menu();
    ui.click("Run Tests with Coverage");
    // The Coverage tab opens in the centre at once (running), then fills.
    assert_eq!(ui.harness.state_mut().coverage_state_for_test().2, "Coverage");
    for _ in a_minute() {
        ui.frames(1);
        if ui.harness.state_mut().coverage_state_for_test().0 > 0 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let (runs, err, tab) = ui.harness.state_mut().coverage_state_for_test();
    assert_eq!((runs, err), (1, None), "the run finished without error");
    assert_eq!(tab, "Coverage");
    ui.frames(3);
    // 7 of pricing.js's 9 statement lines (the test file itself is not counted).
    assert!(ui.has("Lines 77.8%"), "totals shown: {:?}", mcp(&mut ui, "coverage_report", serde_json::json!({})));
    assert!(ui.has("lines 4, 11"), "missed lines listed per file");
    // Clicking the file opens it at its first line not covered, with stripes.
    ui.click("      pricing.js");
    ui.frames(3);
    assert_eq!(ui.harness.state().cursor_for_test().map(|c| c.0), Some(3), "caret on line 4 (throw)");
    let lines = ui.harness.state_mut().coverage_lines_for_test();
    assert!(lines.contains(&(4, "missed")) && lines.contains(&(8, "covered")) && lines.contains(&(11, "missed")), "{lines:?}");
    // The scrollbar marks the lines never run.
    assert!(ui.harness.state_mut().module_decorations_for_test().scroll_marks.iter().any(|m| m.0 == 3), "line 4 on the scrollbar");
    // Agents get the same report.
    let r = mcp(&mut ui, "coverage_report", serde_json::json!({ "path": "pricing.js" })).unwrap();
    assert!(r.to_string().contains("pricing.js"), "{r}");
    // Run ▸ Hide Coverage in Editor: no stripes.
    ui.run_menu();
    ui.click("Hide Coverage in Editor");
    assert!(ui.harness.state_mut().coverage_lines_for_test().is_empty());
}

/// HTTP lives at the top of the left stripe: its navigator lists the requests
/// of the project's .http files; a request opens as an editor tab in the
/// centre (the biggest area) and its response docks under that tab.
#[test]
fn http_request_opens_in_the_centre_and_its_response_docks_under_it() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("http-centre");
    // A one-shot local server.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        use std::io::{Read, Write};
        if let Ok((mut s, _)) = listener.accept() {
            let mut buf = [0u8; 4096];
            let _ = s.read(&mut buf);
            let body = r#"{"id":7,"tier":"gold"}"#;
            let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        }
    });
    let proj = ui.home.join("shop");
    std::fs::create_dir_all(&proj).unwrap();
    std::fs::write(proj.join("api.http"), format!("### Customer 7\n# @assert status == 200\nGET http://127.0.0.1:{port}/customers/7\n")).unwrap();
    ui.harness.state_mut().open_folder_for_test(proj.clone());
    ui.frames(3);
    assert!(!ui.has("HTTP — send requests, load tests"), "no HTTP window at the bottom");
    ui.click("HTTP — requests (.http files and forms), load tests");
    assert!(ui.has("api.http  (1)"), "the navigator lists the file");
    ui.click_part("Customer 7");
    ui.frames(3);
    assert_eq!(ui.harness.state().active_title_for_test(), "api.http", "the request opened as a centre tab");
    assert!(!ui.harness.state().active_dirty_for_test(), "opening a request does not change the file");
    ui.click_part("Send  Customer 7");
    for _ in a_minute() {
        ui.frames(2);
        if ui.has("tier") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(ui.has("1 check"), "checks passed, shown with the response under the request");
    assert!(ui.has("\"gold\""), "the response body");
    assert!(!ui.harness.state().active_dirty_for_test(), "sending does not change the file");
}

/// The HTTP client is a module: agents reach it through its MCP tools and
/// show_tool_window like any core window, and its answers come back later
/// (the request runs on a worker).
#[test]
fn http_module_answers_agents_through_mcp() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("http-mcp");
    let answer = |ui: &mut Ui, tool: &str, args: serde_json::Value| {
        let rx = ui.harness.state_mut().mcp_call_for_test(tool, args);
        for _ in a_minute() {
            ui.frames(1);
            if let Ok(a) = rx.try_recv() {
                return a;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        panic!("{tool}: no answer");
    };
    // No project: the window starts a quick session on the request form.
    let v = answer(&mut ui, "show_tool_window", serde_json::json!({ "name": "http" })).expect("shown");
    assert_eq!(v["shown"], "http");
    ui.frames(3);
    assert_eq!(ui.scratch_dirs().len(), 1, "a quick session folder");
    assert!(ui.has("HTTP Request") && ui.has_field("http://localhost:8080/"), "the form in the centre");

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        use std::io::{Read, Write};
        if let Ok((mut s, _)) = listener.accept() {
            let mut buf = [0u8; 4096];
            let _ = s.read(&mut buf);
            let body = r#"{"id":7}"#;
            let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        }
    });
    let proj = ui.home.join("shop");
    std::fs::create_dir_all(&proj).unwrap();
    std::fs::write(proj.join("api.http"), format!("### Customer 7\n# @assert status == 200\nGET http://127.0.0.1:{port}/customers/7\n")).unwrap();
    ui.harness.state_mut().open_folder_for_test(proj.clone());
    ui.frames(3);
    let v = answer(&mut ui, "http_requests", serde_json::json!({ "path": "api.http" })).expect("requests");
    assert_eq!(v["files"], serde_json::json!(["api.http"]), "{v}");
    assert_eq!(v["requests"][0]["name"], "Customer 7", "{v}");
    let v = answer(&mut ui, "http_run", serde_json::json!({ "path": "api.http", "request": 0 })).expect("sent");
    assert_eq!(v["status"], 200, "{v}");
    assert_eq!(ui.harness.state().active_title_for_test(), "api.http", "the request shows where it came from");
    let v = answer(&mut ui, "http_load_status", serde_json::json!({})).expect("status");
    assert_eq!(v["running"], false, "{v}");
    let e = answer(&mut ui, "http_run", serde_json::json!({ "path": "api.http", "request": "nope" })).expect_err("no such request");
    assert!(e.contains("0: Customer 7"), "{e}");
}

impl Ui {
    /// Until Reformat Code's formatter (a worker thread) has answered.
    fn wait_reformat(&mut self) {
        for _ in a_minute() {
            self.frames(1);
            if !self.harness.state().reformat_busy_for_test() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        self.frames(2);
    }

    fn type_text(&mut self, s: &str) {
        self.harness.input_mut().events.push(egui::Event::Text(s.into()));
        self.frames(2);
    }

    fn key(&mut self, key: egui::Key) {
        self.harness.input_mut().events.push(egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE });
        self.frames(2);
    }

    /// Rest the pointer on the text at the caret (the editor waits half a second).
    fn rest_pointer_at_caret(&mut self) {
        let r = self.harness.state().caret_rect_for_test().expect("caret drawn");
        let p = r.center() + egui::vec2(4.0, 0.0);
        for _ in 0..50 {
            self.harness.event(egui::Event::PointerMoved(p));
            self.harness.step();
            std::thread::sleep(std::time::Duration::from_millis(12));
        }
    }
}

#[test]
fn problems_appear_while_typing_and_the_hover_shows_them_above_the_docs() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("insight-problems");
    let root = code_nav(&mut ui);
    let pricing = root.join("src/pricing.rs");
    ui.harness.state_mut().open_file_for_test(&pricing);
    ui.frames(3);
    ui.click_text_area(egui::PointerButton::Primary);
    let (l, _) = at(&pricing, "pub fn line_total", "line_total");
    let end = std::fs::read_to_string(&pricing).unwrap().lines().nth(l + 1).unwrap().chars().count();
    ui.harness.state_mut().caret_at_for_test(l + 1, end);
    ui.type_text(" + BROKEN");
    ui.wait("error reported", |a| a.problems_for_test().iter().any(|p| p.1 == "error" && p.2.contains("BROKEN")));
    assert_eq!(ui.harness.state().problems_for_test()[0].0, l + 1, "on the edited line");
    // Rest the pointer on BROKEN: the problem, in the hover popup.
    ui.harness.state_mut().caret_at_for_test(l + 1, end + 4);
    ui.frames(2);
    ui.rest_pointer_at_caret();
    ui.wait("hover", |_| true);
    assert!(ui.has("cannot find value `BROKEN` in this scope (fake)"), "problem in the popup");
    // Undo the edit: the error goes away.
    ui.harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Z);
    ui.wait("error cleared", |a| a.problems_for_test().is_empty());
    // Docs of price_of: its signature and its doc comment.
    let (pl, pc) = at(&pricing, "price_of(&line.sku)", "price_of");
    ui.harness.state_mut().caret_at_for_test(pl, pc);
    ui.frames(2);
    ui.rest_pointer_at_caret();
    ui.wait("docs", |_| true);
    for _ in a_minute() {
        ui.frames(1);
        if ui.has("pub fn price_of") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(ui.has("pub fn price_of(sku: &str) -> f64"), "signature shown");
    assert!(ui.has("The unit price of a product."), "doc comment shown");
    unsafe { std::env::remove_var("KERNWAY_LSP_RUST_ANALYZER") };
}

#[test]
fn agents_read_the_problems_of_a_file_with_code_problems() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("insight-mcp");
    let root = code_nav(&mut ui);
    let pricing = root.join("src/pricing.rs");
    let text = std::fs::read_to_string(&pricing).unwrap().replace("_ => 20.0,", "_ => BROKEN,");
    std::fs::write(&pricing, text).unwrap();
    let rx = ui.harness.state_mut().mcp_call_for_test("code_problems", serde_json::json!({ "path": pricing }));
    let mut answer = None;
    for _ in a_minute() {
        ui.frames(1);
        if let Ok(a) = rx.try_recv() {
            answer = Some(a);
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let v = answer.expect("answered").expect("no error");
    let probs = v["problems"].as_array().unwrap();
    assert_eq!(probs.len(), 1, "{v}");
    let (l, c) = at(&pricing, "_ => BROKEN", "BROKEN");
    assert_eq!((probs[0]["line"].as_u64(), probs[0]["column"].as_u64(), probs[0]["severity"].as_str()), (Some(l as u64 + 1), Some(c as u64), Some("error")), "{v}");
    assert!(v.get("note").is_none(), "a fresh report: {v}");
    assert_eq!(ui.harness.state().active_file_for_test().as_deref(), Some(pricing.as_path()), "opened in the editor");
    unsafe { std::env::remove_var("KERNWAY_LSP_RUST_ANALYZER") };
}

#[test]
fn servers_that_are_asked_for_problems_get_asked_after_each_change() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    // SAFETY: tests holding ENV are the only ones touching the environment.
    unsafe {
        std::env::set_var("FAKE_LSP_PULL", "1");
        // The first two answers are empty (the server is still loading): kernway asks again.
        std::env::set_var("FAKE_LSP_PULL_EMPTY", "2");
    }
    let mut ui = Ui::start("insight-pull");
    let root = code_nav(&mut ui);
    let lib = root.join("src/lib.rs");
    ui.harness.state_mut().open_file_for_test(&lib);
    ui.frames(3);
    ui.click_text_area(egui::PointerButton::Primary);
    ui.harness.state_mut().caret_at_for_test(0, 0);
    ui.type_text("// todo! later");
    for _ in a_minute() {
        ui.frames(1);
        if ui.harness.state().problems_for_test().iter().any(|p| p.1 == "warning" && p.2 == "not yet implemented") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let probs = ui.harness.state().problems_for_test();
    assert!(probs.iter().any(|p| p.1 == "warning" && p.2 == "not yet implemented"), "pulled: {probs:?}; text {:?}; status {}", &ui.harness.state().active_text_for_test()[..40], ui.harness.state().status_for_test());
    unsafe {
        std::env::remove_var("FAKE_LSP_PULL");
        std::env::remove_var("FAKE_LSP_PULL_EMPTY");
        std::env::remove_var("KERNWAY_LSP_RUST_ANALYZER");
    }
}

#[test]
fn completion_from_the_language_server_inserts_snippets_and_imports() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("insight-completion");
    let root = code_nav(&mut ui);
    let pricing = root.join("src/pricing.rs");
    ui.harness.state_mut().open_file_for_test(&pricing);
    ui.frames(3);
    ui.click_text_area(egui::PointerButton::Primary);
    let (l, _) = at(&pricing, "pub fn line_total", "line_total");
    ui.harness.state_mut().caret_at_for_test(l + 1, 0);
    // As you type: the names the server offers.
    ui.type_text("pri");
    ui.wait("list", |_| true);
    for _ in a_minute() {
        ui.frames(1);
        if ui.has("price_of") && ui.has("println!") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(ui.has("println!"), "snippet offered");
    // One more letter: only println! is left; Enter: the snippet, its placeholder selected.
    ui.type_text("n");
    ui.frames(3);
    assert!(!ui.has("price_of") && ui.has("println!"), "refiltered as the word grows");
    ui.key(egui::Key::Enter);
    let line = ui.harness.state().active_text_for_test().lines().nth(l + 1).unwrap().to_string();
    assert!(line.starts_with("println!(\"x\")"), "{line}");
    assert_eq!(ui.harness.state().selection_for_test(), Some(((l + 1, 10), (l + 1, 11))), "x selected");
    // HashMap brings its use line.
    ui.key(egui::Key::End);
    ui.type_text(" Hash");
    for _ in a_minute() {
        ui.frames(1);
        if ui.has("HashMap") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    ui.key(egui::Key::Enter);
    let text = ui.harness.state().active_text_for_test();
    assert!(text.starts_with("use std::collections::HashMap;\n"), "import added: {}", &text[..80]);
    assert!(text.lines().nth(l + 2).unwrap().ends_with(" HashMap"), "inserted at the caret, below the new line");
    assert_eq!(ui.harness.state().cursor_for_test().map(|c| c.0), Some(l + 2), "the caret moved down with its line");
    unsafe { std::env::remove_var("KERNWAY_LSP_RUST_ANALYZER") };
}

#[test]
fn quick_fixes_from_alt_enter_the_bulb_and_the_agent_tool() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("insight-fixes");
    let root = code_nav(&mut ui);
    let pricing = root.join("src/pricing.rs");
    ui.harness.state_mut().open_file_for_test(&pricing);
    ui.frames(3);
    ui.click_text_area(egui::PointerButton::Primary);
    let (l, _) = at(&pricing, "pub fn line_total", "line_total");
    let end = std::fs::read_to_string(&pricing).unwrap().lines().nth(l + 1).unwrap().chars().count();
    ui.harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::ArrowUp);
    ui.frames(2);
    for _ in 0..l + 1 {
        ui.key(egui::Key::ArrowDown);
    }
    ui.key(egui::Key::End);
    ui.type_text(" + BROKEN");
    ui.wait("error", |a| a.problems_for_test().iter().any(|p| p.1 == "error"));
    for _ in 0..20 {
        ui.frames(1);
    }
    assert!(ui.harness.query_all_by_label("1 error, 0 warnings").next().is_some(), "the counter at the top right");
    // F2 from the top: on BROKEN.
    ui.harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::ArrowUp);
    ui.frames(1);
    ui.harness.key_press(egui::Key::F2);
    ui.frames(2);
    assert_eq!(ui.harness.state().cursor_for_test(), Some((l + 1, end + 3)), "F2 → the error");
    // Alt+Enter: the fixes, preferred first; Enter applies it (its edit is resolved first).
    ui.harness.key_press_modifiers(egui::Modifiers::ALT, egui::Key::Enter);
    ui.wait("menu", |_| true);
    for _ in a_minute() {
        ui.frames(1);
        if ui.has("Replace BROKEN with 0") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(ui.has("Replace BROKEN with 0") && ui.has("Remove the line") && ui.has("Sort the lines"), "the menu");
    ui.key(egui::Key::Enter);
    ui.wait("resolved and applied", |a| a.active_text_for_test().lines().nth(l + 1).is_some_and(|x| x.ends_with(" + 0")));
    ui.wait("clean", |a| a.problems_for_test().is_empty());
    for _ in 0..10 {
        ui.frames(1);
    }
    assert!(ui.harness.query_all_by_label("No problems found").next().is_some(), "the counter: ✓");
    // Again, through the bulb on the caret's line: Remove the line.
    ui.type_text(" + BROKEN");
    assert!(ui.harness.state().active_text_for_test().contains("+ 0 + BROKEN"), "typed after the fix: caret {:?}, line {:?}", ui.harness.state().cursor_for_test(), ui.harness.state().active_text_for_test().lines().nth(l + 1));
    ui.wait("error again", |a| a.problems_for_test().iter().any(|p| p.1 == "error"));
    ui.frames(3);
    ui.harness.get_by_label("Show quick fixes").click();
    for _ in a_minute() {
        ui.frames(1);
        if ui.has("Remove the line") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    ui.harness.get_by_label("Remove the line").click();
    ui.wait("line removed", |a| !a.active_text_for_test().contains("BROKEN") && !a.active_text_for_test().contains("price_of(&line.sku)"));
    // The agent tool: list, then apply by title.
    // (lib.rs, not open yet: code_fixes opens it.)
    let f2 = root.join("src/lib.rs");
    std::fs::write(&f2, std::fs::read_to_string(&f2).unwrap().replace(".sum()", ".sum::<f64>() + BROKEN")).unwrap();
    let (bl, _) = at(&f2, "+ BROKEN", "BROKEN");
    let call = |ui: &mut Ui, args: serde_json::Value| {
        let rx = ui.harness.state_mut().mcp_call_for_test("code_fixes", args);
        for _ in a_minute() {
            ui.frames(1);
            if let Ok(a) = rx.try_recv() {
                return a;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        panic!("no answer");
    };
    let v = call(&mut ui, serde_json::json!({ "path": f2, "line": bl + 1 })).expect("fixes");
    assert_eq!(v["fixes"][0], "Replace BROKEN with 0", "{v}");
    let v = call(&mut ui, serde_json::json!({ "path": f2, "line": bl + 1, "apply": "Replace BROKEN with 0" })).expect("applied");
    assert_eq!(v["applied"], "Replace BROKEN with 0");
    assert!(ui.harness.state().active_text_for_test().contains(".sum::<f64>() + 0"), "applied in the editor");
    unsafe { std::env::remove_var("KERNWAY_LSP_RUST_ANALYZER") };
}

/// A project with one file, opened, the caret in its text.
fn autosave_project(ui: &mut Ui, name: &str) -> PathBuf {
    let proj = ui.home.join(name);
    std::fs::create_dir_all(&proj).unwrap();
    let f = proj.join("notes.txt");
    std::fs::write(&f, "first line\n").unwrap();
    ui.harness.state_mut().open_folder_for_test(proj.clone());
    ui.frames(4);
    ui.harness.state_mut().open_file_for_test(&f);
    ui.frames(3);
    ui.click_text_area(egui::PointerButton::Primary);
    ui.harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::ArrowUp);
    ui.frames(2);
    f
}

#[test]
fn autosave_when_switching_to_another_app_and_when_a_tab_closes() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("autosave-focus");
    let f = autosave_project(&mut ui, "p");
    // The window has the focus, the user types…
    ui.harness.input_mut().viewports.entry(egui::ViewportId::ROOT).or_default().focused = Some(true);
    ui.frames(2);
    ui.type_text("edited ");
    assert!(ui.harness.state().active_dirty_for_test(), "modified");
    assert_eq!(std::fs::read_to_string(&f).unwrap(), "first line\n", "not written yet");
    // …and switches to another application: saved.
    ui.harness.input_mut().viewports.entry(egui::ViewportId::ROOT).or_default().focused = Some(false);
    ui.frames(2);
    assert_eq!(std::fs::read_to_string(&f).unwrap(), "edited first line\n", "saved on focus loss");
    assert!(!ui.harness.state().active_dirty_for_test());
    // Back, more typing, Cmd+W: saved, then closed.
    ui.harness.input_mut().viewports.entry(egui::ViewportId::ROOT).or_default().focused = Some(true);
    ui.frames(2);
    ui.type_text("again ");
    ui.harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::W);
    ui.frames(3);
    assert_eq!(std::fs::read_to_string(&f).unwrap(), "edited again first line\n", "saved when the tab closed");
    assert!(ui.harness.state().active_file_for_test().is_none(), "the tab is closed");
}

#[test]
fn autosave_before_a_run_and_when_the_window_closes() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("autosave-run");
    let f = autosave_project(&mut ui, "p");
    ui.type_text("for the run ");
    // Run Task… → `cat notes.txt` sees the edit.
    ui.click("Run Task…");
    let cmd = ui.harness.get(egui_kittest::kittest::By::new().role(egui::accesskit::Role::MultilineTextInput));
    cmd.focus();
    cmd.type_text("cat notes.txt");
    ui.frames(2);
    ui.button("Run");
    assert_eq!(std::fs::read_to_string(&f).unwrap(), "for the run first line\n", "saved before the run");
    // More typing, then the window's close button: saved, and the window closes (nothing to ask).
    ui.click_text_area(egui::PointerButton::Primary);
    ui.harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::ArrowUp);
    ui.frames(2);
    ui.type_text("at close ");
    ui.close_window();
    ui.frames(2);
    assert_eq!(std::fs::read_to_string(&f).unwrap(), "at close for the run first line\n", "saved on close");
    assert!(!ui.sent(&ViewportCommand::CancelClose), "closes without a question");
}

#[test]
fn a_new_unnamed_file_is_kept_as_a_scratch_file() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("autosave-scratch");
    let _ = autosave_project(&mut ui, "p");
    // New Scratch File (IntelliJ: ⇧⌘N / Ctrl+Alt+Shift+Insert; ⌘N in the editor is Generate).
    let (m, k) = if cfg!(target_os = "macos") { (egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, egui::Key::N) } else { (egui::Modifiers::CTRL | egui::Modifiers::ALT | egui::Modifiers::SHIFT, egui::Key::Insert) };
    ui.harness.key_press_modifiers(m, k);
    ui.frames(3);
    ui.click_text_area(egui::PointerButton::Primary);
    ui.type_text("an idea");
    ui.close_window();
    ui.frames(2);
    let dir = ui.home.join(if cfg!(target_os = "macos") { "Library/Application Support/kernway/scratches" } else { ".config/kernway/scratches" });
    assert_eq!(std::fs::read_to_string(dir.join("scratch.txt")).unwrap_or_default(), "an idea", "kept in the scratches folder");
    assert!(ui.harness.state().active_file_for_test().is_some_and(|p| p.ends_with("scratch.txt")), "the tab follows it");
}

/// Purpose: a tool window can fill the whole window and go back. Input: a
/// project with a file open, the Terminal under the editor; its title bar's
/// Expand, Collapse, then Expand and Hide. Expected: expanded, the editor's
/// tab is gone and the Terminal's title bar moves to the top; Collapse puts
/// it back where it was (default height), the tab back; Hide while expanded
/// leaves the editor, not an empty window.
#[test]
fn a_tool_window_expands_to_fill_the_window_and_collapses_back() {
    use egui_kittest::kittest::NodeT as _;
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("tool-expand");
    let proj = ui.home.join("exp");
    std::fs::create_dir_all(&proj).unwrap();
    let f = proj.join("orders.txt");
    std::fs::write(&f, "one\n").unwrap();
    ui.harness.state_mut().open_folder_for_test(proj.clone());
    ui.frames(3);
    ui.harness.state_mut().open_file_for_test(&f);
    ui.frames(3);
    let rx = ui.harness.state_mut().mcp_call_for_test("show_tool_window", serde_json::json!({ "name": "terminal" }));
    ui.frames(6);
    rx.try_recv().expect("answered").expect("shown");
    let expand = "Expand: fill the whole window (Collapse puts it back)";
    // The Project window has one too: the Terminal's is the lowest.
    let title_y = |ui: &Ui| ui.harness.query_all(By::new().role(egui::accesskit::Role::Button).label(expand)).map(|n| n.rect().top()).fold(f32::MIN, f32::max);
    let bottom_expand = |ui: &mut Ui| {
        let n = ui.harness.query_all(By::new().role(egui::accesskit::Role::Button).label(expand)).max_by(|a, b| a.rect().top().total_cmp(&b.rect().top())).unwrap();
        n.click();
        ui.frames(4);
    };
    // The editor's tab, on the strip at the top (the status bar names the file too).
    let tab = |ui: &Ui| ui.harness.query_all_by_label_contains("orders.txt").filter(|n| n.rect().top() < 200.0).count();
    let (home_y, tabs) = (title_y(&ui), tab(&ui));
    assert!(tabs > 0 && home_y > 200.0, "under the editor: {home_y}");
    bottom_expand(&mut ui);
    assert!(title_y(&ui) < 60.0, "its title bar at the top: {}", title_y(&ui));
    assert_eq!(tab(&ui), 0, "the editor is not shown");
    assert!(ui.harness.get(By::new().role(egui::accesskit::Role::Button).label(expand)).accesskit_node().is_disabled(), "Expand again: nothing to do");
    ui.button("Collapse: back to its place, at its default size");
    assert!((title_y(&ui) - home_y).abs() < 2.0, "back where it was: {} vs {home_y}", title_y(&ui));
    assert_eq!(tab(&ui), tabs, "the editor is back");
    bottom_expand(&mut ui);
    ui.button("Hide");
    assert_eq!(ui.harness.state().bottom_window_for_test(), None, "hidden");
    assert_eq!(tab(&ui), tabs, "the editor, not an empty window");
}

/// Purpose: a module's window on the left (HTTP here; Database, Remote
/// Hosts, Commit draw the same navigator header) has the same Expand /
/// Collapse / Hide as kernway's own windows, though the module draws it.
/// Input: a project with a file open, the HTTP window shown; Expand, then
/// Collapse, then Hide. Expected: expanded, it fills the window (the
/// editor's tab is gone, Expand disabled); Collapse brings the editor back
/// with the window at its place; Hide closes it and leaves the editor.
#[test]
fn a_module_window_on_the_left_expands_and_collapses_too() {
    use egui_kittest::kittest::NodeT as _;
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("module-expand");
    let proj = ui.home.join("mexp");
    std::fs::create_dir_all(&proj).unwrap();
    let f = proj.join("orders.txt");
    std::fs::write(&f, "one\n").unwrap();
    ui.harness.state_mut().open_folder_for_test(proj.clone());
    ui.frames(3);
    ui.harness.state_mut().open_file_for_test(&f);
    ui.frames(3);
    let rx = ui.harness.state_mut().mcp_call_for_test("show_tool_window", serde_json::json!({ "name": "http" }));
    ui.frames(6);
    rx.try_recv().expect("answered").expect("shown");
    let expand = "Expand: fill the whole window (Collapse puts it back)";
    let tab = |ui: &Ui| ui.harness.query_all_by_label_contains("orders.txt").filter(|n| n.rect().top() < 200.0).count();
    // The HTTP navigator's own title (its stripe icon is not a label).
    let title = |ui: &Ui| ui.harness.query_all_by_label("HTTP").count();
    let tabs = tab(&ui);
    assert!(tabs > 0, "the editor shows the file");
    assert!(title(&ui) > 0, "the HTTP window is open");
    // Its Expand: the one left of the editor (the bottom window may have one too).
    let left_expand = |ui: &mut Ui| {
        let n = ui.harness.query_all(By::new().role(egui::accesskit::Role::Button).label(expand)).min_by(|a, b| a.rect().top().total_cmp(&b.rect().top())).expect("an Expand button in the navigator header");
        n.click();
        ui.frames(4);
    };
    left_expand(&mut ui);
    assert_eq!(tab(&ui), 0, "expanded: the editor is not shown");
    assert!(title(&ui) > 0, "the HTTP window fills it");
    assert!(ui.harness.get(By::new().role(egui::accesskit::Role::Button).label(expand)).accesskit_node().is_disabled(), "Expand again: nothing to do");
    ui.button("Collapse: back to its place, at its default size");
    assert_eq!(tab(&ui), tabs, "the editor is back");
    assert!(title(&ui) > 0, "the HTTP window back at its place");
    let hide = ui.harness.query_all(By::new().role(egui::accesskit::Role::Button).label("Hide")).min_by(|a, b| a.rect().top().total_cmp(&b.rect().top())).unwrap();
    hide.click();
    ui.frames(4);
    assert_eq!(title(&ui), 0, "hidden");
    assert_eq!(tab(&ui), tabs, "the editor stays");
}

/// Purpose: a command an agent runs through MCP rewrites a file kernway
/// never wrote; Local History still has the change, under the command, and
/// can take it back. Input: a project with src/a.rs; the agent's run_task
/// `sed -i … src/a.rs`. Expected: an entry labelled "Agent (MCP): sed …
/// (run_task)" holding a.rs, its diff the old line → the new; undoing its
/// decision brings the file back as it was; a later change by another
/// program is an "External change".
#[test]
fn local_history_records_files_an_agents_command_changed() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("lh-command");
    let proj = ui.home.join("cmd");
    std::fs::create_dir_all(proj.join("src")).unwrap();
    let f = proj.join("src/a.rs");
    std::fs::write(&f, "fn total() -> u32 { 9 }\n").unwrap();
    ui.harness.state_mut().open_folder_for_test(proj.clone());
    ui.frames(4);
    ui.wait("first scan", |a| a.history_idle());
    let answer = |ui: &mut Ui, tool: &str, args: serde_json::Value| -> serde_json::Value {
        let rx = ui.harness.state_mut().mcp_call_for_test(tool, args);
        for _ in a_minute() {
            ui.frames(1);
            if let Ok(a) = rx.try_recv() {
                return a.unwrap_or_else(|e| panic!("{tool}: {e}"));
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("{tool}: no answer");
    };
    answer(&mut ui, "run_task", serde_json::json!({ "command": "sed -i.bak 's/9/10/' src/a.rs && rm src/a.rs.bak", "wait": true }));
    assert_eq!(std::fs::read_to_string(&f).unwrap(), "fn total() -> u32 { 10 }\n", "the command ran");
    // The scans while a command may still write (every 2 s) find it.
    let mut entry = serde_json::Value::Null;
    for _ in 0..60 {
        let v = answer(&mut ui, "local_history", serde_json::json!({ "path": f }));
        if v["entries"][0]["label"].as_str().is_some_and(|l| l.contains("(run_task)")) {
            entry = v["entries"][0].clone();
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert_eq!(entry["label"], "Agent (MCP): sed -i.bak 's/9/10/' src/a.rs && rm src/a.rs.bak (run_task)", "{entry}");
    assert_eq!(entry["files"], serde_json::json!(["src/a.rs"]), "the backup the command removed again is not listed");
    let d = answer(&mut ui, "local_history_diff", serde_json::json!({ "path": f, "id": entry["id"] }));
    let d = d.to_string();
    assert!(d.contains("-fn total() -> u32 { 9 }") && d.contains("+fn total() -> u32 { 10 }"), "{d}");
    // Undo the agent's decision: the file as it was before the command.
    answer(&mut ui, "local_history_undo", serde_json::json!({ "id": entry["decision"] }));
    assert_eq!(std::fs::read_to_string(&f).unwrap(), "fn total() -> u32 { 9 }\n", "undone");
    // Ten minutes later, another program changes it; the person comes back to kernway.
    ui.harness.state_mut().history_end_command_watch_for_test();
    ui.harness.input_mut().viewports.entry(egui::ViewportId::ROOT).or_default().focused = Some(false);
    ui.frames(2);
    std::fs::write(&f, "fn total() -> u32 { 11 }\n").unwrap();
    ui.harness.input_mut().viewports.entry(egui::ViewportId::ROOT).or_default().focused = Some(true);
    ui.frames(2);
    ui.wait("scan on coming back", |a| a.history_idle());
    let v = answer(&mut ui, "local_history", serde_json::json!({ "path": f }));
    assert_eq!(v["entries"][0]["label"], "External change", "{v}");
    assert!(v["entries"][0]["decision"].is_null(), "not the agent's: undoing its decision would not touch it");
}

#[test]
fn local_history_records_who_changed_a_file_shows_the_diff_and_reverts() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("local-history");
    let proj = ui.home.join("lh");
    std::fs::create_dir_all(&proj).unwrap();
    // The project's own repository: Local History must not touch it.
    let git = |args: &[&str]| assert!(std::process::Command::new("git").args(args).current_dir(&proj).env("GIT_AUTHOR_NAME", "t").env("GIT_AUTHOR_EMAIL", "t@t").env("GIT_COMMITTER_NAME", "t").env("GIT_COMMITTER_EMAIL", "t@t").output().unwrap().status.success());
    let f = proj.join("notes.txt");
    std::fs::write(&f, "one\n").unwrap();
    git(&["init", "-q", "-b", "main"]);
    git(&["add", "."]);
    git(&["commit", "-q", "-m", "start"]);
    ui.harness.state_mut().open_folder_for_test(proj.clone());
    ui.frames(4);
    ui.harness.state_mut().open_file_for_test(&f);
    ui.frames(3);
    ui.click_text_area(egui::PointerButton::Primary);
    ui.harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::ArrowUp);
    ui.frames(2);
    let idle = |ui: &mut Ui| ui.wait("history recorded", |a| a.history_idle());
    // 1. The user types and saves (⌘S).
    ui.type_text("two ");
    ui.harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::S);
    ui.frames(2);
    idle(&mut ui);
    // 2. Someone else changes the file; the user types and saves again: that change is kept too.
    std::fs::write(&f, "two one\nfrom outside\n").unwrap();
    let rx = ui.harness.state_mut().mcp_call_for_test("replace_in_file", serde_json::json!({ "path": f, "old": "two one", "new": "two one (agent)" }));
    ui.frames(3);
    let v = rx.try_recv().expect("answered").expect("edited");
    assert_eq!(v["saved"], true);
    // The agent asks for the history right away: its edit is listed (the answer waits for the recorder).
    let rx = ui.harness.state_mut().mcp_call_for_test("local_history", serde_json::json!({ "path": f }));
    let mut got = None;
    for _ in a_minute() {
        ui.frames(1);
        if let Ok(a) = rx.try_recv() {
            got = Some(a);
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let v = got.expect("answered").expect("history");
    assert_eq!(v["entries"][0]["label"], "Agent (MCP): replace_in_file", "{v}");
    idle(&mut ui);
    // 3. Auto-save when switching to another app.
    ui.harness.input_mut().viewports.entry(egui::ViewportId::ROOT).or_default().focused = Some(true);
    ui.frames(2);
    ui.click_text_area(egui::PointerButton::Primary);
    ui.harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::ArrowUp);
    ui.frames(2);
    ui.type_text("three ");
    ui.harness.input_mut().viewports.entry(egui::ViewportId::ROOT).or_default().focused = Some(false);
    ui.frames(2);
    idle(&mut ui);
    // The editor's menu ▸ Local History: a tab with every change, newest first.
    ui.click_text_area(egui::PointerButton::Secondary);
    ui.click_contains("Local History");
    ui.frames(3);
    for want in ["Auto-save (switched to another app)", "Agent (MCP): replace_in_file", "External change", "Saved", "Original version"] {
        assert!(ui.has(want), "entry {want:?} listed");
    }
    // The agent's entry: its diff.
    ui.click_contains("Agent (MCP): replace_in_file");
    assert!(ui.has("+two one (agent)") && ui.has("-two one"), "the agent's change as a diff");
    assert!(ui.has(" from outside"), "made on the file as it was on disk: the outside change is kept");
    // Back to what the user saved: Revert.
    ui.click_contains("·  Saved");
    assert!(ui.has("+two one"), "the user's change");
    ui.button("Revert to this version");
    idle(&mut ui);
    assert_eq!(std::fs::read_to_string(&f).unwrap(), "two one\n", "the file as the user saved it");
    assert_eq!(ui.harness.state().active_title_for_test(), "Local History: notes.txt");
    ui.frames(3);
    assert!(ui.has("Reverted to \"Saved\""), "the revert is in the history too");
    // The project's git: untouched (one commit, only the user's file modified).
    let log = std::process::Command::new("git").args(["log", "--oneline"]).current_dir(&proj).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&log.stdout).lines().count(), 1, "no commits added to the project");
    let st = std::process::Command::new("git").args(["status", "--porcelain"]).current_dir(&proj).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&st.stdout).trim(), "M notes.txt");
}

impl Ui {
    fn rect_of(&self, label_part: &str) -> egui::Rect {
        self.harness.query_all_by_label_contains(label_part).next().unwrap_or_else(|| panic!("nothing labelled …{label_part}…")).rect()
    }

    /// Real pointer events (a person's click, right-click, drag).
    fn pointer(&mut self, at: egui::Pos2, button: egui::PointerButton) {
        self.frames(30);
        self.harness.event(egui::Event::PointerMoved(at));
        self.harness.step();
        self.harness.event(egui::Event::PointerButton { pos: at, button, pressed: true, modifiers: Default::default() });
        self.harness.step();
        self.harness.event(egui::Event::PointerButton { pos: at, button, pressed: false, modifiers: Default::default() });
        self.frames(3);
    }

    fn right_click_on(&mut self, label_part: &str) {
        let at = self.rect_of(label_part).center();
        self.pointer(at, egui::PointerButton::Secondary);
    }

    fn hover_on(&mut self, label_part: &str) {
        let at = self.rect_of(label_part).center();
        self.harness.event(egui::Event::PointerMoved(at));
        self.frames(3);
    }

    /// The hover button `tip` of the line under the pointer.
    fn click_hover_button(&mut self, tip: &str) {
        let at = self.harness.get(By::new().role(egui::accesskit::Role::Button).label(tip)).rect().center();
        self.pointer(at, egui::PointerButton::Primary);
    }

    fn drag_onto(&mut self, from: &str, to: egui::Pos2) {
        let a = self.rect_of(from).center();
        self.frames(30);
        self.harness.event(egui::Event::PointerMoved(a));
        self.harness.step();
        self.harness.event(egui::Event::PointerButton { pos: a, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() });
        self.harness.step();
        for k in 1..=20 {
            self.harness.event(egui::Event::PointerMoved(a + (to - a) * (k as f32 / 20.0)));
            self.harness.step();
        }
        self.harness.event(egui::Event::PointerButton { pos: to, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() });
        self.frames(4);
    }
}

/// The HTTP navigator is the same tree as the Database and Remote Hosts ones:
/// project folders holding .http files, their requests; hover buttons, a
/// right-click menu, drag and drop, a filter — every change lands in the files.
#[test]
fn http_navigator_groups_files_in_folders_and_edits_requests() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("http-nav");
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        use std::io::{Read, Write};
        if let Ok((mut s, _)) = listener.accept() {
            let mut buf = [0u8; 4096];
            let _ = s.read(&mut buf);
            let body = r#"{"status":"UP"}"#;
            let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        }
    });
    let proj = ui.home.join("shop");
    std::fs::create_dir_all(proj.join("api")).unwrap();
    std::fs::write(proj.join("requests.http"), format!("### Health\nGET http://127.0.0.1:{port}/health\n")).unwrap();
    std::fs::write(proj.join("api/orders.http"), "@host = http://127.0.0.1:1\n\n### List orders\nGET {{host}}/orders\n\n### Create order\nPOST {{host}}/orders\nContent-Type: application/json\n\n{\"sku\": \"A-1\"}\n").unwrap();
    std::fs::write(proj.join("api/customers.http"), "### Customer 7\nGET http://127.0.0.1:1/customers/7\nAccept: application/json\n").unwrap();
    ui.harness.state_mut().open_folder_for_test(proj.clone());
    ui.frames(3);
    ui.click("HTTP — requests (.http files and forms), load tests");
    assert!(ui.has("api  (3)") && ui.has("orders.http  (2)") && ui.has("customers.http  (1)") && ui.has("requests.http  (1)"), "folders, files, request counts");

    // A folder closes and opens.
    ui.click("api  (3)");
    assert!(!ui.has("orders.http"), "folded");
    ui.click("api  (3)");
    assert!(ui.has("orders.http  (2)"));

    // The filter keeps the matching requests.
    ui.field("").focus();
    ui.field("").type_text("customer");
    ui.frames(3);
    assert!(ui.has("Customer 7") && !ui.has("List orders") && !ui.has("Health"), "filtered");
    ui.field("customer").focus();
    ui.harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    ui.harness.key_press(egui::Key::Backspace);
    ui.frames(3);
    assert!(ui.has("List orders"));

    // Hover a request: its Send button sends it, the response shows under the file.
    ui.hover_on("Health");
    ui.click_hover_button("Send");
    for _ in a_minute() {
        ui.frames(2);
        if ui.has("\"UP\"") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(ui.has("\"UP\""), "sent from the hover button");
    assert_eq!(ui.harness.state().active_title_for_test(), "requests.http");

    // Right-click ▸ Move to File: the request (with its body) goes to the other file.
    ui.right_click_on("Create order");
    ui.click("Move to File");
    ui.click("api/customers.http");
    let customers = std::fs::read_to_string(proj.join("api/customers.http")).unwrap();
    let orders = std::fs::read_to_string(proj.join("api/orders.http")).unwrap();
    assert!(customers.contains("### Create order\nPOST {{host}}/orders") && customers.contains("{\"sku\": \"A-1\"}"), "{customers}");
    assert!(!orders.contains("Create order") && orders.contains("@host = "), "{orders}");
    assert!(ui.has("customers.http  (2)") && ui.has("orders.http  (1)"));

    // Drag it back onto orders.http.
    let to = ui.rect_of("orders.http  (1)").center();
    ui.drag_onto("Create order", to);
    assert!(std::fs::read_to_string(proj.join("api/orders.http")).unwrap().contains("### Create order"), "dragged back");
    assert!(ui.has("customers.http  (1)") && ui.has("orders.http  (2)"));

    // Duplicate, then delete the copy (after the question).
    ui.right_click_on("List orders");
    ui.click("Duplicate");
    assert!(std::fs::read_to_string(proj.join("api/orders.http")).unwrap().contains("### List orders (copy)\nGET {{host}}/orders"));
    ui.right_click_on("List orders (copy)");
    ui.click("Delete Request…");
    assert!(ui.has("Delete the request \"List orders (copy)\"?"));
    ui.button("Delete");
    assert!(!std::fs::read_to_string(proj.join("api/orders.http")).unwrap().contains("(copy)"), "deleted");

    // Copy as cURL.
    ui.right_click_on("Customer 7");
    ui.click("Copy as cURL");
    assert_eq!(ui.harness.state().status_for_test(), "Copied Customer 7 as cURL");

    // A file dragged out of its folder goes to the project root.
    let empty = ui.harness.ctx.content_rect().left_bottom() + egui::vec2(120.0, -120.0);
    ui.drag_onto("customers.http", empty);
    assert!(proj.join("customers.http").exists() && !proj.join("api/customers.http").exists(), "moved to the root");
    assert!(ui.has("api  (2)"));

    // The file's + adds a request and opens it.
    ui.hover_on("requests.http  (1)");
    ui.click_hover_button("New Request in This File");
    assert!(std::fs::read_to_string(proj.join("requests.http")).unwrap().contains("### New request\nGET http://localhost:8080/"));
    assert!(ui.has("requests.http  (2)"));
    assert_eq!(ui.harness.state().active_title_for_test(), "requests.http");
}

/// Connections move between customer folders like hosts do: drag onto a
/// folder, Move to Folder, rename a folder — saved with the connections.
#[test]
fn connections_move_between_folders_and_folders_rename() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("db-folders");
    for (n, f, e) in [("ABC-dev", "ABC", "dev"), ("ABC-prod", "ABC", "prod"), ("DEF-uat", "DEF", "uat"), ("local", "", "")] {
        ui.harness.state_mut().db_connection_json_for_test(oracle(n, f, e));
    }
    ui.click("Database Navigator — connections by folder, tables, packages…");
    // Hovering a connection shows its buttons.
    ui.hover_on("ABC-prod");
    let prod = ui.rect_of("ABC-prod");
    assert!(ui.harness.query_all(By::new().role(egui::accesskit::Role::Button).label("Open Console")).any(|b| (b.rect().center().y - prod.center().y).abs() < 6.0), "hover buttons on its line");
    // Drag ABC-dev onto DEF.
    let to = ui.rect_of("DEF  (1)").center();
    ui.drag_onto("ABC-dev", to);
    assert!(ui.has("ABC  (1)") && ui.has("DEF  (2)"), "dragged into DEF");
    // Right-click ▸ Move to Folder ▸ (no folder).
    ui.right_click_on("DEF-uat");
    ui.click("Move to Folder");
    ui.click("(no folder)");
    assert!(ui.has("DEF  (1)"), "out of its folder");
    // Rename ABC.
    ui.right_click_on("ABC  (1)");
    ui.click("Rename Folder…");
    // The old name starts selected: typing replaces it.
    ui.type_text("ABC Corp");
    ui.key(egui::Key::Enter);
    assert!(ui.has("ABC Corp  (1)"), "renamed");
    let rx = ui.harness.state_mut().mcp_call_for_test("db_connections", serde_json::json!({}));
    ui.frames(2);
    let v = rx.try_recv().unwrap().unwrap();
    let folder = |n: &str| v["connections"].as_array().unwrap().iter().find(|c| c["name"] == n).map(|c| c["folder"].clone()).unwrap();
    assert_eq!([folder("ABC-prod"), folder("ABC-dev"), folder("DEF-uat")], [serde_json::json!("ABC Corp"), serde_json::json!("DEF"), serde_json::Value::Null], "{v}");
}

/// XML in the editor: checked against the XSD it names while typing (the
/// problem on its line, the counter), and Transform with XSLT… from the
/// editor's right-click menu, the stylesheet's parameter in the dialog, the
/// result in a tab. libxml2 / libxslt (skipped where they are not installed).
#[test]
fn xml_is_checked_while_typing_and_transformed_with_xslt() {
    if kernway::xml::tool("xsltproc").is_none() || kernway::xml::tool("xmllint").is_none() {
        return eprintln!("libxslt / libxml2 not installed — skipping");
    }
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("xml");
    let proj = ui.home.join("shop");
    std::fs::create_dir_all(&proj).unwrap();
    let cols = vec![("NAME".to_string(), "varchar(20)".to_string(), false), ("TOTAL".to_string(), "numeric(10,2)".to_string(), false)];
    std::fs::write(proj.join("orders.xsd"), kernway::db::xsd::generate("orders", &cols)).unwrap();
    std::fs::write(
        proj.join("orders.xml"),
        "<rows xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\" xsi:noNamespaceSchemaLocation=\"orders.xsd\">\n  <row><NAME>Ánh</NAME><TOTAL>12.50</TOTAL></row>\n  <row><NAME>Bảo</NAME><TOTAL>7</TOTAL></row>\n</rows>\n",
    )
    .unwrap();
    std::fs::write(
        proj.join("report.xsl"),
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
  <xsl:output method="html"/>
  <xsl:param name="title" select="'Orders'"/>
  <xsl:template match="/rows"><html><body><h1><xsl:value-of select="$title"/></h1><xsl:for-each select="row"><p><xsl:value-of select="NAME"/>=<xsl:value-of select="TOTAL"/></p></xsl:for-each><p>sum=<xsl:value-of select="sum(row/TOTAL)"/></p></body></html></xsl:template>
</xsl:stylesheet>"#,
    )
    .unwrap();
    ui.harness.state_mut().open_folder_for_test(proj.clone());
    ui.harness.state_mut().open_file_for_test(&proj.join("orders.xml"));
    ui.frames(3);
    ui.wait("checked: valid", |a| a.insight_checked_for_test(&a.active_file_for_test().unwrap()));
    assert!(ui.harness.state().problems_for_test().is_empty());
    assert!(ui.harness.query_all_by_label("No problems found").next().is_some(), "the counter: ✓");
    // Type a wrong total: the schema's error on that line.
    ui.click_text_area(egui::PointerButton::Primary);
    ui.harness.state_mut().caret_at_for_test(2, "  <row><NAME>Bảo</NAME><TOTAL>7".chars().count());
    ui.type_text(",5");
    ui.wait("schema error", |a| a.problems_for_test().iter().any(|p| p.1 == "error" && p.2.contains("'7,5'")));
    assert_eq!(ui.harness.state().problems_for_test()[0].0, 2, "on the edited line");
    assert!(ui.harness.query_all_by_label("1 error, 0 warnings").next().is_some());
    ui.harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Z);
    ui.wait("valid again", |a| a.problems_for_test().is_empty());
    // Right-click ▸ Transform with XSLT…
    ui.click_text_area(egui::PointerButton::Secondary);
    ui.click_contains("Transform with XSLT…");
    assert!(ui.has("Transform with XSLT"));
    let xsl = ui.harness.get(By::new().role(egui::accesskit::Role::TextInput).label("XSLT"));
    xsl.focus();
    xsl.type_text(&proj.join("report.xsl").display().to_string());
    ui.frames(4);
    assert!(ui.has_field("Orders"), "the stylesheet's parameter, with its default");
    let title = ui.field("Orders");
    title.focus();
    ui.frames(2);
    ui.harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    ui.frames(2);
    ui.type_text("Đơn hàng");
    let out = ui.harness.get(By::new().role(egui::accesskit::Role::TextInput).label("Output")).value().unwrap_or_default();
    assert!(out.ends_with("/shop/orders.html"), "the output named by xsl:output: {out}");
    ui.button("Transform");
    ui.wait("result open", |a| a.active_title_for_test() == "orders.html");
    let html = ui.harness.state().active_text_for_test();
    assert!(html.contains("<h1>Đơn hàng</h1>") && html.contains("<p>Ánh=12.50</p>") && html.contains("sum=19.5"), "{html}");
}

/// The json module: a JSON file is checked while typing (a value against the
/// schema its "$schema" names, on that value's line; a key given twice, a
/// warning), queried with JSONPath from its right-click menu (a click on a
/// match goes to its line), and converted from Convert to ▸ YAML. Agents do
/// the same with json_validate / json_query / json_convert.
#[test]
fn json_is_checked_queried_and_converted() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("json");
    let proj = ui.home.join("shop");
    std::fs::create_dir_all(&proj).unwrap();
    std::fs::write(
        proj.join("order.schema.json"),
        r#"{ "type": "object", "required": ["id", "items"],
  "properties": { "id": { "type": "integer" },
    "items": { "type": "array", "items": { "type": "object", "properties": { "qty": { "type": "integer", "minimum": 1 } } } } } }"#,
    )
    .unwrap();
    std::fs::write(
        proj.join("order.json"),
        "{\n  \"$schema\": \"order.schema.json\",\n  \"id\": 7,\n  \"customer\": \"Ánh\",\n  \"items\": [\n    { \"sku\": \"tea\", \"qty\": 2 },\n    { \"sku\": \"cake\", \"qty\": 5 }\n  ]\n}\n",
    )
    .unwrap();
    ui.harness.state_mut().open_folder_for_test(proj.clone());
    ui.harness.state_mut().open_file_for_test(&proj.join("order.json"));
    ui.frames(3);
    ui.wait("checked: valid", |a| a.insight_checked_for_test(&a.active_file_for_test().unwrap()));
    assert!(ui.harness.state().problems_for_test().is_empty(), "{:?}", ui.harness.state().problems_for_test());
    // A quantity of 0 breaks the schema's minimum: the error is on that line.
    ui.click_text_area(egui::PointerButton::Primary);
    ui.harness.state_mut().caret_at_for_test(6, "    { \"sku\": \"cake\", \"qty\": ".chars().count());
    ui.harness.key_press(egui::Key::Delete);
    ui.type_text("0");
    ui.wait("schema error", |a| a.problems_for_test().iter().any(|p| p.1 == "error" && p.2.contains("Schema")));
    assert_eq!(ui.harness.state().problems_for_test()[0].0, 6, "on the line of the value: {:?}", ui.harness.state().problems_for_test());
    ui.harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Z);
    ui.harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Z);
    ui.wait("valid again", |a| a.problems_for_test().is_empty());
    // A key given twice: a warning where it is repeated.
    ui.click_text_area(egui::PointerButton::Primary);
    // (Typed on the line of "customer", before it: no line break to type.)
    ui.harness.state_mut().caret_at_for_test(3, 2);
    ui.type_text("\"id\": 8, ");
    ui.wait("duplicate key", |a| a.problems_for_test().iter().any(|p| p.1 == "warning" && p.2.contains("Duplicate key \"id\"")));
    ui.harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Z);
    ui.wait("no warning", |a| a.problems_for_test().is_empty());
    // Right-click ▸ Query with JSONPath…: matches as you type, a click goes to the line.
    ui.harness.state_mut().editor_menu_for_test();
    ui.frames(3);
    ui.click_part("Query with JSONPath…");
    let q = ui.harness.get(By::new().role(egui::accesskit::Role::TextInput).label("Query"));
    q.focus();
    ui.frames(2);
    ui.type_text("$.items[?@.qty > 3].sku");
    ui.frames(3);
    assert!(ui.has("1 match"), "one item over 3");
    ui.click_part("/items/1/sku");
    assert_eq!(ui.harness.state().cursor_for_test().map(|c| c.0), Some(6), "went to the match's line");
    ui.button("Close");
    // Right-click ▸ Convert to ▸ YAML: written next to it, opened.
    ui.harness.state_mut().editor_menu_for_test();
    ui.frames(3);
    ui.harness.query_all_by_label_contains("Convert to").next().unwrap().hover();
    ui.frames(4);
    ui.click_part("YAML");
    ui.wait("yaml open", |a| a.active_title_for_test() == "order.yaml");
    let yaml = ui.harness.state().active_text_for_test();
    assert!(yaml.contains("customer: Ánh") && yaml.contains("sku: cake"), "{yaml}");
    // Agents.
    let v = mcp(&mut ui, "json_validate", serde_json::json!({ "path": "order.json" })).unwrap();
    assert_eq!(v["valid"], true, "{v}");
    let r = mcp(&mut ui, "json_query", serde_json::json!({ "path": "order.json", "query": "$..qty" })).unwrap();
    assert_eq!(r["count"], 2);
    assert_eq!(r["matches"][1]["line"], 7, "1-based: {r}");
    let c = mcp(&mut ui, "json_convert", serde_json::json!({ "path": "order.json", "to": "xml" })).unwrap();
    let xml = std::fs::read_to_string(c["output"].as_str().unwrap()).unwrap();
    assert!(xml.contains("<customer>Ánh</customer>"), "{xml}");
    // CSV: one object is one row (its nested items as JSON text); a bare number has no rows.
    let c = mcp(&mut ui, "json_convert", serde_json::json!({ "path": "order.json", "to": "csv" })).unwrap();
    let csv = std::fs::read_to_string(c["output"].as_str().unwrap()).unwrap();
    assert!(csv.lines().next().is_some_and(|h| h.contains("customer")) && csv.contains("Ánh"), "{csv}");
    std::fs::write(proj.join("n.json"), "42").unwrap();
    let bad = mcp(&mut ui, "json_convert", serde_json::json!({ "path": "n.json", "to": "csv" }));
    assert!(bad.is_err_and(|e| e.contains("rows")), "a number is not rows");
    // Schemas from the web (kept copies here: tests have no network): a
    // "$schema" URL, and SchemaStore's catalog by file name.
    let keep = |url: &str, v: serde_json::Value| {
        let dir = kernway::settings::config_dir().unwrap().join("schemas");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(format!("{}.json", &kernway::tools::sha256_hex(url.as_bytes())[..32])), v.to_string()).unwrap();
    };
    keep("https://example.test/port.json", serde_json::json!({ "properties": { "port": { "type": "integer", "maximum": 65535 } } }));
    keep(kernway::data::schemas::CATALOG, serde_json::json!({ "schemas": [{ "name": "shop", "url": "https://example.test/port.json", "fileMatch": ["shop.config.json"] }] }));
    std::fs::write(proj.join("server.json"), "{\n  \"$schema\": \"https://example.test/port.json\",\n  \"port\": 70000\n}\n").unwrap();
    std::fs::write(proj.join("shop.config.json"), "{\n  \"port\": \"80\"\n}\n").unwrap();
    let v = mcp(&mut ui, "json_validate", serde_json::json!({ "path": "server.json" })).unwrap();
    assert_eq!((v["valid"].clone(), v["problems"][0]["line"].clone(), v["schema"].clone()), (serde_json::json!(false), serde_json::json!(3), serde_json::json!("https://example.test/port.json")), "{v}");
    ui.harness.state_mut().open_file_for_test(&proj.join("shop.config.json"));
    ui.wait("schemastore schema", |a| a.problems_for_test().iter().any(|p| p.0 == 1 && p.2.contains("Schema")));
    let st = mcp(&mut ui, "json_state", serde_json::json!({})).unwrap();
    assert!(st["schemas"].as_array().unwrap().iter().any(|s| s["from_schemastore"] == true), "{st}");
    // A schema that cannot be had: the file is still checked, and says why not.
    std::fs::write(proj.join("far.json"), "{ \"$schema\": \"https://example.test/missing.json\", \"a\": 1 }").unwrap();
    let v = mcp(&mut ui, "json_validate", serde_json::json!({ "path": "far.json" })).unwrap();
    assert_eq!(v["valid"], true);
    assert!(v["schema_error"].as_str().is_some_and(|e| e.contains("KERNWAY_OFFLINE")), "{v}");
    // JSON5 is checked too.
    std::fs::write(proj.join("app.json5"), "{\n  name: 'shop',\n  port: 80\n  debug: true,\n}\n").unwrap();
    let v = mcp(&mut ui, "json_validate", serde_json::json!({ "path": "app.json5" })).unwrap();
    assert_eq!((v["valid"].clone(), v["problems"][0]["line"].clone()), (serde_json::json!(false), serde_json::json!(4)), "{v}");
}

/// The csv module: a row with too many fields is flagged on its line; the
/// tab's Table view shows the rows, and a click on a cell goes to its line
/// in the text; Convert to ▸ JSON writes an array of objects. Agents read
/// rows and get SQL INSERT statements.
#[test]
fn csv_is_checked_shown_as_a_table_and_converted() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("csv");
    let proj = ui.home.join("shop");
    std::fs::create_dir_all(&proj).unwrap();
    std::fs::write(proj.join("orders.csv"), "id;customer;total\n1;Ánh;12.50\n2;Bảo;7\n3;Chi;9;oops\n").unwrap();
    ui.harness.state_mut().open_folder_for_test(proj.clone());
    ui.harness.state_mut().open_file_for_test(&proj.join("orders.csv"));
    ui.frames(4);
    ui.wait("checked", |a| a.problems_for_test().iter().any(|p| p.2.contains("4 fields; the header has 3")));
    assert_eq!(ui.harness.state().problems_for_test()[0].0, 3, "on the row's line");
    assert!(ui.has("3 rows · separator ';'"), "the toolbar says what it read");
    // The Table view.
    ui.button("Table");
    assert!(ui.has("Bảo") && ui.has("customer"));
    assert!(!ui.harness.state().active_text_for_test().is_empty());
    ui.click_part("Bảo");
    assert_eq!(ui.harness.state().cursor_for_test().map(|c| c.0), Some(2), "went to the row's line");
    assert!(ui.harness.query_all(By::new().role(egui::accesskit::Role::Button).label("Table")).next().is_some(), "back in the text, the toolbar stays");
    // Right-click ▸ Convert to ▸ JSON (the ragged row fixed first).
    ui.harness.state_mut().caret_at_for_test(3, "3;Chi;9".chars().count());
    ui.click_text_area(egui::PointerButton::Primary);
    ui.harness.state_mut().caret_at_for_test(3, "3;Chi;9".chars().count());
    for _ in 0..5 {
        ui.harness.key_press(egui::Key::Delete);
    }
    ui.wait("fixed", |a| a.problems_for_test().is_empty());
    ui.harness.state_mut().editor_menu_for_test();
    ui.frames(3);
    ui.harness.query_all_by_label_contains("Convert to").next().unwrap().hover();
    ui.frames(4);
    ui.click_part("JSON");
    ui.wait("json open", |a| a.active_title_for_test() == "orders.json");
    let j: serde_json::Value = serde_json::from_str(&ui.harness.state().active_text_for_test()).unwrap();
    // Typed, as the SQL conversion: numbers are numbers, text is text.
    assert_eq!(j[1], serde_json::json!({ "id": 2, "customer": "Bảo", "total": 7 }));
    // Agents.
    let r = mcp(&mut ui, "csv_rows", serde_json::json!({ "path": "orders.csv", "offset": 2, "limit": 5 })).unwrap();
    assert_eq!((r["total"].clone(), r["rows"][0]["line"].clone(), r["rows"][0]["fields"][1].clone()), (serde_json::json!(3), serde_json::json!(4), serde_json::json!("Chi")));
    let c = mcp(&mut ui, "csv_convert", serde_json::json!({ "path": "orders.csv", "to": "sql" })).unwrap();
    let sql = std::fs::read_to_string(c["output"].as_str().unwrap()).unwrap();
    assert!(sql.contains("INSERT INTO \"orders\" (\"id\", \"customer\", \"total\") VALUES (1, 'Ánh', 12.50);"), "{sql}");
    let v = mcp(&mut ui, "csv_view", serde_json::json!({ "path": "orders.csv", "view": "Table" })).unwrap();
    assert_eq!(v["view"], "Table");
    ui.frames(3);
    assert!(ui.has("Ánh"));
}

/// The yaml, toml, properties (.env) and ini modules: a YAML file broken
/// while typing shows the error on its line and is converted from Convert to ▸
/// JSON; agents check and convert TOML, .env and INI files the same way.
#[test]
fn yaml_toml_env_and_ini_are_checked_and_converted() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("formats");
    let proj = ui.home.join("app");
    std::fs::create_dir_all(&proj).unwrap();
    std::fs::write(proj.join("app.yaml"), "name: Cửa hàng\nserver:\n  port: 8080\n  hosts: [a, b]\n").unwrap();
    std::fs::write(proj.join("Cargo.toml"), "[package]\nname = \"shop\"\nversion = \"0.1.0\"\n\n[dependencies]\nserde = \"1\"\n").unwrap();
    std::fs::write(proj.join(".env"), "export DB_URL=\"postgres://localhost/shop\"\nPORT=5432\nPORT=6543\n").unwrap();
    std::fs::write(proj.join("setup.cfg"), "[metadata]\nname = shop\n[options\nzip_safe = false\n").unwrap();
    ui.harness.state_mut().open_folder_for_test(proj.clone());
    ui.harness.state_mut().open_file_for_test(&proj.join("app.yaml"));
    ui.frames(4);
    ui.wait("checked", |a| a.insight_checked_for_test(&a.active_file_for_test().unwrap()));
    assert!(ui.harness.state().problems_for_test().is_empty());
    // Break the flow list on line 4: the error is there.
    ui.click_text_area(egui::PointerButton::Primary);
    ui.harness.state_mut().caret_at_for_test(3, "  hosts: [a, b".chars().count());
    ui.harness.key_press(egui::Key::Delete);
    ui.wait("yaml error", |a| a.problems_for_test().iter().any(|p| p.1 == "error"));
    assert!(ui.harness.state().problems_for_test()[0].0 >= 3, "{:?}", ui.harness.state().problems_for_test());
    ui.harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Z);
    ui.wait("valid again", |a| a.problems_for_test().is_empty());
    // Right-click ▸ Convert to ▸ JSON.
    ui.harness.state_mut().editor_menu_for_test();
    ui.frames(3);
    ui.harness.query_all_by_label_contains("Convert to").next().unwrap().hover();
    ui.frames(4);
    ui.click_part("JSON");
    ui.wait("json open", |a| a.active_title_for_test() == "app.json");
    let j: serde_json::Value = serde_json::from_str(&ui.harness.state().active_text_for_test()).unwrap();
    assert_eq!(j, serde_json::json!({ "name": "Cửa hàng", "server": { "port": 8080, "hosts": ["a", "b"] } }));
    // Agents: TOML, .env, INI.
    let v = mcp(&mut ui, "toml_validate", serde_json::json!({ "path": "Cargo.toml" })).unwrap();
    assert_eq!(v["valid"], true, "{v}");
    let c = mcp(&mut ui, "toml_convert", serde_json::json!({ "path": "Cargo.toml", "to": "yaml" })).unwrap();
    assert!(std::fs::read_to_string(c["output"].as_str().unwrap()).unwrap().contains("name: shop"));
    let v = mcp(&mut ui, "properties_validate", serde_json::json!({ "path": ".env" })).unwrap();
    assert_eq!((v["valid"].clone(), v["problems"][0]["line"].clone(), v["problems"][0]["severity"].clone()), (serde_json::json!(true), serde_json::json!(3), serde_json::json!("warning")), "PORT set twice: {v}");
    let c = mcp(&mut ui, "properties_convert", serde_json::json!({ "path": ".env", "to": "json" })).unwrap();
    let j: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(c["output"].as_str().unwrap()).unwrap()).unwrap();
    assert_eq!(j, serde_json::json!({ "DB_URL": "postgres://localhost/shop", "PORT": "6543" }));
    let v = mcp(&mut ui, "ini_validate", serde_json::json!({ "path": "setup.cfg" })).unwrap();
    assert_eq!((v["valid"].clone(), v["problems"][0]["line"].clone()), (serde_json::json!(false), serde_json::json!(3)), "{v}");
    // A target a format does not offer.
    assert!(mcp(&mut ui, "ini_convert", serde_json::json!({ "path": "setup.cfg", "to": "csv" })).is_err());
    // YAML against schemas (kept copies: tests have no network): the
    // yaml-language-server comment, and Kubernetes' by apiVersion / kind —
    // each `---` document on its own, the error on the value's line.
    let keep = |url: &str, v: serde_json::Value| {
        let dir = kernway::settings::config_dir().unwrap().join("schemas");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(format!("{}.json", &kernway::tools::sha256_hex(url.as_bytes())[..32])), v.to_string()).unwrap();
    };
    keep("https://example.test/app.json", serde_json::json!({ "properties": { "server": { "properties": { "port": { "type": "integer" } } } } }));
    std::fs::write(proj.join("svc.yaml"), "# yaml-language-server: $schema=https://example.test/app.json\nserver:\n  port: eighty\n").unwrap();
    let v = mcp(&mut ui, "yaml_validate", serde_json::json!({ "path": "svc.yaml" })).unwrap();
    assert_eq!((v["valid"].clone(), v["problems"][0]["line"].clone()), (serde_json::json!(false), serde_json::json!(3)), "{v}");
    let deploy = kernway::data::schemas::kubernetes(&serde_json::json!({ "apiVersion": "apps/v1", "kind": "Deployment" })).unwrap();
    keep(&deploy, serde_json::json!({ "type": "object", "properties": { "spec": { "properties": { "replicas": { "type": "integer", "minimum": 0 } } } } }));
    let svc = kernway::data::schemas::kubernetes(&serde_json::json!({ "apiVersion": "v1", "kind": "Service" })).unwrap();
    keep(&svc, serde_json::json!({ "type": "object", "required": ["spec"] }));
    std::fs::write(proj.join("k8s.yaml"), "apiVersion: v1\nkind: Service\nspec: {}\n---\napiVersion: apps/v1\nkind: Deployment\nspec:\n  replicas: -1\n").unwrap();
    ui.harness.state_mut().open_file_for_test(&proj.join("k8s.yaml"));
    ui.wait("k8s schema error", |a| a.problems_for_test().iter().any(|p| p.2.contains("Schema")));
    let probs = ui.harness.state().problems_for_test();
    assert_eq!(probs.len(), 1, "only the Deployment is wrong: {probs:?}");
    assert_eq!(probs[0].0, 7, "on replicas, in the second document: {probs:?}");
}

impl Ui {
    /// Click the × of the tab titled `title` (a real click).
    fn close_tab_click(&mut self, title: &str) {
        self.frames(30);
        let r = self.harness.get(By::new().role(egui::accesskit::Role::Tab).label(title)).rect();
        let at = egui::pos2(r.max.x - 16.0, r.center().y);
        self.harness.event(egui::Event::PointerMoved(at));
        self.frames(2);
        self.harness.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() });
        self.harness.step();
        self.harness.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() });
        self.frames(4);
    }

    fn tab_titles(&self) -> Vec<String> {
        self.harness.query_all(By::new().role(egui::accesskit::Role::Tab)).map(|n| format!("{n:?}")).collect()
    }
}

/// Closing tabs with their ×, every kind of tab, in every order: the app goes on.
#[test]
fn closing_tabs_with_the_close_button_never_quits() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("close-tabs");
    let proj = ui.home.join("shop");
    std::fs::create_dir_all(&proj).unwrap();
    for f in ["a.rs", "b.http", "c.xml", "d.sql"] {
        std::fs::write(proj.join(f), "x\n").unwrap();
    }
    ui.harness.state_mut().open_folder_for_test(proj.clone());
    for f in ["a.rs", "b.http", "c.xml", "d.sql"] {
        ui.harness.state_mut().open_file_for_test(&proj.join(f));
        ui.frames(3);
    }
    // A request form tab, a Local History tab.
    ui.click("HTTP — requests (.http files and forms), load tests");
    // Local History answers once its first scan of the project is done
    // (slower while other tests run): its tab must be there before closing.
    ui.wait("first scan", |a| a.history_idle());
    let rx = ui.harness.state_mut().mcp_call_for_test("local_history", serde_json::json!({ "path": proj.join("a.rs"), "show": true }));
    ui.wait("the Local History tab", |_| rx.try_recv().is_ok());
    ui.frames(10);
    let titles = ui.tab_titles();
    eprintln!("tabs: {titles:#?}");
    // Close a tab that is not the active one, then the active one, then the rest.
    for t in ["b.http", "c.xml"] {
        ui.close_tab_click(t);
        assert!(!ui.sent(&ViewportCommand::Close), "closing {t} asked to quit");
    }
    loop {
        let Some(first) = ui.tab_titles().first().and_then(|d| d.split("label: \"").nth(1)).and_then(|r| r.split('"').next()).map(str::to_string) else { break };
        ui.close_tab_click(&first);
        assert!(!ui.sent(&ViewportCommand::Close), "closing {first} asked to quit");
    }
    ui.frames(10);
    assert!(ui.has("Kernway Studio") || ui.harness.query_all(By::new().role(egui::accesskit::Role::Tab)).next().is_none(), "left: {:#?}", ui.tab_titles());
}

/// A quick session's folder starts empty: the Project tree says what it is
/// and offers New File… / Open Folder… / Save Quick Session… instead of
/// showing a bare folder.
#[test]
fn an_empty_quick_session_folder_says_what_it_is() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("empty-quick");
    // HTTP with nothing open starts a quick session.
    ui.click("HTTP — requests (.http files and forms), load tests");
    ui.click("Project");
    ui.frames(3);
    assert!(ui.has("A quick session: a new, empty folder"), "the hint");
    assert!(ui.has("Save Quick Session…") && ui.has("Open Folder…"));
    ui.click("New File…");
    let name = ui.harness.get(By::new().role(egui::accesskit::Role::TextInput).value(""));
    name.focus();
    name.type_text("notes.md");
    ui.frames(2);
    ui.button("Create");
    ui.frames(4);
    assert!(ui.harness.query(By::new().role(egui::accesskit::Role::TreeItem).label("notes.md")).is_some(), "the new file in the tree");
    assert!(!ui.has("A quick session: a new, empty folder"), "no hint once it holds something");
}

/// Started without a folder, kernway reopens the last saved project — never a
/// quick session (an unsaved quick session is gone once left).
#[test]
fn the_last_saved_project_reopens_and_a_quick_session_does_not() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    // A saved project was open last time.
    let proj = {
        let ui = Ui::start("reopen");
        let proj = ui.home.join("shop");
        std::fs::create_dir_all(&proj).unwrap();
        std::fs::write(proj.join("a.rs"), "x\n").unwrap();
        let home = ui.home.clone();
        std::mem::forget(ui); // keep its home: the next start reads its settings
        std::fs::create_dir_all(home.join("Library/Application Support/kernway")).unwrap();
        let cfg = kernway::settings::config_dir().unwrap();
        std::fs::create_dir_all(&cfg).unwrap();
        std::fs::write(cfg.join("settings.txt"), format!("last_project={}\n", proj.display())).unwrap();
        proj
    };
    let harness = Harness::builder().with_size(egui::vec2(1280.0, 800.0)).allow_missing_glyphs().build_eframe(|cc| App::new(cc, vec![]));
    let mut ui = Ui { harness, home: proj.parent().unwrap().to_path_buf() };
    ui.frames(4);
    assert_eq!(ui.harness.state().project_root_for_test(), Some(proj.canonicalize().unwrap()), "the last project reopened");
    // A quick session is never remembered.
    let scratch = kernway::app::scratch_root_for_test().unwrap().join("quick-test");
    std::fs::create_dir_all(&scratch).unwrap();
    std::fs::write(kernway::settings::config_dir().unwrap().join("settings.txt"), format!("last_project={}\n", scratch.display())).unwrap();
    let harness = Harness::builder().with_size(egui::vec2(1280.0, 800.0)).allow_missing_glyphs().build_eframe(|cc| App::new(cc, vec![]));
    let mut ui2 = Ui { harness, home: ui.home.join("unused") };
    ui2.frames(4);
    assert_eq!(ui2.harness.state().project_root_for_test(), None, "no quick session reopened");
}

/// Purpose: one folder, one window. A window says which folder it opens before
/// it looks through it: an MCP call that came meanwhile found no window with
/// that folder and none starting, and opened a second one.
/// Input: kernway started on a project whose Compose file is slow to read (a
/// fake docker, which notes what the window's file says at that moment);
/// started with no folder (the last project); then another folder opened in
/// the running window.
/// Expected: each time the window's file names the folder being opened.
#[cfg(unix)]
#[test]
fn a_window_says_its_folder_before_it_scans_it() {
    use std::os::unix::fs::PermissionsExt;
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let ui = Ui::start("one-window");
    let home = ui.home.canonicalize().unwrap();
    std::mem::forget(ui); // keep its home
    let cfg = kernway::settings::config_dir().unwrap();
    let make = |name: &str| {
        let p = home.join(name);
        std::fs::create_dir_all(&p).unwrap();
        std::fs::write(p.join("docker-compose.yml"), "services: {}\n").unwrap();
        p
    };
    let (shop, news, blog) = (make("shop"), make("news"), make("blog"));
    let (fake, seen) = (home.join("fake-docker"), home.join("seen"));
    // One line a call: the Compose file ($3), then the window's file as it is.
    std::fs::write(&fake, format!("#!/bin/sh\necho \"$3 $(cat '{}/windows/'*.json)\" >> '{}'\necho '{{\"services\":{{}}}}'\n", cfg.display(), seen.display())).unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    // SAFETY: tests holding ENV are the only ones touching the environment.
    unsafe { std::env::set_var("KERNWAY_DOCKER", &fake) };
    // The first call about a project is its scan (docker is asked again later, once it is open).
    let said = |p: &PathBuf| {
        let t = std::fs::read_to_string(&seen).unwrap_or_default();
        let line = t.lines().find_map(|l| l.strip_prefix(&format!("{}/docker-compose.yml ", p.display()))).unwrap_or_else(|| panic!("{} was not scanned: {t}", p.display()));
        serde_json::from_str::<serde_json::Value>(line).unwrap()["root"].clone()
    };
    let start = |args: Vec<String>| Harness::builder().with_size(egui::vec2(1280.0, 800.0)).allow_missing_glyphs().build_eframe(move |cc| App::new(cc, args));
    drop(start(vec![shop.display().to_string()]));
    std::fs::write(cfg.join("settings.txt"), format!("last_project={}\n", news.display())).unwrap();
    let mut h = start(vec![]);
    h.state_mut().open_folder_for_test(blog.clone());
    assert_eq!([said(&shop), said(&news), said(&blog)], [serde_json::json!(shop), serde_json::json!(news), serde_json::json!(blog)], "started on a folder; the last project; another folder in the same window");
    drop(h);
    // Started on a file: the last project is not opened, so the window's file
    // must not say it is (calls about it went to a window without it).
    let note = home.join("note.txt");
    std::fs::write(&note, "x\n").unwrap();
    let h = start(vec!["--bp".into(), format!("{}:1", note.display())]);
    let mine = std::fs::read_to_string(cfg.join(format!("windows/{}.json", std::process::id()))).unwrap();
    let root = serde_json::from_str::<serde_json::Value>(&mine).unwrap()["root"].clone();
    assert_eq!((h.state().project_root_for_test(), root), (None, serde_json::Value::Null), "a window without a project says so");
}

/// The Project window's header, like IntelliJ's: + ▾ New File or Directory…
/// (also ⌘N in the tree) creates in the selected folder.
#[test]
fn the_project_header_has_new_file_or_directory() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("project-new");
    let proj = ui.home.join("shop");
    std::fs::create_dir_all(proj.join("src")).unwrap();
    std::fs::write(proj.join("src/a.rs"), "x\n").unwrap();
    ui.harness.state_mut().open_folder_for_test(proj.clone());
    ui.frames(3);
    // Select src in the tree (a real click), then + ▾ ▸ File….
    let src = ui.harness.get(By::new().role(egui::accesskit::Role::TreeItem).label("src")).rect().center();
    ui.pointer(src, egui::PointerButton::Primary);
    let plus = ui.harness.get(By::new().role(egui::accesskit::Role::Button).label_contains("New File or Directory")).rect().center();
    ui.pointer(plus, egui::PointerButton::Primary);
    assert!(ui.has("File…") && ui.has("Directory…"), "the New menu");
    ui.click("File…");
    assert!(ui.has("In src"), "in the selected folder, named from the project");
    let name = ui.harness.get(By::new().role(egui::accesskit::Role::TextInput).value(""));
    name.focus();
    name.type_text("b.rs");
    ui.frames(2);
    ui.button("Create");
    assert!(proj.join("src/b.rs").exists(), "created in src");
    // Clicked in the tree, ⌘N opens the same menu.
    let a = ui.harness.get(By::new().role(egui::accesskit::Role::TreeItem).label("a.rs")).rect().center();
    ui.pointer(a, egui::PointerButton::Primary);
    let (m, k) = new_key();
    ui.harness.key_press_modifiers(m, k);
    ui.frames(3);
    assert!(ui.has("Directory…"), "⌘N in the tree: the New menu");
}

/// Clicking Git on a project inside a git repository (the samples are in
/// kernway studio's own): the app goes on.
#[test]
fn clicking_git_on_a_project_in_a_repository() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("git-click");
    let proj = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("samples/microshop");
    ui.harness.state_mut().open_folder_for_test(proj.clone());
    ui.harness.state_mut().open_file_for_test(&proj.join("requests.http"));
    ui.frames(5);
    let at = ui.harness.get(By::new().label("Git — history, annotate, worktrees")).rect().center();
    ui.pointer(at, egui::PointerButton::Primary);
    for _ in 0..100 {
        ui.frames(2);
        std::thread::sleep(std::time::Duration::from_millis(30));
    }
    let at = ui.harness.get(By::new().label("Git — history, annotate, worktrees")).rect().center();
    ui.pointer(at, egui::PointerButton::Primary);
    ui.frames(20);
}

/// Finder ▸ Open With ▸ kernway studio (or a drop on the Dock icon): a file
/// opens in a tab, a folder as the project.
#[cfg(target_os = "macos")]
#[test]
fn files_and_folders_opened_from_finder() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("finder-open");
    let dir = ui.home.join("shop");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("admin-groups.xml"), "<groups/>\n").unwrap();
    kernway::macos_open::push_for_test(vec![dir.join("admin-groups.xml")]);
    ui.frames(4);
    assert_eq!(ui.harness.state().active_title_for_test(), "admin-groups.xml", "the file in a tab");
    kernway::macos_open::push_for_test(vec![dir.clone()]);
    ui.frames(4);
    assert_eq!(ui.harness.state().project_root_for_test(), Some(dir.canonicalize().unwrap()), "the folder as the project");
}

/// Right-click ▸ Reformat Code (and ⌥⌘L): XML and JSON indented in place,
/// one undo step, values untouched.
#[test]
fn reformat_code_from_the_editor_menu() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("reformat");
    let dir = ui.home.join("shop");
    std::fs::create_dir_all(&dir).unwrap();
    let one_line = r#"<?xml version="1.0" encoding="UTF-8"?><rows screen="function-groups"><row><groupId>BILLING_VIEW</groupId><title>Billing &amp; view</title></row></rows>"#;
    std::fs::write(dir.join("admin-groups.xml"), one_line).unwrap();
    std::fs::write(dir.join("a.json"), r#"{"id":12345678901234567890.125,"tags":["a"]}"#).unwrap();
    ui.harness.state_mut().open_folder_for_test(dir.clone());
    ui.harness.state_mut().open_file_for_test(&dir.join("admin-groups.xml"));
    ui.frames(3);
    ui.click_text_area(egui::PointerButton::Secondary);
    ui.click_contains("Reformat Code");
    ui.wait_reformat();
    let text = ui.harness.state().active_text_for_test();
    assert_eq!(
        text,
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<rows screen=\"function-groups\">\n    <row>\n        <groupId>BILLING_VIEW</groupId>\n        <title>Billing &amp; view</title>\n    </row>\n</rows>\n"
    );
    assert!(ui.harness.state().active_dirty_for_test(), "an edit (saved like any other)");
    ui.frames(2);
    ui.harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Z);
    ui.frames(2);
    assert_eq!(ui.harness.state().active_text_for_test(), one_line, "one undo step");
    // JSON with ⌥⌘L.
    ui.harness.state_mut().open_file_for_test(&dir.join("a.json"));
    ui.frames(3);
    ui.click_text_area(egui::PointerButton::Primary);
    ui.harness.key_press_modifiers(egui::Modifiers::COMMAND | egui::Modifiers::ALT, egui::Key::L);
    ui.wait_reformat();
    assert_eq!(ui.harness.state().active_text_for_test(), "{\n  \"id\": 12345678901234567890.125,\n  \"tags\": [\n    \"a\"\n  ]\n}\n");
}

/// Reformat Code is there for every language: kernway's own SQL, the
/// language's command-line formatter (rustfmt, ruff) and the language server
/// (`textDocument/formatting`, here the fake server as Groovy's).
#[test]
fn reformat_code_for_every_language() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("reformat-all");
    let dir = ui.home.join("shop");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("q.sql"), "select o.id, c.name from orders o join customers c on c.id = o.customer_id where o.total > 10 and c.active = 1;\n").unwrap();
    std::fs::write(dir.join("Build.groovy"), "class Build {\ndef run() {\nprintln 'x'\n}\n}\n").unwrap();
    std::fs::write(dir.join("Cargo.toml"), "[package]\nname = \"shop\"\nedition = \"2024\"\n").unwrap();
    std::fs::write(dir.join("main.rs"), "fn  main( ){ if let Some(x)=f() && x>1 {g( x );} }\n").unwrap();
    std::fs::write(dir.join("app.py"), "def f( a,b ):\n  return {'a':a,'b':b}\n").unwrap();
    let fake = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fake_lsp.py");
    // SAFETY: tests holding ENV are the only ones touching the environment.
    unsafe { std::env::set_var("KERNWAY_LSP_GROOVY_LANGUAGE_SERVER", &fake) };
    ui.harness.state_mut().open_folder_for_test(dir.clone());
    let reformat = |ui: &mut Ui, file: &str| {
        ui.harness.state_mut().open_file_for_test(&dir.join(file));
        ui.frames(3);
        ui.click_text_area(egui::PointerButton::Secondary);
        ui.click_contains("Reformat Code");
        for _ in a_minute() {
            if !ui.harness.state().reformat_busy_for_test() {
                break;
            }
            ui.frames(1);
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        ui.frames(2);
        ui.harness.state().active_text_for_test()
    };
    // SQL: kernway's own.
    assert_eq!(
        reformat(&mut ui, "q.sql"),
        "select o.id,\n       c.name\nfrom orders o\njoin customers c on c.id = o.customer_id\nwhere o.total > 10\n    and c.active = 1;\n"
    );
    // The language server.
    assert_eq!(reformat(&mut ui, "Build.groovy"), "class Build {\n    def run() {\n        println 'x'\n    }\n}\n", "{}", ui.harness.state().status_for_test());
    // ⌘Z: one step back.
    ui.harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Z);
    ui.frames(2);
    assert_eq!(ui.harness.state().active_text_for_test(), "class Build {\ndef run() {\nprintln 'x'\n}\n}\n");
    unsafe { std::env::remove_var("KERNWAY_LSP_GROOVY_LANGUAGE_SERVER") };
    // Command-line formatters, where this machine has them.
    let has = |t: &str| std::process::Command::new(t).arg("--version").output().is_ok_and(|o| o.status.success());
    if has("rustfmt") {
        // edition 2024 (let chains) from the crate's Cargo.toml.
        assert_eq!(reformat(&mut ui, "main.rs"), "fn main() {\n    if let Some(x) = f()\n        && x > 1\n    {\n        g(x);\n    }\n}\n", "{}", ui.harness.state().status_for_test());
    }
    if has("ruff") {
        assert_eq!(reformat(&mut ui, "app.py"), "def f(a, b):\n    return {\"a\": a, \"b\": b}\n", "{}", ui.harness.state().status_for_test());
    }
}

/// Live (`KERNWAY_LSP_LIVE=1`): unformatted files of every language, each
/// right-clicked ▸ Reformat Code with the real language servers in kernway's
/// tools folder and the formatters installed on this machine. Prints what
/// each one did; fails for a language whose formatter is there but did not
/// format.
#[test]
fn reformat_code_live_every_language() {
    if std::env::var("KERNWAY_LSP_LIVE").is_err() {
        return;
    }
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let real_tools = PathBuf::from(std::env::var("HOME").unwrap()).join("Library/Application Support/kernway/tools");
    let mut ui = Ui::start("reformat-live");
    let cfg = ui.home.join("Library/Application Support/kernway");
    std::fs::create_dir_all(&cfg).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&real_tools, cfg.join("tools")).unwrap();
    let dir = ui.home.join("polyglot");
    let files: &[(&str, &str)] = &[
        ("q.sql", "select id,name from users u left join roles r on r.id=u.role_id where u.active=1 and r.name in (select n from x) order by id;\n"),
        ("a.json", "{\"a\":1,\"b\":[1,2,{\"c\":null}]}"),
        ("a.xml", "<a><b x=\"1\"><c>t</c></b></a>"),
        ("style.css", "a{color:red;margin:0}.b .c{padding:1px}"),
        ("main.rs", "fn  main( ){let x=1;println!(\"{}\",x);}\n"),
        ("app.py", "def f( a,b ):\n  return {'a':a,'b':b}\n"),
        ("src/main/java/shop/Order.java", "package shop;\npublic class Order{\nprivate int id;\npublic int id(){return id;}\n}\n"),
        ("src/main/kotlin/shop/Cart.kt", "package shop\nclass Cart{\nfun total( a:Int,b:Int ):Int{return a+b}\n}\n"),
        ("Pricing.cs", "namespace Shop{\npublic class Pricing{\npublic int Price(int a){return a*2;}\n}\n}\n"),
        ("pricing.go", "package shop\nfunc Price( a int )int{\nreturn a*2}\n"),
        ("Sources/Shop/Pricing.swift", "struct Pricing{\nfunc price(_ a:Int)->Int{\nreturn a*2}\n}\n"),
        ("pricing.c", "int price(int a){\nreturn a*2;}\n"),
        ("web/pricing.ts", "export function price( a:number ):number{\nreturn a*2}\n"),
        ("build.groovy", "class Build{\ndef run(){\nprintln 'x'\n}\n}\n"),
        ("deploy.sh", "if [ -f x ];then\necho y\nfi\n"),
        ("config.yaml", "a:   1\nb:\n    - x\n"),
    ];
    for (f, t) in files {
        let p = dir.join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, t).unwrap();
    }
    std::fs::write(dir.join("Cargo.toml"), "[package]\nname = \"polyglot\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[[bin]]\nname = \"p\"\npath = \"main.rs\"\n").unwrap();
    std::fs::write(dir.join("go.mod"), "module shop\n\ngo 1.21\n").unwrap();
    std::fs::write(dir.join("Package.swift"), "// swift-tools-version:5.7\nimport PackageDescription\nlet package = Package(name: \"Shop\", targets: [.target(name: \"Shop\")])\n").unwrap();
    std::fs::write(dir.join("Shop.csproj"), "<Project Sdk=\"Microsoft.NET.Sdk\"><PropertyGroup><TargetFramework>net8.0</TargetFramework></PropertyGroup></Project>\n").unwrap();
    std::fs::write(dir.join("web/tsconfig.json"), "{}\n").unwrap();
    ui.harness.state_mut().open_folder_for_test(dir.clone());
    ui.frames(4);
    let mut report = vec![];
    let mut failed = vec![];
    let only = std::env::var("KERNWAY_FMT_ONLY").ok();
    for (f, before) in files {
        if only.as_deref().is_some_and(|o| !f.contains(o)) {
            continue;
        }
        ui.harness.state_mut().open_file_for_test(&dir.join(f));
        ui.frames(3);
        ui.click_text_area(egui::PointerButton::Secondary);
        ui.click_contains("Reformat Code");
        let t0 = std::time::Instant::now();
        while ui.harness.state().reformat_busy_for_test() && t0.elapsed() < std::time::Duration::from_secs(240) {
            ui.frames(1);
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        ui.frames(2);
        let after = ui.harness.state().active_text_for_test();
        let status = ui.harness.state().status_for_test();
        let changed = after != *before;
        report.push(format!("── {f}  [{:.1}s]  {status}\n{}", t0.elapsed().as_secs_f32(), if changed { after.clone() } else { "(unchanged)\n".into() }));
        // No formatter on this machine is fine (the status says what to install).
        if !changed && !status.contains("install") {
            failed.push(format!("{f}: {status}"));
        }
        // Back to the original for the next run's sake: ⌘Z.
    }
    eprintln!("\n{}", report.join("\n"));
    assert!(failed.is_empty(), "not formatted: {failed:#?}");
}

/// Typing code key by key (Enter included) indents like IntelliJ: blocks,
/// `{|}` split, the `}` added, closers lined up, braceless `if`, Python `:`
/// and `else:`, shell `then … fi`, XML tags, `/** */`.
#[test]
fn typing_code_indents_every_language() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("typing-indent");
    let dir = ui.home.join("shop");
    std::fs::create_dir_all(&dir).unwrap();
    ui.harness.state_mut().open_folder_for_test(dir.clone());
    // (file, what is typed — \n is the Enter key —, the text afterwards)
    let cases: &[(&str, &str, &str)] = &[
        // `{` + Enter adds the `}` (IntelliJ): it is not typed.
        (
            "Order.java",
            "class Order {\nint max(int a, int b) {\nif (a > b)\nreturn a;\nreturn b;",
            "class Order {\n    int max(int a, int b) {\n        if (a > b)\n            return a;\n        return b;\n    }\n}",
        ),
        ("Doc.java", "/**\nThe id.\n", "/**\n * The id.\n * \n */"),
        // A closer typed first on its line lines up with its opener.
        ("call.kt", "foo(\na,\n)", "foo(\n    a,\n)"),
        ("main.rs", "fn main() {\nlet v = vec![\n1,\n];", "fn main() {\n    let v = vec![\n        1,\n    ];\n}"),
        ("app.py", "def f(a):\nif a:\nreturn 1\nelse:\nreturn 2\n", "def f(a):\n    if a:\n        return 1\n    else:\n        return 2\n    "),
        ("run.sh", "if [ -f x ]; then\necho y\nfi\n", "if [ -f x ]; then\n    echo y\nfi\n"),
        ("a.xml", "<rows>\n<row>\n<id>1</id>\n</row>\n</rows>", "<rows>\n    <row>\n        <id>1</id>\n    </row>\n</rows>"),
        ("a.yaml", "spec:\nname: x", "spec:\n  name: x"),
        ("p.sql", "BEGIN\nx := 1;\nEND;\n", "BEGIN\n    x := 1;\nEND;\n"),
    ];
    for (file, keys, want) in cases {
        std::fs::write(dir.join(file), "").unwrap();
        ui.harness.state_mut().open_file_for_test(&dir.join(file));
        ui.frames(3);
        ui.click_text_area(egui::PointerButton::Primary);
        let t0 = std::time::Instant::now();
        for ch in keys.chars() {
            if ch == '\n' {
                ui.key(egui::Key::Enter);
            } else {
                ui.type_text(&ch.to_string());
            }
        }
        assert_eq!(ui.harness.state().active_text_for_test(), *want, "{file}");
        eprintln!("{file}: {:?}", t0.elapsed());
    }
}

/// Reformat Code on a big file (a 20 MB one-line JSON): the window keeps
/// drawing while it formats (no frame over 250 ms), the result is right
/// and ⌘Z brings the one line back.
#[test]
fn reformat_code_on_a_big_file_keeps_the_window_responsive() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("reformat-big");
    let dir = ui.home.join("shop");
    std::fs::create_dir_all(&dir).unwrap();
    let mut src = String::from("[");
    let mut i = 0;
    while src.len() < 20 << 20 {
        if i > 0 {
            src.push(',');
        }
        src.push_str(&format!(r#"{{"id":{i},"name":"khách {i}","tags":["a"]}}"#));
        i += 1;
    }
    src.push(']');
    std::fs::write(dir.join("big.json"), &src).unwrap();
    ui.harness.state_mut().open_folder_for_test(dir.clone());
    ui.harness.state_mut().open_file_for_test(&dir.join("big.json"));
    ui.frames(3);
    ui.click_text_area(egui::PointerButton::Secondary);
    let started = std::time::Instant::now();
    ui.click_contains("Reformat Code");
    let mut slowest = std::time::Duration::ZERO;
    while ui.harness.state().reformat_busy_for_test() && started.elapsed() < std::time::Duration::from_secs(120) {
        let f = std::time::Instant::now();
        ui.frames(1);
        slowest = slowest.max(f.elapsed());
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let f = std::time::Instant::now();
    ui.frames(2);
    let applying = f.elapsed();
    eprintln!("formatted in {:?}; slowest frame while formatting {slowest:?}; applying {applying:?}", started.elapsed());
    let text = ui.harness.state().active_text_for_test();
    assert!(text.starts_with("[\n  {\n    \"id\": 0,\n    \"name\": \"khách 0\","), "{}", &text[..200.min(text.len())]);
    assert_eq!(text.lines().count(), i * 7 + 2);
    assert!(slowest < std::time::Duration::from_millis(250), "the window froze for {slowest:?}");
    ui.harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Z);
    ui.frames(2);
    assert!(ui.harness.state().active_text_for_test() == src, "one undo step");
}

/// A shell script: the Simulate… button, its dialog, a session that stops
/// at the first line, read-only commands that run, writes that are only
/// previewed (the files stay), and what happened shown by each line.
#[test]
fn shell_script_simulation_never_changes_anything() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("shell-sim");
    let dir = ui.home.join("shop");
    std::fs::create_dir_all(dir.join("releases/old")).unwrap();
    std::fs::write(dir.join("releases/old/x.txt"), "keep me").unwrap();
    std::fs::write(dir.join("app.jar"), "jar").unwrap();
    let script = "#!/bin/bash\nset -e\nAPP=shop\nif [ -d releases ]; then\n  ls releases\nfi\nrm -rf releases/old\ncp app.jar releases/\nsystemctl restart $APP\necho done\n";
    std::fs::write(dir.join("deploy.sh"), script).unwrap();
    ui.harness.state_mut().open_folder_for_test(dir.clone());
    ui.harness.state_mut().open_file_for_test(&dir.join("deploy.sh"));
    ui.frames(4);
    assert!(ui.has("Simulate…"), "the toolbar");
    ui.click("Simulate…");
    ui.frames(3);
    assert!(ui.has("Simulate deploy.sh"), "dialog");
    assert!(ui.harness.query_all(By::new().role(egui::accesskit::Role::ComboBox).value("This computer")).next().is_some(), "the target: this computer");
    ui.click("Simulate");
    ui.frames(3);
    // (0-based: line 2, `set -e`)
    ui.wait("stopped at the first line", |a| a.debug_exec_for_test().is_some_and(|(_, l)| l == 1));
    let (m, k) = resume_key();
    ui.harness.key_press_modifiers(m, k);
    ui.wait("finished", |a| a.debug_events_for_test().1.iter().filter(|e| e["kind"] == "cmd-write").count() == 3 && a.debug_exec_for_test().is_none());
    let (_, events) = ui.harness.state_mut().debug_events_for_test();
    let writes: Vec<&str> = events.iter().filter(|e| e["kind"] == "cmd-write").filter_map(|e| e["fields"]["effect"].as_str()).collect();
    assert_eq!(writes, ["delete releases/old", "copy app.jar → releases/", "systemctl restart shop"]);
    assert!(events.iter().any(|e| e["kind"] == "cmd-run" && e["fields"]["command"] == "ls releases"), "a read-only command ran");
    // Nothing was changed for real.
    assert_eq!(std::fs::read_to_string(dir.join("releases/old/x.txt")).unwrap(), "keep me");
    assert!(!dir.join("releases/app.jar").exists());
    // Each line says what happened.
    ui.frames(2);
    let hints = ui.harness.state_mut().shell_hints_for_test();
    assert!(hints.contains(&(4, "ArrowLeft ran · exit 0: old".to_string())), "{hints:?}");
    assert!(hints.contains(&(6, "ArrowRight would delete releases/old (not run)".to_string())), "{hints:?}");
    assert!(hints.contains(&(8, "ArrowRight would systemctl restart shop (not run)".to_string())), "{hints:?}");
    // Agents see the same by line (1-based there).
    let st = mcp(&mut ui, "shell_state", serde_json::json!({})).unwrap();
    let lines = st["lines"].as_object().and_then(|m| m.iter().find(|(k, _)| k.ends_with("deploy.sh"))).and_then(|(_, v)| v.as_array().cloned()).unwrap_or_default();
    assert!(lines.iter().any(|l| l["line"] == 7 && l["text"] == "would delete releases/old (not run)"), "{st}");
    // The editor's right-click menu: Simulate Script… opens the dialog.
    ui.click_text_area(egui::PointerButton::Secondary);
    ui.frames(3);
    ui.click_part("Simulate Script…");
    ui.frames(3);
    assert!(ui.has("Simulate deploy.sh"), "dialog from the right-click menu");
    assert_eq!(mcp(&mut ui, "shell_state", serde_json::json!({})).unwrap()["dialog"]["target"], "local");
}

/// Find in Files (⇧⌘F) and Replace in Files (⇧⌘R), by the keys: results as
/// you type (build folders, .gitignore'd and binary files skipped; an edited
/// open file searched as it is in the editor), ↓ and Enter open the match;
/// Replace All with a regex group asks first, then changes the open file in
/// the editor and the others on disk.
#[test]
fn find_and_replace_in_files() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("find-files");
    let dir = ui.home.join("shop");
    for (p, t) in [
        ("src/Order.java", "class Order {\n  int getTotal() { return total; }\n}\n"),
        ("src/Cart.java", "class Cart {\n  // the total of the cart\n  int getTotal() { return 0; }\n}\n"),
        ("src/notes.txt", "nothing here\n"),
        ("target/Order.class.txt", "getTotal"),
        ("logs/app.log", "getTotal"),
    ] {
        let f = dir.join(p);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(f, t).unwrap();
    }
    std::fs::write(dir.join(".gitignore"), "logs/\n").unwrap();
    ui.harness.state_mut().open_folder_for_test(dir.clone());
    ui.frames(3);
    let cmd = egui::Modifiers::COMMAND;
    ui.harness.key_press_modifiers(cmd | egui::Modifiers::SHIFT, egui::Key::F);
    ui.frames(3);
    assert!(ui.has("Find in Files"), "the dialog");
    ui.type_text("getTotal");
    ui.wait("results", |a| { let (busy, r) = a.find_files_results_for_test(); !busy && r.len() == 2 });
    let (_, rows) = ui.harness.state().find_files_results_for_test();
    assert_eq!(rows, ["src/Cart.java:3 int getTotal() { return 0; }", "src/Order.java:2 int getTotal() { return total; }"]);
    assert!(ui.has("2 lines in 2 files"), "the count");
    // ↓ Enter: Order.java at the match.
    ui.key(egui::Key::ArrowDown);
    ui.key(egui::Key::Enter);
    ui.frames(3);
    assert!(ui.harness.state().active_file_for_test().is_some_and(|p| p.ends_with("Order.java")), "opened");
    assert_eq!(ui.harness.state().cursor_for_test(), Some((1, 6)), "at the match");
    assert!(!ui.has("Find in Files"), "closed");
    // An edit in the open file, not saved: searched as it is in the editor.
    ui.harness.state_mut().set_cursor_for_test(0);
    ui.type_text("// getTotal moved");
    ui.key(egui::Key::Enter);
    // Replace in Files, regex with a group: getTotal() → total().
    ui.harness.key_press_modifiers(cmd | egui::Modifiers::SHIFT, egui::Key::R);
    ui.frames(3);
    assert!(ui.has("Replace in Files"));
    // The last query is selected: typing replaces it.
    ui.type_text(r"get(\w+)\(\)");
    ui.harness.key_press_modifiers(egui::Modifiers::ALT, egui::Key::X);
    ui.harness.key_press_modifiers(egui::Modifiers::ALT, egui::Key::C);
    ui.wait("regex results", |a| { let (busy, r) = a.find_files_results_for_test(); !busy && r.len() == 2 });
    let (_, rows) = ui.harness.state().find_files_results_for_test();
    assert!(rows.iter().all(|r| r.contains("getTotal()")), "the comment without () is not a match: {rows:?}");
    // The replacement: the empty field under the query (the mask field comes after it).
    ui.harness.query_all(By::new().role(egui::accesskit::Role::TextInput).value("")).next().expect("replace field").focus();
    ui.type_text("${1}Of()");
    ui.button("Replace All");
    ui.frames(3);
    assert!(ui.has("Replace 2 occurrences in 2 files"), "asked first");
    ui.button("Replace");
    ui.frames(4);
    // Cart.java (not open): on disk. Order.java (open, edited): in the editor, not on disk yet.
    assert_eq!(std::fs::read_to_string(dir.join("src/Cart.java")).unwrap(), "class Cart {\n  // the total of the cart\n  int TotalOf() { return 0; }\n}\n");
    assert!(ui.harness.state().active_text_for_test().contains("int TotalOf() { return total; }"), "{}", ui.harness.state().active_text_for_test());
    assert!(ui.harness.state().active_text_for_test().starts_with("// getTotal moved\n"), "the edit stays: {:?}", ui.harness.state().active_text_for_test());
    assert_eq!(std::fs::read_to_string(dir.join("logs/app.log")).unwrap(), "getTotal", "ignored files untouched");
    assert!(ui.harness.state().status_for_test().starts_with("Replaced 2 occurrences in 2 files"), "{}", ui.harness.state().status_for_test());
}

/// Search Everywhere and its tabs, by IntelliJ's keys: Go to Symbol (from
/// the language server), Go to File with fuzzy letters, Recent Files (⌘E
/// Enter goes back), ⇧⇧, and Find Action running an action.
#[test]
fn go_to_file_symbol_action_and_recent_files() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("goto");
    let root = code_nav(&mut ui);
    let mac = cfg!(target_os = "macos");
    let cmd = egui::Modifiers::COMMAND;
    let (alt, shift) = (egui::Modifiers::ALT, egui::Modifiers::SHIFT);
    ui.harness.state_mut().open_file_for_test(&root.join("src/lib.rs"));
    ui.frames(3);
    // Go to Symbol (⌥⌘O / Ctrl+Alt+Shift+N): "lintot" → line_total in pricing.rs.
    if mac { ui.harness.key_press_modifiers(cmd | alt, egui::Key::O) } else { ui.harness.key_press_modifiers(cmd | alt | shift, egui::Key::N) }
    ui.frames(2);
    ui.type_text("lintot");
    ui.wait("the symbol", |a| a.goto_items_for_test().1.first().is_some_and(|s| s == "line_total src/pricing.rs"));
    ui.key(egui::Key::Enter);
    ui.frames(3);
    assert!(ui.harness.state().active_file_for_test().is_some_and(|p| p.ends_with("pricing.rs")));
    let line = std::fs::read_to_string(root.join("src/pricing.rs")).unwrap().lines().position(|l| l.contains("fn line_total")).unwrap();
    assert_eq!(ui.harness.state().cursor_for_test().map(|c| c.0), Some(line), "at the declaration");
    // Go to File (⇧⌘O / Ctrl+Shift+N): fuzzy letters, then Esc.
    if mac { ui.harness.key_press_modifiers(cmd | shift, egui::Key::O) } else { ui.harness.key_press_modifiers(cmd | shift, egui::Key::N) }
    ui.frames(2);
    ui.type_text("crgo");
    ui.wait("files", |a| a.goto_items_for_test().1.first().is_some_and(|s| s == "Cargo.toml"));
    ui.key(egui::Key::Escape);
    assert!(!ui.harness.state().goto_items_for_test().0, "closed");
    // Recent Files (⌘E / Ctrl+E): the previous file is selected; Enter goes back.
    ui.harness.key_press_modifiers(cmd, egui::Key::E);
    ui.frames(2);
    assert_eq!(ui.harness.state().goto_items_for_test().1, ["src/pricing.rs", "src/lib.rs"], "most recent first");
    ui.key(egui::Key::Enter);
    ui.frames(2);
    assert!(ui.harness.state().active_file_for_test().is_some_and(|p| p.ends_with("lib.rs")), "back to lib.rs");
    // ⇧⇧: Search Everywhere, here finding an action.
    for _ in 0..2 {
        ui.harness.event(egui::Event::ModifiersChanged(shift));
        ui.frames(1);
        ui.harness.event(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
        ui.frames(1);
    }
    assert!(ui.harness.state().goto_items_for_test().0, "⇧⇧ opened Search Everywhere");
    ui.type_text("reformat");
    ui.frames(2);
    assert!(ui.harness.state().goto_items_for_test().1.iter().any(|s| s == "Reformat Code"), "{:?}", ui.harness.state().goto_items_for_test().1);
    ui.key(egui::Key::Escape);
    // All: each kind under its title (IntelliJ) — Line is a class, line_total a symbol.
    for _ in 0..2 {
        ui.harness.event(egui::Event::ModifiersChanged(shift));
        ui.frames(1);
        ui.harness.event(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
        ui.frames(1);
    }
    ui.type_text("line");
    ui.wait("groups", |a| { let v = a.goto_items_for_test().1; v.contains(&"# Classes".to_string()) && v.contains(&"# Symbols".to_string()) });
    let v = ui.harness.state().goto_items_for_test().1;
    let at = |x: &str| v.iter().position(|s| s == x).unwrap_or_else(|| panic!("{x} in {v:?}"));
    assert!(at("# Classes") < at("Line src/pricing.rs") && at("Line src/pricing.rs") < at("# Symbols") && at("# Symbols") < at("line_total src/pricing.rs"), "{v:?}");
    // Tab Tab… : Text (the project's files' text).
    for _ in 0..5 {
        ui.key(egui::Key::Tab);
    }
    assert_eq!(ui.harness.state().goto_tab_for_test(), "Text");
    ui.wait("text", |a| a.goto_items_for_test().1.iter().any(|s| s.starts_with("src/pricing.rs:") && s.contains("line_total")));
    ui.key(egui::Key::Escape);
    // Go to Class (⌘O / Ctrl+N): only the types.
    if mac { ui.harness.key_press_modifiers(cmd, egui::Key::O) } else { ui.harness.key_press_modifiers(cmd, egui::Key::N) }
    ui.frames(2);
    assert_eq!(ui.harness.state().goto_tab_for_test(), "Classes");
    ui.type_text("pr");
    ui.wait("classes", |a| a.goto_items_for_test().1.first().is_some_and(|s| s == "Priced src/pricing.rs"));
    assert!(!ui.harness.state().goto_items_for_test().1.iter().any(|s| s.starts_with("price_of")), "no functions");
    ui.key(egui::Key::Escape);
    // Find Action (⇧⌘A / Ctrl+Shift+A) runs it: Find in Files opens.
    ui.harness.key_press_modifiers(cmd | shift, egui::Key::A);
    ui.frames(2);
    ui.type_text("find in files");
    ui.frames(2);
    assert_eq!(ui.harness.state().goto_items_for_test().1.first().map(String::as_str), Some("Find in Files…"));
    ui.key(egui::Key::Enter);
    ui.frames(3);
    assert!(ui.has("Find in Files"), "the action ran");
}

/// Find (⌘F) and Replace (⌘R) in the file, IntelliJ's bar: every match
/// highlighted, "1/4", Enter / ⌘G / ⇧⌘G (F3 / ⇧F3), Words (⌥W), Replace and
/// Replace All.
#[test]
fn find_and_replace_in_the_file() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("find-bar");
    let dir = ui.home.join("p");
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join("calc.txt");
    std::fs::write(&f, "let total = 1;\nlet subtotal = total + 2;\nprint(total);\n").unwrap();
    ui.harness.state_mut().open_folder_for_test(dir.clone());
    ui.harness.state_mut().open_file_for_test(&f);
    ui.frames(3);
    let cmd = egui::Modifiers::COMMAND;
    let mac = cfg!(target_os = "macos");
    let (next, prev) = if mac { ((cmd, egui::Key::G), (cmd | egui::Modifiers::SHIFT, egui::Key::G)) } else { ((egui::Modifiers::NONE, egui::Key::F3), (egui::Modifiers::SHIFT, egui::Key::F3)) };
    ui.harness.key_press_modifiers(cmd, egui::Key::F);
    ui.frames(2);
    ui.type_text("total");
    ui.frames(2);
    assert_eq!(ui.harness.state().find_bar_for_test(), ("4 results".to_string(), 4), "every match highlighted (subtotal too)");
    ui.key(egui::Key::Enter);
    assert_eq!(ui.harness.state().find_bar_for_test().0, "1/4");
    assert_eq!(ui.harness.state().cursor_for_test(), Some((0, 9)), "the match selected");
    ui.harness.key_press_modifiers(next.0, next.1);
    ui.frames(2);
    assert_eq!(ui.harness.state().find_bar_for_test().0, "2/4");
    ui.harness.key_press_modifiers(prev.0, prev.1);
    ui.frames(2);
    assert_eq!(ui.harness.state().find_bar_for_test().0, "1/4");
    // Words: not inside "subtotal".
    ui.harness.key_press_modifiers(egui::Modifiers::ALT, egui::Key::W);
    ui.frames(2);
    assert_eq!(ui.harness.state().find_bar_for_test().1, 3);
    // Replace (⌘R): the current match, then the next is selected; then all the others.
    ui.harness.key_press_modifiers(cmd, egui::Key::R);
    ui.frames(2);
    ui.harness.query_all(By::new().role(egui::accesskit::Role::TextInput).value("")).next().expect("replace field").focus();
    ui.type_text("sum");
    ui.button("Replace");
    ui.frames(2);
    assert!(ui.harness.state().active_text_for_test().starts_with("let sum = 1;"), "{}", ui.harness.state().active_text_for_test());
    assert_eq!(ui.harness.state().find_bar_for_test().0, "1/2");
    ui.button("Replace All");
    ui.frames(2);
    assert_eq!(ui.harness.state().active_text_for_test(), "let sum = 1;\nlet subtotal = sum + 2;\nprint(sum);\n");
    assert_eq!(ui.harness.state().status_for_test(), "Replaced 2 occurrences");
}

/// Live templates, postfix completion, Surround With and Insert Live
/// Template, by the keys alone (IntelliJ): `fori` Tab, typing in a variable
/// changes its mirrors, Tab to the next one and out; `expr.var` Tab; ⌥⌘T
/// with a number; ⌘J then Enter.
#[test]
fn templates_by_the_keyboard() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("templates");
    let dir = ui.home.join("shop");
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join("Order.java");
    std::fs::write(&f, "class Order {\n    void f() {\n        \n    }\n}\n").unwrap();
    ui.harness.state_mut().open_folder_for_test(dir.clone());
    ui.harness.state_mut().open_file_for_test(&f);
    ui.frames(3);
    ui.harness.state_mut().caret_at_for_test(2, 8);
    ui.frames(1);
    let text = |ui: &Ui| ui.harness.state().active_text_for_test();
    // fori + Tab: the loop, `i` selected.
    ui.type_text("fori");
    ui.key(egui::Key::Tab);
    assert!(text(&ui).contains("        for (int i = 0; i < n; i++) {\n            \n        }"), "{}", text(&ui));
    // Typing in `i` changes its mirrors.
    ui.type_text("k");
    assert!(text(&ui).contains("for (int k = 0; k < n; k++) {"), "{}", text(&ui));
    // Tab: `n`; then Tab: into the body, done.
    ui.key(egui::Key::Tab);
    ui.type_text("10");
    ui.key(egui::Key::Tab);
    assert!(text(&ui).contains("for (int k = 0; k < 10; k++) {"), "{}", text(&ui));
    assert_eq!(ui.harness.state().cursor_for_test(), Some((3, 12)), "the caret in the body ($0)");
    // Postfix: items.size().var + Tab → var size = items.size();
    ui.type_text("items.size().var");
    ui.key(egui::Key::Tab);
    assert!(text(&ui).contains("            var size = items.size();"), "{}", text(&ui));
    ui.key(egui::Key::Escape);
    // Surround With (⌥⌘T / Ctrl+Alt+T) the line: `if`, chosen by its number.
    ui.harness.state_mut().caret_at_for_test(3, 12);
    ui.harness.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::End);
    ui.frames(1);
    let surround = if cfg!(target_os = "macos") { egui::Modifiers::COMMAND | egui::Modifiers::ALT } else { egui::Modifiers::CTRL | egui::Modifiers::ALT };
    ui.harness.key_press_modifiers(surround, egui::Key::T);
    ui.frames(2);
    let rows = ui.harness.state().templates_popup_for_test().expect("Surround With");
    let n = rows.iter().position(|r| r.starts_with("if ")).expect("if in the list") + 1;
    assert!(n <= 9, "{rows:?}");
    ui.key([egui::Key::Num1, egui::Key::Num2, egui::Key::Num3, egui::Key::Num4, egui::Key::Num5, egui::Key::Num6, egui::Key::Num7, egui::Key::Num8, egui::Key::Num9][n - 1]);
    ui.frames(2);
    assert!(text(&ui).contains("            if (condition) {\n                var size = items.size();\n            }"), "{}", text(&ui));
    ui.type_text("ok");
    assert!(text(&ui).contains("if (ok) {"), "{}", text(&ui));
    ui.key(egui::Key::Escape);
    // Insert Live Template (⌘J): filter, Enter.
    ui.harness.state_mut().caret_at_for_test(5, 0);
    ui.harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::J);
    ui.frames(2);
    assert!(ui.harness.state().templates_popup_for_test().is_some_and(|r| r.len() > 10), "the live templates");
    ui.type_text("sout");
    ui.frames(1);
    ui.key(egui::Key::Enter);
    ui.frames(2);
    assert!(text(&ui).contains("System.out.println();"), "{}", text(&ui));
}

/// Refactoring by IntelliJ's keys, through the language server: Extract
/// Variable (⌥⌘V) applied at once, Generate (⌘N in the editor) as a menu,
/// Rename (⇧F6) in every file; and Rename in a script without a server.
#[test]
fn refactoring_by_the_keys() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("refactor");
    let root = code_nav(&mut ui);
    let pricing = root.join("src/pricing.rs");
    ui.harness.state_mut().open_file_for_test(&pricing);
    ui.frames(3);
    ui.wait("the server", |a| a.insight_checked_for_test(&pricing));
    let cmd_alt = egui::Modifiers::COMMAND | egui::Modifiers::ALT;
    // Extract Variable: `line.qty as f64` selected.
    let (l, c) = at(&pricing, "* line.qty", "line.qty");
    let c = c - 1;
    ui.harness.state_mut().caret_at_for_test(l, c);
    ui.harness.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::End);
    ui.frames(1);
    ui.harness.key_press_modifiers(cmd_alt, egui::Key::V);
    ui.wait("extracted", |a| a.active_text_for_test().contains("    let var_name = line.qty as f64;\n    price_of(&line.sku) * var_name"));
    // Generate (⌘N / Alt+Insert in the editor): the server's generators, as a menu.
    let generate = if cfg!(target_os = "macos") { (egui::Modifiers::COMMAND, egui::Key::N) } else { (egui::Modifiers::ALT, egui::Key::Insert) };
    ui.harness.key_press_modifiers(generate.0, generate.1);
    for _ in a_minute() {
        ui.frames(1);
        if ui.has("Generate Default impl") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert_eq!(ui.harness.state().fixes_menu_for_test(), Some(vec!["Generate getter".to_string(), "Generate Default impl".to_string()]), "only the generators");
    assert_eq!(ui.harness.state().active_title_for_test(), "pricing.rs", "⌘N in the editor is not New");
    ui.key(egui::Key::Escape);
    // Rename (⇧F6): line_total → total_of, here and in lib.rs (not open: on disk).
    let (l, c) = at(&pricing, "pub fn line_total", "line_total");
    ui.harness.state_mut().caret_at_for_test(l, c);
    ui.frames(1);
    ui.frames(2);
    assert_eq!(ui.harness.state().editor_focused_for_test(), Some(true), "Esc closed the menu, the editor kept the focus");
    ui.harness.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::F6);
    ui.frames(2);
    assert!(ui.has("Rename 'line_total' to"));
    ui.type_text("total_of");
    ui.key(egui::Key::Enter);
    ui.wait("renamed", |a| a.active_text_for_test().contains("pub fn total_of(line: &Line)"));
    let lib = std::fs::read_to_string(root.join("src/lib.rs")).unwrap();
    assert!(lib.contains("total_of") && !lib.contains("line_total"), "{lib}");
    assert!(ui.harness.state().status_for_test().starts_with("Renamed line_total → total_of in 2 files"), "{}", ui.harness.state().status_for_test());
    // A shell script (no language server): Rename in the file.
    let sh = root.join("deploy.sh");
    std::fs::write(&sh, "name=shop\necho \"$name\"\nrename=x\n").unwrap();
    ui.harness.state_mut().open_file_for_test(&sh);
    ui.frames(2);
    ui.harness.state_mut().caret_at_for_test(0, 1);
    // A hover card was up: Rename's popup must not sit under it.
    ui.harness.state_mut().show_hover_for_test("name: String");
    ui.frames(1);
    ui.harness.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::F6);
    ui.frames(2);
    assert!(!ui.harness.state().hover_shown_for_test(), "the hover card goes when Rename opens");
    ui.type_text("app");
    ui.key(egui::Key::Enter);
    ui.frames(2);
    assert_eq!(ui.harness.state().active_text_for_test(), "app=shop\necho \"$app\"\nrename=x\n", "whole words only");
}

/// Editing by IntelliJ's keys, kernway's own (no language server):
/// Complete Current Statement, Duplicate, Comment, Move Statement, Extend
/// Selection, Join Lines — in Java and in a shell script.
#[test]
fn editing_by_the_keys() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("edit-keys");
    let dir = ui.home.join("p");
    std::fs::create_dir_all(&dir).unwrap();
    let java = dir.join("A.java");
    std::fs::write(&java, "class A {\n    void f() {\n        log(\"start\"\n    }\n}\n").unwrap();
    ui.harness.state_mut().open_folder_for_test(dir.clone());
    ui.harness.state_mut().open_file_for_test(&java);
    ui.frames(3);
    let text = |ui: &Ui| ui.harness.state().active_text_for_test();
    let cmd = egui::Modifiers::COMMAND;
    let shift = egui::Modifiers::SHIFT;
    let mac = cfg!(target_os = "macos");
    // ⇧⌘⏎: `)` and `;` added, the caret on a new line.
    ui.harness.state_mut().caret_at_for_test(2, 12);
    ui.harness.key_press_modifiers(cmd | shift, egui::Key::Enter);
    ui.frames(1);
    assert!(text(&ui).contains("        log(\"start\");\n        \n    }"), "{}", text(&ui));
    ui.type_text("run()");
    // ⌘D: the line again; ⌘/: commented.
    ui.harness.key_press_modifiers(cmd, egui::Key::D);
    ui.frames(1);
    assert!(text(&ui).contains("        run()\n        run()\n"), "{}", text(&ui));
    ui.harness.key_press_modifiers(cmd, egui::Key::Slash);
    ui.frames(1);
    assert!(text(&ui).contains("        // run()\n"), "{}", text(&ui));
    // Move Statement Up (⇧⌘↑ / Ctrl+Shift+↑) — the caret moved down a line after the comment.
    ui.harness.state_mut().caret_at_for_test(4, 8);
    ui.harness.key_press_modifiers(cmd | shift, egui::Key::ArrowUp);
    ui.frames(1);
    let lines: Vec<String> = text(&ui).lines().map(str::to_string).collect();
    assert_eq!(lines[3].trim(), "// run()", "{lines:?}");
    // Extend Selection (⌥↑ / Ctrl+W): the word (= the string's inside), then the string.
    ui.harness.state_mut().caret_at_for_test(2, 14);
    let extend = if mac { (egui::Modifiers::ALT, egui::Key::ArrowUp) } else { (egui::Modifiers::CTRL, egui::Key::W) };
    for _ in 0..2 {
        ui.harness.key_press_modifiers(extend.0, extend.1);
        ui.frames(1);
    }
    assert_eq!(ui.harness.state().selection_for_test(), Some(((2, 12), (2, 19))), "\"start\" selected");
    // A shell script: ⌘/ is `#`, ⇧⌘⏎ completes an if, ⌃⇧J joins lines.
    let sh = dir.join("run.sh");
    std::fs::write(&sh, "if [ -f a ]\necho one\necho two\n").unwrap();
    ui.harness.state_mut().open_file_for_test(&sh);
    ui.frames(2);
    ui.harness.state_mut().caret_at_for_test(0, 3);
    ui.harness.key_press_modifiers(cmd | shift, egui::Key::Enter);
    ui.frames(1);
    assert!(text(&ui).starts_with("if [ -f a ]; then\n    \nfi\n"), "{}", text(&ui));
    ui.harness.state_mut().caret_at_for_test(3, 0);
    ui.harness.key_press_modifiers(egui::Modifiers::CTRL | shift, egui::Key::J);
    ui.frames(1);
    assert!(text(&ui).contains("echo one echo two"), "{}", text(&ui));
    ui.harness.key_press_modifiers(cmd, egui::Key::Slash);
    ui.frames(1);
    assert!(text(&ui).contains("# echo one echo two"), "{}", text(&ui));
}

/// File Structure (⌘F12 / Ctrl+F12) and the breadcrumbs: from the language
/// server (Rust), and kernway's own outline for a shell script.
#[test]
fn file_structure_and_breadcrumbs() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("structure");
    let root = code_nav(&mut ui);
    let pricing = root.join("src/pricing.rs");
    ui.harness.state_mut().open_file_for_test(&pricing);
    ui.frames(3);
    // The caret in `fn price` of `impl Priced for Line`: impl › price.
    let (l, _) = at(&pricing, "price_of(&self.sku)", "price_of");
    ui.harness.state_mut().caret_at_for_test(l, 8);
    ui.wait_secs("breadcrumbs from the server", 20, |a| a.structure_from_server_for_test() && a.structure_for_test().1 == ["Priced", "price"]);
    assert!(ui.has("crumb price"), "the breadcrumb bar");
    // ⌘F12: the tree; typing filters; Enter goes there.
    ui.harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::F12);
    ui.frames(2);
    let rows = ui.harness.state().structure_for_test().0.expect("the popup");
    assert!(rows.contains(&"Line".to_string()) && rows.contains(&"line_total".to_string()) && rows.iter().any(|r| r == "  price"), "{rows:?}");
    ui.type_text("lntot");
    ui.frames(1);
    ui.key(egui::Key::Enter);
    ui.frames(2);
    let (l, c) = at(&pricing, "pub fn line_total", "line_total");
    assert_eq!(ui.harness.state().cursor_for_test(), Some((l, c - 1)), "at line_total");
    assert!(ui.harness.state().structure_for_test().0.is_none(), "closed");
    // A shell script (no server): its functions.
    let sh = root.join("ops.sh");
    std::fs::write(&sh, "#!/bin/bash\nbuild() {\n  make\n}\nfunction deploy {\n  scp a b\n}\n").unwrap();
    ui.harness.state_mut().open_file_for_test(&sh);
    ui.harness.state_mut().caret_at_for_test(5, 2);
    ui.wait("shell breadcrumbs", |a| a.structure_for_test().1 == ["deploy"]);
    ui.harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::F12);
    ui.frames(2);
    assert_eq!(ui.harness.state().structure_for_test().0, Some(vec!["build".to_string(), "deploy".to_string()]));
    ui.key(egui::Key::Escape);
}

/// Purpose: with only a project open (no file), search works on the whole
/// project — no Find item is greyed out: Find… / Ctrl+F open Find in Files;
/// Find Next / Previous ask what to find before anything was searched, then
/// step through the project's results, opening each file at its line.
/// Input: a project (a.txt and b.txt contain "world"), no file open: Edit
/// menu, Find…, Ctrl+F, Find Next twice (⌘G), Find Previous. Expected: all
/// four enabled; Find… and Ctrl+F show Find in Files; after a search, Next
/// opens a.txt then b.txt, Previous goes back to a.txt.
#[test]
fn with_no_file_open_find_searches_the_project() {
    use egui_kittest::kittest::NodeT as _;
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("edit-menu");
    let dir = ui.home.join("proj");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.txt"), "hello\nworld\n").unwrap();
    std::fs::write(dir.join("b.txt"), "the world\n").unwrap();
    ui.harness.state_mut().open_folder_for_test(dir.clone());
    ui.frames(3);
    let disabled = |ui: &Ui, part: &str| ui.harness.query_all_by_label_contains(part).next().unwrap_or_else(|| panic!("no …{part}…")).accesskit_node().is_disabled();
    let open_edit = |ui: &mut Ui| {
        ui.click("Main Menu");
        ui.harness.get_by_label("Edit").hover();
        ui.frames(4);
    };
    open_edit(&mut ui);
    for part in ["Find…", "Replace…", "Find Next Occurrence", "Find Previous Occurrence", "Find in Files"] {
        assert!(!disabled(&ui, part), "{part} with no file open");
    }
    ui.click_part("Find…");
    ui.frames(4);
    assert!(ui.has("Find in Files"), "Find… with no file searches the project");
    assert!(ui.has("Open in Editor"), "the Find in Files dialog is up");
    ui.key(egui::Key::Escape);
    ui.frames(4);
    assert!(!ui.has("Open in Editor"), "Esc closed it");
    // Find Next before any search: asks what to find, in the project.
    open_edit(&mut ui);
    ui.click_part("Find Next Occurrence");
    ui.frames(4);
    assert!(ui.has("Open in Editor"), "Find Next with nothing searched opens Find in Files");
    ui.key(egui::Key::Escape);
    ui.frames(4);
    ui.harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::F);
    ui.frames(4);
    assert!(ui.has("Open in Editor"), "Ctrl+F with no file searches the project");
    ui.type_text("world");
    ui.wait("results", |a| { let (busy, r) = a.find_files_results_for_test(); !busy && r.len() == 2 });
    ui.key(egui::Key::Escape);
    ui.frames(4);
    assert_eq!(ui.harness.state().active_file_for_test(), None, "Esc opened nothing");
    // Find Next / Previous step through the project's results.
    let name = |ui: &Ui| ui.harness.state().active_file_for_test().and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()));
    let next = |ui: &mut Ui| {
        ui.harness.state_mut().close_all_tabs_for_test();
        ui.frames(2);
        open_edit(ui);
        ui.click_part("Find Next Occurrence");
        ui.frames(4);
    };
    next(&mut ui);
    let first = name(&ui).expect("Find Next opened a result");
    next(&mut ui);
    let second = name(&ui).expect("Find Next opened the next result");
    assert_ne!(first, second, "Next moved on");
    ui.harness.state_mut().close_all_tabs_for_test();
    ui.frames(2);
    open_edit(&mut ui);
    ui.click_part("Find Previous Occurrence");
    ui.frames(4);
    assert_eq!(name(&ui).as_deref(), Some(first.as_str()), "Previous went back");
    ui.harness.state_mut().open_file_for_test(&dir.join("a.txt"));
    ui.frames(3);
    open_edit(&mut ui);
    for part in ["Find…", "Replace…", "Find Next Occurrence", "Find Previous Occurrence"] {
        assert!(!disabled(&ui, part), "{part} with a file open");
    }
}

/// Purpose: with only a project open — no file, nothing running, no compose
/// file — no menu item is a dead click: what needs a file, a running task or
/// a compose file is greyed out (they all looked clickable and did nothing).
/// Input: a project with one text file, none open; each menu opened; then
/// the file opened. Expected: Code, Refactor, File Structure, Go to Line,
/// Toggle Line Breakpoint, Stop Task, Compose Up disabled; Search
/// Everywhere, Run Task… enabled; with the file open, Code / Refactor /
/// Go to Line / Toggle Line Breakpoint enabled.
#[test]
fn with_only_a_project_open_no_menu_item_is_a_dead_click() {
    use egui_kittest::kittest::NodeT as _;
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("empty-menus");
    let dir = ui.home.join("proj");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.txt"), "hello\nworld\n").unwrap();
    std::fs::write(dir.join("b.txt"), "the world\n").unwrap();
    ui.harness.state_mut().open_folder_for_test(dir.clone());
    ui.frames(3);
    let disabled = |ui: &Ui, part: &str| ui.harness.query_all_by_label_contains(part).next().unwrap_or_else(|| panic!("no …{part}…")).accesskit_node().is_disabled();
    let menu = |ui: &mut Ui, name: &str| {
        ui.key(egui::Key::Escape);
        ui.frames(2);
        ui.click("Main Menu");
        ui.harness.get_by_label(name).hover();
        ui.frames(4);
    };
    let check = |ui: &mut Ui, file_open: bool| {
        menu(ui, "File");
        for part in ["Save  ", "Save As…"] {
            assert_eq!(disabled(ui, part), !file_open, "File ▸ {part} (file open: {file_open})");
        }
        menu(ui, "View");
        // Only for a Markdown file: a.txt never enables it.
        assert!(disabled(ui, "Markdown: Preview Only"), "Markdown view with no Markdown file (file open: {file_open})");
        menu(ui, "Code");
        for part in ["Generate…", "Reformat Code", "Surround With…", "Duplicate Line"] {
            assert_eq!(disabled(ui, part), !file_open, "Code ▸ {part} (file open: {file_open})");
        }
        menu(ui, "Refactor");
        for part in ["Rename…", "Extract Variable", "Inline"] {
            assert_eq!(disabled(ui, part), !file_open, "Refactor ▸ {part} (file open: {file_open})");
        }
        menu(ui, "Navigate");
        for part in ["File Structure", "Go to Line…"] {
            assert_eq!(disabled(ui, part), !file_open, "Navigate ▸ {part} (file open: {file_open})");
        }
        assert!(!disabled(ui, "Search Everywhere"), "Search Everywhere needs no file");
        menu(ui, "Run");
        assert_eq!(disabled(ui, "Toggle Line Breakpoint"), !file_open, "Toggle Line Breakpoint (file open: {file_open})");
        assert!(disabled(ui, "Stop Task"), "Stop Task with nothing running");
        assert!(!disabled(ui, "Run Task…"), "Run Task… needs nothing");
        menu(ui, "Docker");
        assert!(disabled(ui, "Compose Up"), "Compose Up with no compose file");
        ui.key(egui::Key::Escape);
        ui.frames(2);
    };
    check(&mut ui, false);
    ui.harness.state_mut().open_file_for_test(&dir.join("a.txt"));
    ui.frames(3);
    check(&mut ui, true);
}

/// Purpose: a project not under Git is normal, not an error: the Commit
/// window stays open (it used to flash "Reading the repository…" and close)
/// and offers Create Git Repository, as IntelliJ does. Input: a folder with
/// no repository; its stripe icon clicked; then Create Git Repository.
/// Expected: a quiet "not under Git version control" line (no git error
/// text); the button makes the folder a repository and the window lists
/// its file as unversioned; the icon closes the window again.
#[test]
fn a_project_not_under_git_offers_to_create_a_repository() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("git-none");
    let dir = ui.home.join("plain");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.txt"), "x\n").unwrap();
    // No repository above it either: git stops at the scratch home.
    // SAFETY: tests holding ENV run one at a time.
    unsafe { std::env::set_var("GIT_CEILING_DIRECTORIES", &ui.home) };
    ui.harness.state_mut().open_folder_for_test(dir.clone());
    ui.frames(3);
    ui.click_contains("Commit — changes, branches, push");
    ui.frames(6);
    assert!(ui.harness.query_by_label("This project is not under Git version control.").is_some(), "the window stays and says so quietly");
    assert!(ui.harness.query_all_by_label_contains("not a git repository").next().is_none(), "no git error text");
    ui.click("Create Git Repository");
    assert!(dir.join(".git").is_dir(), "the folder is a repository now");
    ui.wait("its file listed", |a| a.commit_for_test().1 == ["U a.txt"]);
    ui.click_contains("Commit — changes, branches, push");
    ui.frames(4);
    assert!(ui.harness.query_by_label("Create Git Repository").is_none(), "the icon closes the window");
    unsafe { std::env::remove_var("GIT_CEILING_DIRECTORIES") };
}

/// The Commit tool window, as in IntelliJ, on a real repository: ⌘0 shows
/// the changes (unversioned files not ticked), ⌘K the message, ⌘⏎ commits
/// only what is ticked; a merge conflict resolved region by region, Continue;
/// ⇧⌘K pushes to the remote.
#[test]
fn commit_resolve_and_push() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("git-commit");
    let dir = ui.home.join("shop");
    let remote = ui.home.join("shop-remote.git");
    std::fs::create_dir_all(&dir).unwrap();
    let git = |d: &std::path::Path, args: &[&str]| {
        let o = std::process::Command::new("git").arg("-C").arg(d).args(args).env("LC_ALL", "C").output().unwrap();
        assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8_lossy(&o.stdout).trim().to_string()
    };
    std::process::Command::new("git").args(["init", "-q", "--bare", "-b", "main"]).arg(&remote).status().unwrap();
    git(&dir, &["init", "-q", "-b", "main"]);
    for (k, v) in [("user.email", "t@example.com"), ("user.name", "T"), ("commit.gpgsign", "false")] {
        git(&dir, &["config", k, v]);
    }
    git(&dir, &["remote", "add", "origin", remote.to_str().unwrap()]);
    std::fs::write(dir.join("a.txt"), "one\ntwo\nthree\n").unwrap();
    git(&dir, &["add", "a.txt"]);
    git(&dir, &["commit", "-q", "-m", "base"]);
    std::fs::write(dir.join("a.txt"), "one\nTWO\nthree\n").unwrap();
    std::fs::write(dir.join("notes.txt"), "scratch\n").unwrap();
    ui.harness.state_mut().open_folder_for_test(dir.clone());
    ui.frames(3);
    let cmd = egui::Modifiers::COMMAND;
    let open_key = if cfg!(target_os = "macos") { (cmd, egui::Key::Num0) } else { (egui::Modifiers::ALT, egui::Key::Num0) };
    ui.harness.key_press_modifiers(open_key.0, open_key.1);
    ui.wait("the changes", |a| a.commit_for_test().1.len() == 2);
    assert_eq!(ui.harness.state_mut().commit_for_test().0.as_deref(), Some("main"));
    assert_eq!(ui.harness.state_mut().commit_for_test().1, ["M a.txt [x]", "U notes.txt"], "unversioned: not ticked");
    // ⌘K: the message; ⌘⏎: commit.
    ui.harness.key_press_modifiers(cmd, egui::Key::K);
    ui.frames(2);
    ui.type_text("Capital two");
    ui.harness.key_press_modifiers(cmd, egui::Key::Enter);
    ui.wait_secs("committed", 10, |a| !a.commit_busy_for_test() && a.commit_for_test().1 == ["U notes.txt"]);
    assert_eq!(git(&dir, &["log", "-1", "--format=%s"]), "Capital two");
    // A conflict (made in a terminal): resolved in the window.
    git(&dir, &["switch", "-q", "-c", "feature"]);
    std::fs::write(dir.join("a.txt"), "one\nfeature two\nthree\n").unwrap();
    git(&dir, &["commit", "-q", "-am", "feature"]);
    git(&dir, &["switch", "-q", "main"]);
    std::fs::write(dir.join("a.txt"), "one\nmain two\nthree\n").unwrap();
    git(&dir, &["commit", "-q", "-am", "main"]);
    let _ = std::process::Command::new("git").arg("-C").arg(&dir).args(["merge", "feature"]).output();
    ui.wait("the conflict", |a| a.commit_for_test().1.first().is_some_and(|r| r.starts_with("C a.txt")));
    ui.frames(2);
    assert!(ui.has("Merging: 1 conflict(s) to resolve"));
    ui.button("Resolve…");
    ui.frames(3);
    assert!(ui.harness.state_mut().commit_for_test().2, "the merge dialog");
    ui.button("Theirs");
    ui.button("Apply");
    ui.wait("resolved", |a| !a.commit_busy_for_test() && a.commit_for_test().1.iter().all(|r| !r.starts_with("C ")));
    assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "one\nfeature two\nthree\n");
    ui.wait("all resolved", |_| true);
    for _ in a_minute() {
        ui.frames(1);
        if ui.has("Merging: all resolved") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(30));
    }
    ui.button("Continue");
    ui.wait("merged", |a| !a.commit_busy_for_test());
    for _ in a_minute() {
        ui.frames(1);
        std::thread::sleep(std::time::Duration::from_millis(30));
        if !ui.has("Merging") {
            break;
        }
    }
    assert_eq!(git(&dir, &["rev-list", "--count", "HEAD"]), "5", "base, Capital two, feature, main, the merge");
    // ⇧⌘K: Push (no upstream yet: origin/main, set).
    ui.harness.key_press_modifiers(cmd | egui::Modifiers::SHIFT, egui::Key::K);
    ui.frames(2);
    assert!(ui.has("Push Commits") && ui.has("main → origin/main"));
    ui.button("Push");
    ui.wait_secs("pushed", 20, |a| !a.commit_busy_for_test() && a.status_for_test().starts_with("Push"));
    assert_eq!(git(&remote, &["log", "-1", "--format=%s", "main"]), git(&dir, &["log", "-1", "--format=%s"]));
}

/// A project inside a bigger repository (a sample folder of a monorepo):
/// the Commit window says which repository it is and lists only the
/// project's changes, unless the whole repository is asked for.
#[test]
fn commit_window_in_a_project_below_its_repository() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("git-scope");
    let repo = ui.home.join("mono");
    std::fs::create_dir_all(repo.join("samples/shop")).unwrap();
    std::process::Command::new("git").arg("-C").arg(&repo).args(["init", "-q", "-b", "main"]).status().unwrap();
    std::fs::write(repo.join("README.md"), "top\n").unwrap();
    std::fs::write(repo.join("samples/shop/app.txt"), "app\n").unwrap();
    ui.harness.state_mut().open_folder_for_test(repo.join("samples/shop"));
    ui.frames(3);
    let open_key = if cfg!(target_os = "macos") { (egui::Modifiers::COMMAND, egui::Key::Num0) } else { (egui::Modifiers::ALT, egui::Key::Num0) };
    ui.harness.key_press_modifiers(open_key.0, open_key.1);
    ui.wait("the changes", |a| !a.commit_for_test().1.is_empty());
    ui.frames(2);
    assert_eq!(ui.harness.state_mut().commit_for_test().1, ["U samples/shop/app.txt"], "only the project's folder");
    assert!(ui.has("Repository: mono") && ui.has("above this project; showing samples/shop/ only"));
    ui.harness.state_mut().commit_whole_repo_for_test(true);
    ui.frames(1);
    assert_eq!(ui.harness.state_mut().commit_for_test().1, ["U README.md", "U samples/shop/app.txt"]);
}

/// Undo back to the saved text is not a change (IntelliJ): ⌘D then ⌘Z
/// leaves the tab without its `*`; ⌘⇧Z brings the change (and the `*`) back.
#[test]
fn undo_to_the_saved_text_clears_the_modified_mark() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("undo-clean");
    let dir = ui.home.join("p");
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join("README.md");
    std::fs::write(&f, "# microshop\n\ntext\n").unwrap();
    ui.harness.state_mut().open_folder_for_test(dir.clone());
    ui.harness.state_mut().open_file_for_test(&f);
    ui.frames(3);
    ui.harness.state_mut().caret_at_for_test(0, 11);
    let cmd = egui::Modifiers::COMMAND;
    ui.harness.key_press_modifiers(cmd, egui::Key::D);
    ui.frames(2);
    assert!(ui.harness.state().active_dirty_for_test(), "duplicated: modified");
    ui.harness.key_press_modifiers(cmd, egui::Key::Z);
    ui.frames(2);
    assert_eq!(ui.harness.state().active_text_for_test(), "# microshop\n\ntext\n");
    assert!(!ui.harness.state().active_dirty_for_test(), "undone back to the file: not modified");
    ui.harness.key_press_modifiers(cmd | egui::Modifiers::SHIFT, egui::Key::Z);
    ui.frames(2);
    assert!(ui.harness.state().active_dirty_for_test(), "redone: modified again");
}

/// IntelliJ's keymap, as kernway uses it for every language (src/app/debug_keys.rs).
fn resume_key() -> (egui::Modifiers, egui::Key) {
    if cfg!(target_os = "macos") { (egui::Modifiers::COMMAND | egui::Modifiers::ALT, egui::Key::R) } else { (egui::Modifiers::NONE, egui::Key::F9) }
}

/// New (IntelliJ): ⌘N on macOS, Alt+Insert on Windows / Linux.
fn new_key() -> (egui::Modifiers, egui::Key) {
    if cfg!(target_os = "macos") { (egui::Modifiers::COMMAND, egui::Key::N) } else { (egui::Modifiers::ALT, egui::Key::Insert) }
}

fn debug_key() -> (egui::Modifiers, egui::Key) {
    if cfg!(target_os = "macos") { (egui::Modifiers::CTRL, egui::Key::D) } else { (egui::Modifiers::SHIFT, egui::Key::F9) }
}

/// The debugger's keys are IntelliJ's and the same for every language: one
/// sequence of keys — Debug, Run to Cursor, Step Into, Step Out, Step Over,
/// Toggle Breakpoint, Resume — drives a shell script, a PowerShell script and
/// a Python program the same way.
#[test]
fn debugger_keys_are_the_same_for_every_language() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("debug-keys");
    let cmd = egui::Modifiers::COMMAND;
    // Same shape in each language: f() at lines 0-2, its call at line 4.
    let mut langs = vec![
        ("sh", "s.sh", "f() {\n  echo in\n}\nx=1\nf\necho a\necho b\necho c\n", serde_json::json!({ "name": "S", "type": "shell", "request": "launch", "program": "${workspaceFolder}/s.sh", "stopOnEntry": true })),
        ("ps", "s.ps1", "function f {\n  'in'\n}\n$x = 1\nf\n'a'\n'b'\n'c'\n", serde_json::json!({ "name": "S", "type": "shell", "request": "launch", "program": "${workspaceFolder}/s.ps1", "stopOnEntry": true })),
    ];
    if kernway::dap::providers::which(&["python3"], "").is_some() {
        langs.push(("py", "s.py", "def f():\n    print('in')\n\nx = 1\nf()\nprint('a')\nprint('b')\nprint('c')\n", serde_json::json!({ "name": "S", "type": "debugpy", "request": "launch", "program": "${workspaceFolder}/s.py", "stopOnEntry": true, "justMyCode": true })));
    }
    for (lang, file, code, cfg) in langs {
        let dir = ui.home.join(format!("keys-{lang}"));
        std::fs::create_dir_all(dir.join(".kernway")).unwrap();
        std::fs::write(dir.join(file), code).unwrap();
        std::fs::write(dir.join(".kernway/launch.json"), serde_json::json!({ "version": "0.2.0", "configurations": [cfg] }).to_string()).unwrap();
        ui.harness.state_mut().open_folder_for_test(dir.clone());
        ui.harness.state_mut().open_file_for_test(&dir.join(file));
        ui.frames(3);
        let line = |a: &mut App| a.debug_exec_for_test().map(|(_, l)| l);
        // Debug.
        ui.wait_secs(&format!("{lang}: ready"), 30, |a| a.debug_ready_for_test().is_some_and(|(ok, _)| ok));
        let (m, k) = debug_key();
        ui.harness.key_press_modifiers(m, k);
        ui.wait_secs(&format!("{lang}: stopped on entry"), 60, |a| line(a).is_some());
        // Run to Cursor (⌥F9 / Alt+F9): the call of f.
        ui.harness.state_mut().set_cursor_for_test(4);
        ui.harness.key_press_modifiers(egui::Modifiers::ALT, egui::Key::F9);
        ui.wait_secs(&format!("{lang}: ran to the cursor"), 30, |a| line(a) == Some(4));
        // Step Into (F7): inside f.
        ui.harness.key_press(egui::Key::F7);
        ui.wait_secs(&format!("{lang}: stepped into f"), 30, |a| line(a).is_some_and(|l| l <= 1));
        // Step Out (⇧F8): back where it was called.
        ui.harness.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::F8);
        ui.wait_secs(&format!("{lang}: stepped out"), 30, |a| line(a).is_some_and(|l| (4..=5).contains(&l)));
        let at = line(ui.harness.state_mut()).unwrap();
        // Step Over (F8): the next line.
        ui.harness.key_press(egui::Key::F8);
        ui.wait_secs(&format!("{lang}: stepped over"), 30, |a| line(a).is_some_and(|l| l == at + 1));
        // Toggle Breakpoint (⌘F8 / Ctrl+F8) on the last line, then Resume.
        ui.harness.state_mut().set_cursor_for_test(7);
        ui.harness.key_press_modifiers(cmd, egui::Key::F8);
        ui.frames(2);
        let (m, k) = resume_key();
        ui.harness.key_press_modifiers(m, k);
        ui.wait_secs(&format!("{lang}: stopped at the breakpoint"), 30, |a| line(a) == Some(7));
        // Inline values (IntelliJ): `x` shown after the line that sets it.
        ui.wait_secs(&format!("{lang}: inline values"), 10, |a| { let a2 = a.inline_values_snapshot(); a2.iter().any(|(l, t)| *l == 3 && t.starts_with("x = ")) });
        ui.harness.key_press_modifiers(m, k);
        ui.wait_secs(&format!("{lang}: finished"), 30, |a| line(a).is_none() && a.debug_events_for_test().0 == "Detached");
        let bps: Vec<usize> = ui.harness.state_mut().debug_breakpoints_for_test().iter().filter(|(p, _)| p.ends_with(file)).map(|(_, l)| *l).collect();
        assert_eq!(bps, [7], "{lang}: the breakpoint set with the key, and no leftover from Run to Cursor");
        eprintln!("{lang}: the same keys worked");
    }
}

/// An agent's decisions in Local History, through MCP as an agent uses them:
/// a checkpoint ("add a discount"), its edits in two files, an edit by hand
/// after it; then "go back to when the total had no discount": found by the
/// request, undone in both files with the hand edit kept; one function put
/// back on its own; and git about to rewrite files keeps what was not committed.
#[test]
fn agent_decisions_are_found_and_undone_through_mcp() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("lh-decisions");
    let proj = ui.home.join("shop");
    std::fs::create_dir_all(&proj).unwrap();
    let git = |args: &[&str]| assert!(std::process::Command::new("git").args(args).current_dir(&proj).env("GIT_AUTHOR_NAME", "t").env("GIT_AUTHOR_EMAIL", "t@t").env("GIT_COMMITTER_NAME", "t").env("GIT_COMMITTER_EMAIL", "t@t").output().unwrap().status.success());
    let order = proj.join("Order.java");
    let notes = proj.join("NOTES.md");
    let v0 = "class Order {\n    int total() {\n        return sum;\n    }\n\n    void ship() {\n        send();\n    }\n}\n";
    std::fs::write(&order, v0).unwrap();
    std::fs::write(&notes, "# Notes\n").unwrap();
    git(&["init", "-q", "-b", "main"]);
    git(&["add", "."]);
    git(&["commit", "-q", "-m", "start"]);
    ui.harness.state_mut().open_folder_for_test(proj.clone());
    ui.frames(4);
    let mcp = |ui: &mut Ui, tool: &str, args: serde_json::Value| -> Result<serde_json::Value, String> {
        let rx = ui.harness.state_mut().mcp_call_for_test(tool, args);
        for _ in a_minute() {
            ui.frames(1);
            if let Ok(a) = rx.try_recv() {
                return a;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("{tool}: no answer");
    };
    // 1. The agent's task: a checkpoint, then its edits in two files.
    let cp = mcp(&mut ui, "local_history_checkpoint", serde_json::json!({ "label": "Add discount", "request": "thêm giảm giá cho tổng đơn hàng" })).unwrap();
    let decision = cp["decision"].as_str().unwrap().to_string();
    mcp(&mut ui, "replace_in_file", serde_json::json!({ "path": order, "old": "return sum;", "new": "return sum - discount();" })).unwrap();
    mcp(&mut ui, "replace_in_file", serde_json::json!({ "path": notes, "old": "# Notes", "new": "# Notes\n\nTotals now include the discount." })).unwrap();
    // 2. Later, by hand (another place in the same file).
    let now = std::fs::read_to_string(&order).unwrap().replace("send();", "send();\n        log();");
    std::fs::write(&order, &now).unwrap();
    ui.wait("recorded", |a| a.history_idle());
    // 3. "Go back to when the total had no discount": found by what was asked…
    let found = mcp(&mut ui, "local_history", serde_json::json!({ "query": "giảm giá" })).unwrap();
    let hits = found["entries"].as_array().unwrap();
    assert_eq!(hits.len(), 2, "{found}");
    assert!(hits.iter().all(|e| e["decision"] == decision.as_str() && e["request"] == "thêm giảm giá cho tổng đơn hàng"), "{found}");
    // …and by the code it changed.
    let by_code = mcp(&mut ui, "local_history", serde_json::json!({ "query": "discount()", "path": order })).unwrap();
    assert!(by_code["entries"].as_array().unwrap().iter().any(|e| e["decision"] == decision.as_str()), "{by_code}");
    // Undone, both files; the hand edit stays.
    let u = mcp(&mut ui, "local_history_undo", serde_json::json!({ "id": decision })).unwrap();
    assert_eq!(u["conflicts"].as_array().unwrap().len(), 0, "{u}");
    assert_eq!(std::fs::read_to_string(&order).unwrap(), v0.replace("send();", "send();\n        log();"));
    assert_eq!(std::fs::read_to_string(&notes).unwrap(), "# Notes\n");
    ui.wait("recorded", |a| a.history_idle());
    // The undo is a decision too: undoing it brings the discount back.
    let back = mcp(&mut ui, "local_history_undo", serde_json::json!({ "id": u["decision"] })).unwrap();
    assert!(back["files"].as_array().unwrap().len() == 2, "{back}");
    assert!(std::fs::read_to_string(&order).unwrap().contains("return sum - discount();"));
    ui.wait("recorded", |a| a.history_idle());
    // 4. One function on its own: total() as it was before the discount, ship() untouched.
    let versions = mcp(&mut ui, "local_history", serde_json::json!({ "path": order, "symbol": "total" })).unwrap();
    let vs = versions["versions"].as_array().unwrap();
    let old = vs.iter().find(|v| v["symbol_text"].as_str().is_some_and(|t| t.contains("return sum;"))).expect("a version without the discount");
    mcp(&mut ui, "local_history_revert", serde_json::json!({ "path": order, "id": old["id"], "symbol": "total" })).unwrap();
    assert_eq!(std::fs::read_to_string(&order).unwrap(), v0.replace("send();", "send();\n        log();"));
    // 5. An undo whose lines changed since is refused, with the reason.
    ui.wait("recorded", |a| a.history_idle());
    let cp2 = mcp(&mut ui, "local_history_checkpoint", serde_json::json!({ "label": "Rename", "request": "rename sum" })).unwrap();
    mcp(&mut ui, "replace_in_file", serde_json::json!({ "path": order, "old": "return sum;", "new": "return amount;" })).unwrap();
    std::fs::write(&order, std::fs::read_to_string(&order).unwrap().replace("return amount;", "return amount * 2;")).unwrap();
    ui.wait("recorded", |a| a.history_idle());
    let err = mcp(&mut ui, "local_history_undo", serde_json::json!({ "id": cp2["decision"] })).unwrap_err();
    assert!(err.contains("Order.java") && err.contains("conflict"), "{err}");
    assert!(std::fs::read_to_string(&order).unwrap().contains("amount * 2"), "nothing written");
    let forced = mcp(&mut ui, "local_history_undo", serde_json::json!({ "id": cp2["decision"], "force": true })).unwrap();
    assert_eq!(forced["conflicts"].as_array().unwrap().len(), 1, "{forced}");
    let t = std::fs::read_to_string(&order).unwrap();
    assert!(t.contains("<<<<<<< now") && t.contains(">>>>>>> before the change"), "{t}");
    std::fs::write(&order, v0.replace("send();", "send();\n        log();")).unwrap();
    // 5b. replace_in_files over two files, one open with the user's unsaved typing:
    // the typing is saved as the user's, the replacement is the agent's decision.
    ui.wait("recorded", |a| a.history_idle());
    std::fs::write(&notes, "# Notes\n").unwrap();
    ui.harness.state_mut().open_file_for_test(&notes);
    ui.frames(3);
    // Markdown opens beside its preview: click in the text, on the left.
    let r = ui.harness.ctx.content_rect();
    let p = egui::pos2(r.center().x - 120.0, r.min.y + 140.0);
    ui.harness.event(egui::Event::PointerMoved(p));
    ui.harness.event(egui::Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() });
    ui.frames(1);
    ui.harness.event(egui::Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() });
    ui.frames(3);
    ui.harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::ArrowUp);
    ui.harness.key_press(egui::Key::End);
    ui.frames(2);
    ui.type_text(" (mine)");
    ui.frames(2);
    assert!(ui.harness.state().active_dirty_for_test(), "typed, not saved: {} {:?}", ui.harness.state().active_title_for_test(), ui.harness.state().active_text_for_test());
    let cp3 = mcp(&mut ui, "local_history_checkpoint", serde_json::json!({ "label": "Rename sum", "request": "rename sum to subtotal" })).unwrap();
    let r = mcp(&mut ui, "replace_in_files", serde_json::json!({ "query": "Notes", "with": "Remarks" })).unwrap();
    assert_eq!(r["files_changed"], 1, "{r}");
    let r = mcp(&mut ui, "replace_in_files", serde_json::json!({ "query": "log()", "with": "audit()" })).unwrap();
    assert_eq!(r["files_changed"], 1, "{r}");
    ui.wait("recorded", |a| a.history_idle());
    assert_eq!(std::fs::read_to_string(&notes).unwrap(), "# Remarks (mine)\n", "the open file was saved");
    let d = mcp(&mut ui, "local_history", serde_json::json!({ "query": "rename sum to subtotal" })).unwrap();
    assert_eq!(d["entries"].as_array().unwrap().len(), 2, "both files in the decision: {d}");
    let u3 = mcp(&mut ui, "local_history_undo", serde_json::json!({ "id": cp3["decision"] })).unwrap();
    assert_eq!(u3["conflicts"].as_array().unwrap().len(), 0, "{u3}");
    assert_eq!(std::fs::read_to_string(&notes).unwrap(), "# Notes (mine)\n", "the user's typing stays");
    assert!(std::fs::read_to_string(&order).unwrap().contains("log();"));
    // 6. Git about to rewrite files (Update Project): the uncommitted text is kept first.
    std::fs::write(&order, std::fs::read_to_string(&order).unwrap() + "// work not committed anywhere\n").unwrap();
    let _ = mcp(&mut ui, "git_pull", serde_json::json!({}));
    ui.wait("recorded", |a| a.history_idle());
    let h = mcp(&mut ui, "local_history", serde_json::json!({ "path": order, "limit": 3 })).unwrap();
    assert_eq!(h["entries"][0]["label"], "Before git Update Project", "{h}");
}

/// The Agent chat's turn is one decision in Local History, with the request:
/// an ACP agent edits two files through kernway; the Local History tab shows
/// the decision and its "Undo this decision" button takes both edits back.
#[test]
fn agent_chat_turn_is_one_decision_undone_from_the_tab() {
    if kernway::dap::providers::which(&["python3"], "").is_none() {
        return eprintln!("skipped: no python3");
    }
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("lh-chat");
    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/acp/mock_editor_agent.py");
    let cfg = kernway::settings::config_dir().unwrap();
    std::fs::create_dir_all(&cfg).unwrap();
    std::fs::write(cfg.join("agents.json"), serde_json::json!([{ "name": "Editor", "type": "acp", "command": "python3", "args": [script] }]).to_string()).unwrap();
    let proj = ui.home.join("shop");
    std::fs::create_dir_all(&proj).unwrap();
    let order = proj.join("Order.java");
    let notes = proj.join("NOTES.md");
    let v0 = "class Order {\n    int total() {\n        return sum;\n    }\n}\n";
    std::fs::write(&order, v0).unwrap();
    std::fs::write(&notes, "# Notes\n").unwrap();
    ui.harness.state_mut().open_folder_for_test(proj.clone());
    ui.frames(4);
    let rx = ui.harness.state_mut().mcp_call_for_test("agent_chat", serde_json::json!({ "message": "thêm giảm giá", "agent": "custom:Editor" }));
    ui.frames(3);
    rx.try_recv().expect("answered").expect("sent");
    ui.wait_secs("the agent edited both files", 30, |_| std::fs::read_to_string(&notes).is_ok_and(|t| t.contains("discount")));
    ui.wait_secs("turn over and recorded", 30, |a| a.agent_transcript_for_test().contains("done") && a.history_idle());
    ui.frames(10);
    ui.wait("recorded", |a| a.history_idle());
    assert!(std::fs::read_to_string(&order).unwrap().contains("discount()"));
    // The tab: the project's history, the decision first, with what was asked.
    let rx = ui.harness.state_mut().mcp_call_for_test("local_history", serde_json::json!({ "show": true }));
    ui.frames(5);
    let v = rx.try_recv().expect("answered").expect("history");
    let e = &v["entries"].as_array().unwrap();
    let agent: Vec<_> = e.iter().filter(|x| x["label"].as_str().unwrap_or("").starts_with("Agent")).collect();
    assert_eq!(agent.len(), 3, "{v}");
    assert!(proj.join("Discount.java").is_file());
    assert!(agent.iter().all(|x| x["request"] == "thêm giảm giá" && x["decision"] == agent[0]["decision"]), "{v}");
    ui.frames(5);
    ui.button("Undo this decision");
    ui.frames(5);
    ui.wait("recorded", |a| a.history_idle());
    assert_eq!(std::fs::read_to_string(&order).unwrap(), v0, "status: {}", ui.harness.state().status_for_test());
    assert_eq!(std::fs::read_to_string(&notes).unwrap(), "# Notes\n");
    assert!(!proj.join("Discount.java").exists(), "the file the agent created is gone");
}

/// A restore point for a large change made outside kernway (an agent writing
/// files itself): the project is snapshotted, files are changed, created and
/// deleted directly on disk, then the project is restored exactly — and the
/// restore itself can be undone.
#[test]
fn project_snapshot_and_restore_through_mcp() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("lh-snapshot");
    let proj = ui.home.join("app");
    std::fs::create_dir_all(proj.join("src/http")).unwrap();
    std::fs::create_dir_all(proj.join("target")).unwrap();
    std::fs::write(proj.join(".gitignore"), "target/\n").unwrap();
    std::fs::write(proj.join("src/app.rs"), "fn main() { http::run(); }\n").unwrap();
    std::fs::write(proj.join("src/http/mod.rs"), "pub fn run() {}\n").unwrap();
    std::fs::write(proj.join("target/build.bin"), "old build").unwrap();
    ui.harness.state_mut().open_folder_for_test(proj.clone());
    ui.frames(4);
    let mcp = |ui: &mut Ui, tool: &str, args: serde_json::Value| -> Result<serde_json::Value, String> {
        let rx = ui.harness.state_mut().mcp_call_for_test(tool, args);
        for _ in a_minute() {
            ui.frames(1);
            if let Ok(a) = rx.try_recv() {
                return a;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("{tool}: no answer");
    };
    let snap = mcp(&mut ui, "local_history_snapshot", serde_json::json!({ "label": "Before modules" })).unwrap();
    assert_eq!(snap["files"], 3, "{snap}");
    ui.wait("recorded", |a| a.history_idle());
    // The refactor, written straight to disk: a file changed, one created, one deleted, build output changed.
    std::fs::write(proj.join("src/app.rs"), "fn main() { modules::load(); }\n").unwrap();
    std::fs::create_dir_all(proj.join("src/modules")).unwrap();
    std::fs::write(proj.join("src/modules/mod.rs"), "pub fn load() {}\n").unwrap();
    std::fs::remove_file(proj.join("src/http/mod.rs")).unwrap();
    std::fs::write(proj.join("target/build.bin"), "new build").unwrap();
    let r = mcp(&mut ui, "local_history_restore", serde_json::json!({ "id": snap["decision"] })).unwrap();
    assert_eq!((r["files_written"].as_u64(), r["files_removed"].as_u64()), (Some(2), Some(1)), "{r}");
    assert_eq!(std::fs::read_to_string(proj.join("src/app.rs")).unwrap(), "fn main() { http::run(); }\n");
    assert_eq!(std::fs::read_to_string(proj.join("src/http/mod.rs")).unwrap(), "pub fn run() {}\n");
    assert!(!proj.join("src/modules/mod.rs").exists(), "made after the snapshot: removed");
    assert_eq!(std::fs::read_to_string(proj.join("target/build.bin")).unwrap(), "new build", "ignored build output untouched");
    ui.wait("recorded", |a| a.history_idle());
    // Changed my mind: undo the restore — the refactor is back.
    let u = mcp(&mut ui, "local_history_undo", serde_json::json!({ "id": r["decision"] })).unwrap();
    assert_eq!(u["conflicts"].as_array().unwrap().len(), 0, "{u}");
    assert_eq!(std::fs::read_to_string(proj.join("src/app.rs")).unwrap(), "fn main() { modules::load(); }\n");
    assert!(proj.join("src/modules/mod.rs").exists() && !proj.join("src/http/mod.rs").exists(), "{u}");
}

/// The Markdown editor is a module (src/modules/markdown.rs, through the
/// module API): it takes .md tabs, shows the preview beside the text, and its
/// view per file is kept in the workspace — reopening the project brings it back.
#[test]
fn markdown_is_a_module_and_keeps_its_view() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("md-module");
    let proj = ui.home.join("docs");
    let other = ui.home.join("other");
    std::fs::create_dir_all(&proj).unwrap();
    std::fs::create_dir_all(&other).unwrap();
    let f = proj.join("README.md");
    std::fs::write(&f, "# Shop\n\nSome *text*.\n\n- a\n- b\n").unwrap();
    ui.harness.state_mut().open_folder_for_test(proj.clone());
    ui.harness.state_mut().open_file_for_test(&f);
    ui.frames(4);
    let p = ui.harness.state_mut().module_probe_for_test("markdown", "preview", serde_json::json!({})).expect("the module answers");
    assert_eq!(p, serde_json::json!({ "view": "Split", "blocks": ["# Shop", "Some text.", "- (2 items)"] }));
    assert!(ui.has("Editor and Preview"), "its toolbar is drawn");
    // Preview only: the text editor is not drawn.
    ui.button("Preview");
    ui.frames(3);
    assert_eq!(ui.harness.state_mut().module_probe_for_test("markdown", "preview", serde_json::json!({})).unwrap()["view"], "Preview");
    // Reopen the project: the view comes back from the workspace.
    ui.harness.state_mut().open_folder_for_test(other.clone());
    ui.frames(3);
    ui.harness.state_mut().open_folder_for_test(proj.clone());
    ui.frames(4);
    assert_eq!(ui.harness.state().active_file_for_test().and_then(|p| p.canonicalize().ok()), f.canonicalize().ok());
    assert_eq!(ui.harness.state_mut().module_probe_for_test("markdown", "preview", serde_json::json!({})).unwrap()["view"], "Preview", "kept in .kernway/workspace.json");
}

/// Purpose: a file a module shows itself (an executable…) opens in that
/// module's tab, not in the text editor, which would show its bytes as
/// garbage; the module is told the tab and the path; other files still open
/// as text. Input: a stand-in module claiming files that start with "KWBIN";
/// a file "tool" (no extension) starting with those bytes, and a.txt.
/// Expected: "tool" opens a tab owned by the module (its view, its title,
/// the path it was given); opening it again focuses the same tab; a.txt
/// opens in the editor.
#[test]
fn a_file_a_module_shows_itself_opens_in_its_tab() {
    use std::sync::{Arc, Mutex};
    struct Viewer(Arc<Mutex<Vec<(kernway::module::TabId, std::path::PathBuf)>>>);
    impl kernway::module::Module for Viewer {
        fn id(&self) -> &'static str {
            "viewer"
        }
        fn description(&self) -> &'static str {
            "test module: shows KWBIN files itself"
        }
        fn mcp_tools(&self) -> Vec<kernway::module::McpTool> {
            vec![kernway::module::McpTool { screen: false, name: "viewer_state", group: "test", description: "nothing to show", params: serde_json::json!({ "type": "object" }), risk: kernway::module::Risk::Read }]
        }
        fn opens_file(&self, _path: &std::path::Path, head: &[u8]) -> bool {
            head.starts_with(b"KWBIN")
        }
        fn file_tab_opened(&mut self, tab: kernway::module::TabId, path: &std::path::Path, _host: &mut dyn kernway::module::Host) {
            self.0.lock().unwrap().push((tab, path.to_path_buf()));
        }
        fn tab_title(&self, tab: kernway::module::TabId) -> Option<String> {
            self.0.lock().unwrap().iter().any(|(t, _)| *t == tab).then(|| "Binary view".to_string())
        }
        fn tab_ui(&mut self, tab: kernway::module::TabId, ui: &mut eframe::egui::Ui, _host: &mut dyn kernway::module::Host) -> bool {
            if !self.0.lock().unwrap().iter().any(|(t, _)| *t == tab) {
                return false;
            }
            ui.label("drawn by the viewer module");
            true
        }
        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }
    }
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("module-opens-file");
    let proj = ui.home.join("proj");
    std::fs::create_dir_all(&proj).unwrap();
    let bin = proj.join("tool");
    std::fs::write(&bin, b"KWBIN\x00\xff\xfe\x01garbage\x00\x00").unwrap();
    let txt = proj.join("a.txt");
    std::fs::write(&txt, "hello\n").unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    ui.harness.state_mut().add_module(Box::new(Viewer(seen.clone()))).expect("meets the module standard");
    ui.harness.state_mut().open_folder_for_test(proj.clone());
    ui.frames(2);
    ui.harness.state_mut().open_file_for_test(&bin);
    ui.frames(3);
    let opened = seen.lock().unwrap().clone();
    assert_eq!(opened.len(), 1, "the module is told once: {opened:?}");
    assert_eq!(opened[0].1.canonicalize().ok(), bin.canonicalize().ok(), "with the file's path");
    let labels = all_labels(&ui);
    assert!(labels.contains("drawn by the viewer module"), "its view is shown: {labels:?}");
    assert!(labels.iter().any(|l| l.contains("Binary view")), "its tab title: {labels:?}");
    assert!(!labels.iter().any(|l| l.contains("garbage")), "the bytes are not shown as text");
    ui.harness.state_mut().open_file_for_test(&bin);
    ui.frames(2);
    assert_eq!(seen.lock().unwrap().len(), 1, "opening it again focuses the same tab");
    ui.harness.state_mut().open_file_for_test(&txt);
    ui.frames(3);
    assert_eq!(ui.harness.state().active_text_for_test(), "hello\n", "a text file still opens in the editor");
}

/// A module opening another project from inside a hook (the modules are
/// out of the app while a hook runs): the other modules' state is still kept
/// for the project left — the Markdown view survives the round trip.
#[test]
fn modules_keep_their_state_when_a_module_switches_projects() {
    struct Switcher;
    impl kernway::module::Module for Switcher {
        fn id(&self) -> &'static str {
            "switcher"
        }
        fn description(&self) -> &'static str {
            "test module: opens another project from its hook"
        }
        fn mcp_tools(&self) -> Vec<kernway::module::McpTool> {
            vec![kernway::module::McpTool { screen: false, name: "switcher_state", group: "test", description: "nothing to show", params: serde_json::json!({ "type": "object" }), risk: kernway::module::Risk::Read }]
        }
        fn probe(&mut self, _q: &str, args: &serde_json::Value, host: &mut dyn kernway::module::Host) -> Option<serde_json::Value> {
            host.open_folder(std::path::Path::new(args["to"].as_str()?));
            Some(serde_json::json!(true))
        }
        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }
    }
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("module-switch");
    let (a, b) = (ui.home.join("a"), ui.home.join("b"));
    std::fs::create_dir_all(&a).unwrap();
    std::fs::create_dir_all(&b).unwrap();
    let f = a.join("README.md");
    std::fs::write(&f, "# A\n").unwrap();
    ui.harness.state_mut().add_module(Box::new(Switcher)).expect("meets the module standard");
    ui.harness.state_mut().open_folder_for_test(a.clone());
    ui.harness.state_mut().open_file_for_test(&f);
    ui.frames(3);
    ui.harness.state_mut().module_probe_for_test("markdown", "set_view", serde_json::json!({ "view": "Preview" })).unwrap();
    // The switch happens inside the test module's hook.
    ui.harness.state_mut().module_probe_for_test("switcher", "", serde_json::json!({ "to": b })).unwrap();
    ui.frames(3);
    // What a restart would read back: the view is in a's workspace file.
    let ws: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(a.join(".kernway/workspace.json")).unwrap()).unwrap();
    assert_eq!(ws["modules"]["markdown"]["views"]["README.md"], "Preview", "{ws}");
    ui.harness.state_mut().open_folder_for_test(a.clone());
    ui.frames(4);
    assert_eq!(ui.harness.state_mut().module_probe_for_test("markdown", "preview", serde_json::json!({})).unwrap()["view"], "Preview");
}

/// The module standard, as agents see it: `modules` lists every module with
/// its tools, and each module's `<id>_state` answers — with no project open
/// and with one; a module that breaks the standard is refused.
#[test]
fn every_module_is_reachable_by_agents_through_mcp() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("module-standard");
    let call = |ui: &mut Ui, tool: &str, args: serde_json::Value| -> Result<serde_json::Value, String> {
        let rx = ui.harness.state_mut().mcp_call_for_test(tool, args);
        for _ in a_minute() {
            ui.frames(1);
            if let Ok(a) = rx.try_recv() {
                return a;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("{tool}: no answer");
    };
    let mods = call(&mut ui, "modules", serde_json::json!({})).unwrap();
    let ids: Vec<&str> = mods.as_array().unwrap().iter().map(|m| m["id"].as_str().unwrap()).collect();
    assert!(ids.contains(&"markdown") && ids.contains(&"http"), "{mods}");
    let proj = ui.home.join("p");
    std::fs::create_dir_all(&proj).unwrap();
    std::fs::write(proj.join("README.md"), "# P\n").unwrap();
    for with_project in [false, true] {
        if with_project {
            ui.harness.state_mut().open_folder_for_test(proj.clone());
            ui.harness.state_mut().open_file_for_test(&proj.join("README.md"));
            ui.frames(3);
        }
        for m in mods.as_array().unwrap() {
            let state = m["state_tool"].as_str().unwrap();
            let v = call(&mut ui, state, serde_json::json!({})).unwrap_or_else(|e| panic!("{state}: {e}"));
            assert!(v.is_object(), "{state}: {v}");
            assert!(m["tools"].as_array().unwrap().iter().all(|t| !t["description"].as_str().unwrap().is_empty()));
        }
    }
    // A UI action is a tool too: the Markdown view, set by an agent.
    call(&mut ui, "markdown_set_view", serde_json::json!({ "view": "Preview" })).unwrap();
    let st = call(&mut ui, "markdown_state", serde_json::json!({})).unwrap();
    assert_eq!(st["active"]["view"], "Preview", "{st}");
    // Breaking the standard: refused, with the reasons.
    struct NoState;
    impl kernway::module::Module for NoState {
        fn id(&self) -> &'static str {
            "no-state"
        }
        fn description(&self) -> &'static str {
            "a module agents could not see"
        }
        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }
    }
    let err = ui.harness.state_mut().add_module(Box::new(NoState)).unwrap_err();
    assert!(err.iter().any(|e| e.contains("no_state_state")), "{err:?}");
}

/// HotSwap (Run ▸ Reload Changed Classes, as in IntelliJ): a Java program
/// paused at a breakpoint, `msg()`'s body changed, compiled by the project's
/// Maven and reloaded into the running JVM; the next call returns the new text
/// without restarting. A new method is refused with a clear reason.
#[test]
fn java_hotswap_reloads_a_changed_method_body() {
    if kernway::dap::providers::which(&["mvn"], "").is_none() || kernway::dap::providers::which(&["javac"], "").is_none() {
        eprintln!("skipped: no mvn / javac");
        return;
    }
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("hotswap");
    let dir = ui.home.join("hs");
    let src = dir.join("src/main/java/demo/Main.java");
    std::fs::create_dir_all(src.parent().unwrap()).unwrap();
    std::fs::create_dir_all(dir.join(".kernway")).unwrap();
    std::fs::write(dir.join("pom.xml"), r#"<project xmlns="http://maven.apache.org/POM/4.0.0"><modelVersion>4.0.0</modelVersion><groupId>demo</groupId><artifactId>hs</artifactId><version>1</version><properties><maven.compiler.release>17</maven.compiler.release><project.build.sourceEncoding>UTF-8</project.build.sourceEncoding></properties></project>"#).unwrap();
    let code = |body: &str, extra: &str| format!("package demo;\n\npublic class Main {{\n    static String msg() {{\n        return \"{body}\";\n    }}\n{extra}\n    public static void main(String[] a) throws Exception {{\n        for (int i = 0; i < 600; i++) {{\n            String m = msg();\n            Thread.sleep(100);\n        }}\n    }}\n}}\n");
    std::fs::write(&src, code("before", "")).unwrap();
    let st = std::process::Command::new("mvn").args(["-o", "-q", "-B", "compile"]).current_dir(&dir).status().unwrap();
    assert!(st.success(), "the first compile");
    std::fs::write(dir.join(".kernway/launch.json"), serde_json::json!({ "version": "0.2.0", "configurations": [{ "name": "Main", "type": "java", "request": "launch", "mainClass": "demo.Main", "classPaths": ["${workspaceFolder}/target/classes"] }] }).to_string()).unwrap();
    ui.harness.state_mut().open_folder_for_test(dir.clone());
    ui.harness.state_mut().open_file_for_test(&src);
    ui.frames(3);
    // A breakpoint on `Thread.sleep` (line 10, after `m = msg()`), then Debug.
    ui.harness.state_mut().set_cursor_for_test(10);
    ui.harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::F8);
    ui.frames(2);
    ui.wait_secs("ready", 60, |a| a.debug_ready_for_test().is_some_and(|(ok, _)| ok));
    let (m, k) = debug_key();
    ui.harness.key_press_modifiers(m, k);
    let line = |a: &mut App| a.debug_exec_for_test().map(|(_, l)| l);
    for _ in a_minute() {
        ui.frames(1);
        std::thread::sleep(std::time::Duration::from_millis(100));
        if line(ui.harness.state_mut()).is_some() {
            break;
        }
    }
    if line(ui.harness.state_mut()).is_none() {
        let (st, ev) = ui.harness.state_mut().debug_events_for_test();
        panic!("not stopped: {st}\n{}", ev.iter().map(|e| e.to_string()).collect::<Vec<_>>().join("\n"));
    }
    ui.wait_secs("stopped at the breakpoint", 90, |a| line(a) == Some(10));
    ui.wait_secs("m is the old text", 20, |a| a.inline_values_snapshot().iter().any(|(_, t)| t.contains("m = ") && t.contains("before")));
    // Change the method body; Reload Changed Classes.
    std::fs::write(&src, code("after", "")).unwrap();
    ui.harness.state_mut().hotswap_start_for_test();
    ui.wait_secs("reloaded", 180, |a| a.hotswap_for_test().is_some());
    let r = ui.harness.state_mut().hotswap_for_test().unwrap();
    assert!(r.as_ref().is_ok_and(|m| m.contains("1 class reloaded (Main)")), "{r:?}");
    // Resume: the next msg() runs the new body.
    let (m, k) = resume_key();
    ui.harness.key_press_modifiers(m, k);
    ui.wait_secs("m is the new text", 30, |a| line(a) == Some(10) && a.inline_values_snapshot().iter().any(|(_, t)| t.contains("m = ") && t.contains("after")));
    // A new method: the JVM refuses it, and kernway says why.
    std::fs::write(&src, code("after", "    static int extra() { return 1; }\n")).unwrap();
    ui.harness.state_mut().hotswap_start_for_test();
    ui.wait_secs("refused", 180, |a| a.hotswap_for_test().is_some());
    let r = ui.harness.state_mut().hotswap_for_test().unwrap();
    assert!(r.as_ref().is_err_and(|e| e.contains("HotSwap reloads changed method bodies only")), "{r:?}");
    ui.harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::F2);
    ui.wait_secs("stopped", 30, |a| line(a).is_none());
}

/// Debug (runs for real) on a PowerShell script: asked first, then pwsh
/// really runs it, stopped on its first line and stepped like the simulator;
/// what it writes is really written.
#[test]
fn powershell_script_debugs_for_real_after_asking() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    if kernway::shellsim::real_ps::pwsh().is_none() {
        eprintln!("pwsh not installed — skipping");
        return;
    }
    let mut ui = Ui::start("ps-real");
    let dir = ui.home.join("ops");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("report.ps1"), "$names = @('a', 'b')\n$count = $names.Count\nSet-Content -Path report.txt -Value \"count=$count\"\n\"wrote $count\"\n").unwrap();
    ui.harness.state_mut().open_folder_for_test(dir.clone());
    ui.harness.state_mut().open_file_for_test(&dir.join("report.ps1"));
    ui.frames(4);
    ui.click("Debug (runs for real)");
    ui.frames(3);
    assert!(ui.has("Run report.ps1 for real?"), "asked first");
    assert!(!dir.join("report.txt").exists(), "nothing ran yet");
    ui.click("Run for Real");
    ui.wait("stopped on the first line", |a| a.debug_exec_for_test().is_some_and(|(_, l)| l == 0));
    assert!(!dir.join("report.txt").exists(), "paused before anything ran");
    let (m, k) = resume_key();
    ui.harness.key_press_modifiers(m, k);
    let report = dir.join("report.txt");
    // (Written, not only created.)
    ui.wait("finished", |a| a.debug_exec_for_test().is_none() && std::fs::read_to_string(&report).is_ok_and(|t| t.contains('\n')));
    assert_eq!(std::fs::read_to_string(dir.join("report.txt")).unwrap().trim(), "count=2", "it really ran");
}

/// Before Debug: a project that cannot run on this computer turns the
/// toolbar's Debug button red (disabled, with the file and line why), F5 is
/// refused; a project that can (a Python script) gets its configuration by
/// itself and nothing red.
#[test]
fn debug_is_refused_before_it_starts_when_the_project_cannot_run_here() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("readiness");
    let dir = ui.home.join("desktop-app");
    std::fs::create_dir_all(dir.join(".kernway")).unwrap();
    // Windows Forms on a Mac / Linux; Swift + AppKit on Windows / Linux.
    let (cfg, why) = if cfg!(windows) {
        std::fs::write(dir.join("Package.swift"), "// swift-tools-version:5.9\n").unwrap();
        std::fs::create_dir_all(dir.join("Sources/App")).unwrap();
        std::fs::write(dir.join("Sources/App/main.swift"), "import AppKit\n").unwrap();
        (serde_json::json!({ "name": "App", "type": "swift", "request": "launch", "program": "${workspaceFolder}/.build/debug/App" }), "AppKit exists only on Apple systems")
    } else {
        std::fs::write(dir.join("App.csproj"), "<Project Sdk=\"Microsoft.NET.Sdk\">\n  <PropertyGroup>\n    <TargetFramework>net8.0-windows</TargetFramework>\n    <UseWindowsForms>true</UseWindowsForms>\n  </PropertyGroup>\n</Project>\n").unwrap();
        (serde_json::json!({ "name": "App", "type": "coreclr", "request": "launch", "program": "${workspaceFolder}/bin/Debug/net8.0-windows/App.dll" }), "Windows Forms / WPF run only on Windows")
    };
    std::fs::write(dir.join(".kernway/launch.json"), serde_json::json!({ "version": "0.2.0", "configurations": [cfg] }).to_string()).unwrap();
    ui.harness.state_mut().open_folder_for_test(dir.clone());
    ui.wait("the problem is found", |a| a.debug_ready_for_test().is_some_and(|(ok, _)| !ok));
    let (_, problems) = ui.harness.state_mut().debug_ready_for_test().unwrap();
    assert!(problems.iter().any(|p| p.contains(why)), "{problems:?}");
    ui.frames(2);
    assert!(ui.has("Debug problems"), "red mark by the Debug button");
    // The Project tree: the project and the file that ties it to another OS are red.
    let file = if cfg!(windows) { "Sources" } else { "App.csproj" };
    assert!(ui.has("desktop-app (cannot debug)"), "the project root is marked");
    assert!(ui.has(&format!("{file} (cannot debug)")), "{file} is marked");
    assert!(!ui.has(".kernway (cannot debug)"), "other entries are not");
    // The Debug key: refused, with the reason.
    let (m, k) = debug_key();
    ui.harness.key_press_modifiers(m, k);
    ui.frames(3);
    assert!(ui.harness.state().status_for_test().starts_with("Cannot debug 'App'"), "{}", ui.harness.state().status_for_test());
    assert!(!ui.harness.state_mut().debug_events_for_test().0.contains("Running"));
    // A Python project: its configuration comes by itself, nothing red.
    let py = ui.home.join("tool");
    std::fs::create_dir_all(&py).unwrap();
    std::fs::write(py.join("main.py"), "print('hi')\n").unwrap();
    std::fs::write(py.join("requirements.txt"), "requests\n").unwrap();
    ui.harness.state_mut().open_folder_for_test(py.clone());
    ui.frames(3);
    let cfg = ui.harness.state_mut().debug_config_for_test().expect("detected");
    assert_eq!(cfg["name"], "Python: main.py");
    if kernway::dap::providers::which(&["python3", "python"], "").is_some() {
        ui.wait("ready", |a| a.debug_ready_for_test().is_some_and(|(ok, _)| ok));
    }
}

/// A module that uses every contribution point, for the tests below: its
/// command "Kit: Say Hello" (Tools menu, ⌥⇧⌘H, Find Action), right-click
/// items on files and in the editor, a hint and a stripe on line 1 of every
/// file, and what it heard (events) — all seen through its own MCP tools.
#[derive(Default)]
struct Kit {
    hellos: Vec<String>,
    events: Vec<String>,
}

impl kernway::module::Module for Kit {
    fn id(&self) -> &'static str {
        "kit"
    }
    fn description(&self) -> &'static str {
        "test module using every contribution point"
    }
    fn mcp_tools(&self) -> Vec<kernway::module::McpTool> {
        use kernway::module::{McpTool, Risk};
        let o = serde_json::json!({ "type": "object", "properties": { "where": { "type": "string" } } });
        vec![
            McpTool { screen: false, name: "kit_state", group: "kit", risk: Risk::Read, description: "hellos and events", params: o.clone() },
            McpTool { screen: false, name: "kit_hello", group: "kit", risk: Risk::Edit, description: "say hello", params: o },
        ]
    }
    fn mcp_call(&mut self, tool: &str, a: &serde_json::Value, _h: &mut dyn kernway::module::Host) -> Option<kernway::module::McpReply> {
        use kernway::module::McpReply;
        match tool {
            "kit_state" => Some(McpReply::Done(Ok(serde_json::json!({ "hellos": self.hellos, "events": self.events })))),
            "kit_hello" => {
                let w = a["where"].as_str().unwrap_or("menu").to_string();
                self.hellos.push(w.clone());
                Some(McpReply::Done(Ok(serde_json::json!({ "status": format!("Hello from {w}") }))))
            }
            _ => None,
        }
    }
    fn commands(&self) -> Vec<kernway::module::Command> {
        use kernway::module::{Command, Menu};
        let m = egui::Modifiers::COMMAND | egui::Modifiers::ALT | egui::Modifiers::SHIFT;
        vec![
            Command::new("kit_hello", serde_json::json!({}), "Kit: Say Hello").menu(Menu::Tools).keys(m, egui::Key::H),
            Command::new("kit_hello", serde_json::json!({ "where": "own menu" }), "Wave").menu(Menu::Own("Kit")).submenu("Greetings"),
            Command::new("kit_hello", serde_json::json!({ "where": "own menu top" }), "Hello Kit").menu(Menu::Own("Kit")),
        ]
    }
    fn toolbar(&self) -> Vec<kernway::module::Command> {
        use kernway::module::Command;
        vec![Command::new("kit_hello", serde_json::json!({ "where": "toolbar" }), "Kit: Toolbar Hello").icon(kernway::chrome::Icon::Run)]
    }
    fn status_items(&self, _h: &dyn kernway::module::Host) -> Vec<kernway::module::StatusItem> {
        let c = kernway::module::Command::new("kit_hello", serde_json::json!({ "where": "status" }), "Kit: Status Hello");
        vec![kernway::module::StatusItem { text: format!("kit {}", self.hellos.len()), icon: None, tip: "hellos said".into(), command: Some(c) }]
    }
    fn tool_windows(&self) -> Vec<kernway::module::ToolWindow> {
        use kernway::module::{Side, ToolWindow};
        use kernway::chrome::Icon;
        vec![
            ToolWindow { id: "kit", side: Side::Left, icon: Icon::Folder, tip: "Kit Left — a navigator".into(), order: 50 },
            ToolWindow { id: "kit-log", side: Side::Bottom, icon: Icon::Terminal, tip: "Kit Bottom — a log".into(), order: 0 },
            ToolWindow { id: "kit-side", side: Side::Right, icon: Icon::Agent, tip: "Kit Right — details".into(), order: 0 },
        ]
    }
    fn tool_window_ui(&mut self, id: &str, ui: &mut egui::Ui, _h: &mut dyn kernway::module::Host) {
        ui.label(format!("Kit window {id}"));
    }
    fn context_menu(&self, at: &kernway::module::ContextAt, _h: &dyn kernway::module::Host) -> Vec<kernway::module::Command> {
        use kernway::module::{Command, ContextAt};
        match at {
            ContextAt::File { path, .. } => vec![Command::new("kit_hello", serde_json::json!({ "where": path.file_name().unwrap().to_string_lossy() }), "Kit: Hello File")],
            ContextAt::Editor { line, .. } => vec![
                Command::new("kit_hello", serde_json::json!({ "where": format!("line {line}") }), "Kit: Hello Here"),
                Command::new("kit_hello", serde_json::json!({ "where": "submenu" }), "Kit: Hello Deep").submenu("Kit More"),
            ],
            ContextAt::Tab(_) => vec![],
        }
    }
    fn decorations(&mut self, _tab: kernway::module::TabId, _h: &mut dyn kernway::module::Host) -> kernway::module::Decor {
        kernway::module::Decor {
            hints: vec![kernway::module::Hint { line: 0, text: "kit hint".into(), color: egui::Color32::GRAY, icon: None }],
            stripes: vec![(0, egui::Color32::GREEN, "kit stripe".into())],
            ..Default::default()
        }
    }
    fn on_event(&mut self, e: &kernway::module::Event, _h: &mut dyn kernway::module::Host) {
        use kernway::module::Event;
        self.events.push(match e {
            Event::ProjectOpened(_) => "opened".into(),
            Event::ProjectClosing(_) => "closing".into(),
            Event::FileSaved(p) => format!("saved {}", p.file_name().unwrap().to_string_lossy()),
            Event::FileMoved { to, .. } => format!("moved {}", to.file_name().unwrap().to_string_lossy()),
            Event::FileDeleted(p) => format!("deleted {}", p.file_name().unwrap().to_string_lossy()),
            Event::TabActivated(_) => "tab".into(),
            Event::Quitting => "quitting".into(),
            Event::SecretsChanged => "secrets".into(),
        });
    }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

/// Call an MCP tool as an agent does and wait for the answer.
/// What the tests need of a person's hands, through kittest: find widgets by
/// their words and role, click, type, scroll.
fn kit(ui: &mut Ui, tool: &str, a: serde_json::Value) -> Result<serde_json::Value, String> {
    use egui::accesskit::Role;
    use egui_kittest::kittest::NodeT;
    use serde_json::json;
    let role = |r: &str| match r {
        "Button" => Role::Button,
        "CheckBox" => Role::CheckBox,
        "TextInput" => Role::TextInput,
        "PasswordInput" => Role::PasswordInput,
        "Tab" => Role::Tab,
        "TreeItem" => Role::TreeItem,
        "Label" => Role::Label,
        "ComboBox" => Role::ComboBox,
        other => panic!("kit: role {other} not mapped"),
    };
    let by = || {
        let mut b = By::new();
        if let Some(l) = a["label"].as_str() {
            b = b.label(l);
        }
        if let Some(c) = a["contains"].as_str() {
            b = b.label_contains(c);
        }
        if let Some(r) = a["role"].as_str() {
            b = b.role(role(r));
        }
        b
    };
    let given = a["label"].is_string() || a["contains"].is_string() || a["role"].is_string();
    let screen = ui.harness.ctx.content_rect();
    match tool {
        "tree" => {
            // In a dialog: the widgets inside its window.
            let within = a["window"].as_str().map(|w| ui.harness.get(By::new().role(Role::Window).label(w)).rect());
            let widgets: Vec<serde_json::Value> = ui
                .harness
                .query_all(by())
                .filter(|n| n.accesskit_node().bounding_box().is_some())
                .filter(|n| within.is_none_or(|w| w.expand(1.0).contains_rect(n.rect())))
                .map(|n| {
                    let r = n.rect();
                    json!({ "rect": [r.min.x, r.min.y, r.width(), r.height()], "role": format!("{:?}", n.accesskit_node().role()), "label": n.accesskit_node().label().unwrap_or_default(), "value": n.value().unwrap_or_default(), "disabled": n.accesskit_node().is_disabled(), "checked": n.accesskit_node().toggled().map(|t| t == egui::accesskit::Toggled::True) })
                })
                .collect();
            Ok(json!({ "widgets": widgets }))
        }
        "click" => {
            let at = if given {
                let n = ui.harness.query(by()).ok_or_else(|| format!("no widget {a}"))?;
                if n.accesskit_node().is_disabled() {
                    return Err(format!("{a} is disabled"));
                }
                let c = n.rect().center();
                if !screen.contains(c) {
                    return Err(format!("{a} is outside the window: scroll to it first"));
                }
                c
            } else {
                egui::pos2(a["x"].as_f64().unwrap() as f32, a["y"].as_f64().unwrap() as f32)
            };
            ui.pointer(at, egui::PointerButton::Primary);
            Ok(json!({ "clicked": [at.x, at.y] }))
        }
        "type" => {
            if given {
                let mut b = by();
                if a["role"].is_null() {
                    b = b.role(Role::TextInput);
                }
                let c = ui.harness.query(b).ok_or_else(|| format!("no field {a}"))?.rect().center();
                ui.pointer(c, egui::PointerButton::Primary);
            }
            if a["clear"].as_bool() == Some(true) {
                ui.harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
            }
            ui.harness.event(egui::Event::Text(a["text"].as_str().unwrap_or_default().to_string()));
            ui.frames(2);
            Ok(json!({ "typed": a["text"] }))
        }
        "scroll" => {
            let at = egui::pos2(a["x"].as_f64().unwrap() as f32, a["y"].as_f64().unwrap() as f32);
            let dy = a["dy"].as_f64().unwrap_or(200.0) as f32;
            ui.harness.event(egui::Event::PointerMoved(at));
            ui.harness.step();
            ui.harness.event(egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: egui::vec2(0.0, -dy), phase: egui::TouchPhase::Move, source: egui::MouseWheelSource::Wheel, modifiers: Default::default() });
            ui.frames(3);
            Ok(json!({ "scrolled": dy }))
        }
        "state" => Ok(json!({})),
        other => panic!("kit: unknown action {other}"),
    }
}

fn mcp(ui: &mut Ui, tool: &str, args: serde_json::Value) -> Result<serde_json::Value, String> {
    let rx = ui.harness.state_mut().mcp_call_for_test(tool, args);
    for _ in a_minute() {
        ui.frames(1);
        if let Ok(a) = rx.try_recv() {
            return a;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("{tool}: no answer");
}

/// The contribution points: a module's command is in the menu bar, Find
/// Action and on its shortcut; its items in the Project tree's and the
/// editor's right-click menus; its hint and stripe on the editor; and it
/// hears the core's events. Each runs its MCP tool — what a person can do,
/// an agent can. A module taking a core shortcut, or needing a module that
/// is not there, is refused.
#[test]
fn modules_plug_into_menus_keys_context_menus_editor_and_events() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("contrib");
    ui.harness.state_mut().add_module(Box::new(Kit::default())).unwrap();
    let proj = ui.home.join("p");
    std::fs::create_dir_all(&proj).unwrap();
    std::fs::write(proj.join("a.txt"), "one\ntwo\n").unwrap();
    ui.harness.state_mut().open_folder_for_test(proj.clone());
    ui.harness.state_mut().open_file_for_test(&proj.join("a.txt"));
    ui.frames(4);
    let hellos = |ui: &mut Ui| -> Vec<String> { serde_json::from_value(mcp(ui, "kit_state", serde_json::json!({})).unwrap()["hellos"].clone()).unwrap() };
    let events = |ui: &mut Ui| -> Vec<String> { serde_json::from_value(mcp(ui, "kit_state", serde_json::json!({})).unwrap()["events"].clone()).unwrap() };
    let ev = events(&mut ui);
    assert!(ev.contains(&"opened".to_string()) && ev.contains(&"tab".to_string()), "{ev:?}");
    // The menu bar: Tools ▸ Kit: Say Hello (with its shortcut shown).
    ui.click("Main Menu");
    ui.harness.get_by_label("Tools").hover();
    ui.frames(4);
    ui.click_part("Kit: Say Hello");
    assert_eq!(hellos(&mut ui), ["menu"]);
    // Its shortcut.
    ui.harness.key_press_modifiers(egui::Modifiers::COMMAND | egui::Modifiers::ALT | egui::Modifiers::SHIFT, egui::Key::H);
    ui.frames(3);
    assert_eq!(hellos(&mut ui).len(), 2, "the shortcut ran it");
    // Find Action.
    ui.harness.key_press_modifiers(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, egui::Key::A);
    ui.frames(2);
    ui.type_text("say hello");
    ui.wait("the module's command", |a| a.goto_items_for_test().1.first().is_some_and(|s| s.starts_with("Kit: Say Hello")));
    ui.key(egui::Key::Enter);
    ui.frames(3);
    assert_eq!(hellos(&mut ui).len(), 3, "Find Action ran it");
    // The Project tree's right-click menu.
    ui.harness.get(By::new().role(egui::accesskit::Role::TreeItem).label("a.txt")).click_secondary();
    ui.frames(3);
    ui.button("Kit: Hello File");
    assert_eq!(hellos(&mut ui).last().unwrap(), "a.txt");
    // The editor's right-click menu, at the caret.
    ui.harness.state_mut().editor_menu_for_test();
    ui.frames(3);
    ui.click_part("Kit: Hello Here");
    assert_eq!(hellos(&mut ui).last().unwrap(), "line 0");
    // Its submenu opens on hover, and the menu stays open while it is used.
    ui.harness.state_mut().editor_menu_for_test();
    ui.frames(3);
    assert!(!ui.has("Kit: Hello Deep"), "closed until hovered");
    ui.harness.query_all_by_label_contains("Kit More").next().unwrap().hover();
    ui.frames(4);
    ui.click_part("Kit: Hello Deep");
    assert_eq!(hellos(&mut ui).last().unwrap(), "submenu");
    assert!(!ui.has("Kit: Hello Here"), "the menu closed after the choice");
    // On the editor, with the core's decorations.
    let d = ui.harness.state_mut().module_decorations_for_test();
    assert_eq!(d.hints.len(), 1);
    assert_eq!(d.stripes.len(), 1);
    // Saving: the module hears it.
    std::fs::write(proj.join("b.txt"), "x").unwrap();
    ui.harness.state_mut().open_file_for_test(&proj.join("b.txt"));
    ui.frames(3);
    ui.click_text_area(egui::PointerButton::Primary);
    ui.type_text("y");
    ui.harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::S);
    ui.frames(3);
    assert!(events(&mut ui).contains(&"saved b.txt".to_string()), "{:?}", events(&mut ui));
    // The `modules` tool lists its commands.
    let mods = mcp(&mut ui, "modules", serde_json::json!({})).unwrap();
    let kit = mods.as_array().unwrap().iter().find(|m| m["id"] == "kit").unwrap();
    assert_eq!(kit["commands"][0]["tool"], "kit_hello", "{kit}");
    // Refused: a command on one of kernway's shortcuts (⌘S), a module needing one that is not loaded.
    struct Greedy;
    impl kernway::module::Module for Greedy {
        fn id(&self) -> &'static str {
            "greedy"
        }
        fn description(&self) -> &'static str {
            "takes ⌘S and needs a missing module"
        }
        fn mcp_tools(&self) -> Vec<kernway::module::McpTool> {
            vec![kernway::module::McpTool { screen: false, name: "greedy_state", group: "greedy", risk: kernway::module::Risk::Read, description: "state", params: serde_json::json!({ "type": "object" }) }]
        }
        fn requires(&self) -> Vec<&'static str> {
            vec!["nowhere"]
        }
        fn commands(&self) -> Vec<kernway::module::Command> {
            vec![kernway::module::Command::new("greedy_state", serde_json::json!({}), "Save?").keys(egui::Modifiers::COMMAND, egui::Key::S)]
        }
        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }
    }
    let err = ui.harness.state_mut().add_module(Box::new(Greedy)).unwrap_err();
    assert!(err.iter().any(|e| e.contains("kernway's shortcuts")), "{err:?}");
    assert!(err.iter().any(|e| e.contains("nowhere")), "{err:?}");
}

/// A module has the whole frame: its own menu (with a submenu), a toolbar
/// button (top), a status bar item (bottom), and tool windows on every side —
/// left, bottom and right — each sharing its side with the core's windows,
/// one at a time.
#[test]
fn modules_add_menus_toolbar_status_and_windows_on_every_side() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("contrib-frame");
    ui.harness.state_mut().add_module(Box::new(Kit::default())).unwrap();
    let proj = ui.home.join("p");
    std::fs::create_dir_all(&proj).unwrap();
    std::fs::write(proj.join("a.txt"), "one\n").unwrap();
    ui.harness.state_mut().open_folder_for_test(proj.clone());
    ui.harness.state_mut().open_file_for_test(&proj.join("a.txt"));
    ui.frames(4);
    let hellos = |ui: &mut Ui| -> Vec<String> { serde_json::from_value(mcp(ui, "kit_state", serde_json::json!({})).unwrap()["hellos"].clone()).unwrap() };
    let open = |ui: &mut Ui, id: &str| -> bool {
        let mods = mcp(ui, "modules", serde_json::json!({})).unwrap();
        let kit = mods.as_array().unwrap().iter().find(|m| m["id"] == "kit").unwrap().clone();
        kit["tool_windows"].as_array().unwrap().iter().find(|w| w["id"] == id).unwrap()["open"] == true
    };
    // Its own menu, after Tools: an item, and one in a submenu.
    ui.click("Main Menu");
    ui.harness.get_by_label("Kit").hover();
    ui.frames(4);
    ui.click_part("Hello Kit");
    assert_eq!(hellos(&mut ui), ["own menu top"]);
    ui.click("Main Menu");
    ui.harness.get_by_label("Kit").hover();
    ui.frames(4);
    ui.harness.get_by_label("Greetings").hover();
    ui.frames(4);
    ui.click_part("Wave");
    assert_eq!(hellos(&mut ui).last().unwrap(), "own menu");
    // The toolbar (top) and the status bar (bottom).
    ui.click("Kit: Toolbar Hello");
    assert_eq!(hellos(&mut ui).last().unwrap(), "toolbar");
    ui.button("kit 3");
    assert_eq!(hellos(&mut ui).last().unwrap(), "status");
    assert!(ui.has("kit 4"), "the status item follows the module's state");
    // Left: its window replaces the Project tree, and the tree replaces it.
    ui.click("Kit Left — a navigator");
    assert!(open(&mut ui, "kit") && ui.has("Kit window kit"));
    ui.click("Project");
    assert!(!open(&mut ui, "kit"), "the Project tree took the left side");
    // Bottom: under the editor, with its title; the Run log takes its place.
    ui.click("Kit Bottom — a log");
    assert!(open(&mut ui, "kit-log") && ui.has("Kit window kit-log"));
    assert!(ui.has("Kit Bottom"), "its title");
    ui.click_part("Run — output");
    assert!(!open(&mut ui, "kit-log"), "the Run log took the bottom");
    // Right: beside the editor. The Agent chat is a bottom window (under the
    // editor, like the Terminal): opening it leaves the right side as it was.
    ui.click("Kit Right — details");
    assert!(open(&mut ui, "kit-side") && ui.has("Kit window kit-side"));
    ui.click("Agent chat");
    assert!(open(&mut ui, "kit-side"), "the Agent (bottom) leaves the right side");
    // Agents open each one by name, as a person does.
    for id in ["kit", "kit-log", "kit-side"] {
        mcp(&mut ui, "show_tool_window", serde_json::json!({ "name": id })).unwrap();
        ui.frames(2);
        assert!(open(&mut ui, id), "{id}");
    }
    // A module's menu may not be one of kernway's.
    struct Squatter;
    impl kernway::module::Module for Squatter {
        fn id(&self) -> &'static str {
            "squatter"
        }
        fn description(&self) -> &'static str {
            "puts its items in a menu named File and a toolbar button without icon"
        }
        fn mcp_tools(&self) -> Vec<kernway::module::McpTool> {
            vec![kernway::module::McpTool { screen: false, name: "squatter_state", group: "squatter", risk: kernway::module::Risk::Read, description: "state", params: serde_json::json!({ "type": "object" }) }]
        }
        fn commands(&self) -> Vec<kernway::module::Command> {
            vec![kernway::module::Command::new("squatter_state", serde_json::json!({}), "Mine").menu(kernway::module::Menu::Own("File"))]
        }
        fn toolbar(&self) -> Vec<kernway::module::Command> {
            vec![kernway::module::Command::new("squatter_state", serde_json::json!({}), "No icon")]
        }
        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }
    }
    let err = ui.harness.state_mut().add_module(Box::new(Squatter)).unwrap_err();
    assert!(err.iter().any(|e| e.contains("cannot be named `File`")), "{err:?}");
    assert!(err.iter().any(|e| e.contains("has no icon")), "{err:?}");
}

/// Every module says who made it: kernway's own modules carry their author's
/// signature (name and email), checked against the files built; a module
/// with no signature says so. Agents see the same in `modules`, people in
/// Main Menu ▸ Modules….
#[test]
fn modules_show_who_signed_them() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("signed");
    ui.harness.state_mut().add_module(Box::new(Kit::default())).unwrap();
    ui.frames(2);
    let mods = mcp(&mut ui, "modules", serde_json::json!({})).unwrap();
    for m in mods.as_array().unwrap() {
        let sig = &m["signature"];
        if m["id"] == "kit" {
            assert_eq!(sig["trust"], "unsigned", "{m}");
            continue;
        }
        // Verified, or changed since it was signed (re-signed for a release:
        // `kernway module sign-builtin`) — never forged or by an unknown key.
        assert!(sig["trust"] == "verified" || sig["trust"] == "modified", "{}: {sig}", m["id"]);
        assert_eq!(sig["author"]["name"], "tacpham", "{sig}");
        assert!(sig["author"]["email"].as_str().is_some_and(|e| e.contains('@')), "{sig}");
    }
    ui.click("Main Menu");
    ui.click("Modules…");
    ui.frames(3);
    assert!(ui.has("Signed by tacpham") || ui.has("Changed since tacpham"), "the signer is shown");
    assert!(ui.has("Not signed"), "Kit has no signature");
}

/// The core alone is a whole editor: with no module loaded, a project opens,
/// files open (a .md as plain text, a .http too), edits are saved and kept in
/// Local History, Find Action works, and agents see no module — a module's
/// tool says it is not there instead of failing.
#[test]
fn the_core_alone_is_a_whole_editor() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("core-alone");
    // Last loaded first: a module goes before the ones it needs (removing
    // a module also removes those that need it).
    for id in ui.harness.state().module_ids().into_iter().rev() {
        assert!(ui.harness.state_mut().remove_module(id), "{id}");
    }
    assert!(ui.harness.state().module_ids().is_empty());
    let proj = ui.home.join("p");
    std::fs::create_dir_all(&proj).unwrap();
    std::fs::write(proj.join("README.md"), "# Title\n").unwrap();
    std::fs::write(proj.join("api.http"), "GET https://example.com\n").unwrap();
    std::fs::write(proj.join("Main.java"), "class Main {}\n").unwrap();
    ui.harness.state_mut().open_folder_for_test(proj.clone());
    ui.frames(4);
    assert_eq!(mcp(&mut ui, "modules", serde_json::json!({})).unwrap(), serde_json::json!([]));
    assert!(!ui.has("HTTP Client"), "no module icons on the stripe");
    for f in ["README.md", "api.http", "Main.java"] {
        ui.harness.state_mut().open_file_for_test(&proj.join(f));
        ui.frames(3);
        assert!(ui.harness.state().active_file_for_test().is_some_and(|p| p.ends_with(f)), "{f} opens");
    }
    // The .md is text: no preview, the editor takes typing; saved and in Local History.
    ui.harness.state_mut().open_file_for_test(&proj.join("README.md"));
    ui.frames(3);
    ui.click_text_area(egui::PointerButton::Primary);
    ui.type_text("more ");
    ui.harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::S);
    ui.frames(3);
    assert!(std::fs::read_to_string(proj.join("README.md")).unwrap().contains("more "), "saved");
    let hist = mcp(&mut ui, "local_history", serde_json::json!({ "path": "README.md" }));
    assert!(hist.is_ok(), "{hist:?}");
    // Find Action still lists the core's actions.
    ui.harness.key_press_modifiers(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, egui::Key::A);
    ui.frames(2);
    ui.type_text("reformat");
    ui.wait("a core action", |a| a.goto_items_for_test().1.iter().any(|s| s.starts_with("Reformat Code")));
    ui.key(egui::Key::Escape);
    // A module's tool: a clear answer, not a crash.
    let r = mcp(&mut ui, "http_state", serde_json::json!({}));
    assert!(r.is_err(), "{r:?}");
}

/// Every built-in module can be left out: the others still load, open their
/// tool windows and answer their `<id>_state` tool.
#[test]
fn kernway_works_with_any_one_module_left_out() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let all: Vec<&'static str> = kernway::modules::builtin().iter().map(|m| m.id()).collect();
    for out in &all {
        let mut ui = Ui::start(&format!("without-{out}"));
        assert!(ui.harness.state_mut().remove_module(out));
        let proj = ui.home.join("p");
        std::fs::create_dir_all(&proj).unwrap();
        std::fs::write(proj.join("README.md"), "# P\n").unwrap();
        std::fs::write(proj.join("api.http"), "GET https://example.com\n").unwrap();
        ui.harness.state_mut().open_folder_for_test(proj.clone());
        for f in ["README.md", "api.http"] {
            ui.harness.state_mut().open_file_for_test(&proj.join(f));
            ui.frames(3);
        }
        let mods = mcp(&mut ui, "modules", serde_json::json!({})).unwrap();
        let ids: Vec<&str> = mods.as_array().unwrap().iter().map(|m| m["id"].as_str().unwrap()).collect();
        assert!(!ids.contains(out), "{out} is out");
        for m in mods.as_array().unwrap() {
            for w in m["tool_windows"].as_array().unwrap() {
                mcp(&mut ui, "show_tool_window", serde_json::json!({ "name": w["id"] })).unwrap_or_else(|e| panic!("without {out}: {}: {e}", w["id"]));
                ui.frames(3);
            }
            let st = m["state_tool"].as_str().unwrap();
            mcp(&mut ui, st, serde_json::json!({})).unwrap_or_else(|e| panic!("without {out}: {st}: {e}"));
        }
    }
}

/// The built-in modules use the contribution points too: Markdown's views
/// are in View, Find Action and the editor's right-click menu; HTTP's
/// right-click menu sends the request under the caret.
#[test]
fn built_in_modules_add_commands_and_right_click_items() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("builtin-contrib");
    let proj = ui.home.join("p");
    std::fs::create_dir_all(&proj).unwrap();
    std::fs::write(proj.join("README.md"), "# Title\n").unwrap();
    std::fs::write(proj.join("api.http"), "### ping\nGET http://127.0.0.1:9/ping\n\n### second\nGET http://127.0.0.1:9/two\n").unwrap();
    ui.harness.state_mut().open_folder_for_test(proj.clone());
    ui.harness.state_mut().open_file_for_test(&proj.join("README.md"));
    ui.frames(3);
    // Right-click: the other two views.
    ui.harness.state_mut().editor_menu_for_test();
    ui.frames(3);
    // ("Editor and Preview" is the toolbar's button; the menu leaves out the current view.)
    assert!(ui.has("Editor Only") && ui.has("Preview Only"), "the views other than Split");
    assert_eq!(ui.harness.query_all_by_label("Editor and Preview").count(), 1, "the current view is not offered");
    ui.click_part("Preview Only");
    assert_eq!(mcp(&mut ui, "markdown_state", serde_json::json!({})).unwrap()["active"]["view"], "Preview");
    // Find Action: back to Split.
    ui.harness.key_press_modifiers(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, egui::Key::A);
    ui.frames(2);
    ui.type_text("markdown editor and");
    ui.wait("the command", |a| a.goto_items_for_test().1.first().is_some_and(|s| s.starts_with("Markdown: Editor and Preview")));
    ui.key(egui::Key::Enter);
    ui.frames(3);
    assert_eq!(mcp(&mut ui, "markdown_state", serde_json::json!({})).unwrap()["active"]["view"], "Split");
    // HTTP: the request the caret is in.
    ui.harness.state_mut().open_file_for_test(&proj.join("api.http"));
    ui.frames(3);
    ui.harness.state_mut().caret_at_for_test(4, 0);
    ui.harness.state_mut().editor_menu_for_test();
    ui.frames(3);
    assert!(ui.has("Send 'second'"), "the second request");
}

/// Services between modules: `Calc` offers a service, an extension point and
/// a channel; `Pad` contributes to the point and, from inside its own MCP
/// tool (while it is lent out), calls the service, reads the contributions
/// and talks through the channel.
#[test]
fn modules_reach_each_other_through_services_extension_points_and_channels() {
    use kernway::module::{Channel, ChannelMsg, Contribution, Host, McpReply, McpTool, Module, Risk};
    use serde_json::{Value as J, json};
    #[derive(Default)]
    struct Calc {
        served: u32,
    }
    impl Module for Calc {
        fn id(&self) -> &'static str {
            "calc"
        }
        fn description(&self) -> &'static str {
            "adds numbers for other modules"
        }
        fn mcp_tools(&self) -> Vec<McpTool> {
            vec![McpTool { screen: false, name: "calc_state", group: "calc", description: "calls served", params: json!({ "type": "object", "properties": {}, "required": [] }), risk: Risk::Read }]
        }
        fn mcp_call(&mut self, t: &str, _a: &J, _h: &mut dyn Host) -> Option<McpReply> {
            (t == "calc_state").then(|| McpReply::Done(Ok(json!({ "served": self.served }))))
        }
        fn services(&self) -> Vec<&'static str> {
            vec!["calc"]
        }
        fn extension_points(&self) -> Vec<&'static str> {
            vec!["calc.units"]
        }
        fn serve(&mut self, call: &str, args: &J, h: &mut dyn Host) -> Option<Result<J, String>> {
            self.served += 1;
            match call {
                "calc.add" => Some(Ok(json!(args["a"].as_i64().unwrap_or(0) + args["b"].as_i64().unwrap_or(0)))),
                // The provider reads who contributed to its point.
                "calc.units" => Some(Ok(json!(h.contributions("calc.units").into_iter().map(|(m, d)| format!("{m}:{}", d["unit"].as_str().unwrap_or(""))).collect::<Vec<_>>()))),
                _ => None,
            }
        }
        fn open_channel(&mut self, name: &str, _a: &J, _h: &mut dyn Host) -> Option<Result<Channel, String>> {
            (name == "echo").then(|| {
                let (to_calc, from_pad) = std::sync::mpsc::channel::<J>();
                let (to_pad, recv) = std::sync::mpsc::channel::<ChannelMsg>();
                std::thread::spawn(move || {
                    for m in from_pad {
                        let _ = to_pad.send(ChannelMsg::Message(json!({ "echo": m })));
                    }
                    let _ = to_pad.send(ChannelMsg::Closed(Some("bye".into())));
                });
                Ok(Channel { send: to_calc, recv })
            })
        }
        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }
    }
    struct Pad;
    impl Module for Pad {
        fn id(&self) -> &'static str {
            "pad"
        }
        fn description(&self) -> &'static str {
            "uses calc"
        }
        fn requires(&self) -> Vec<&'static str> {
            vec!["calc"]
        }
        fn contributes(&self) -> Vec<Contribution> {
            vec![Contribution { point: "calc.units", data: json!({ "unit": "kg" }) }]
        }
        fn mcp_tools(&self) -> Vec<McpTool> {
            vec![McpTool { screen: false, name: "pad_state", group: "pad", description: "uses calc", params: json!({ "type": "object", "properties": {}, "required": [] }), risk: Risk::Read }]
        }
        fn mcp_call(&mut self, t: &str, _a: &J, h: &mut dyn Host) -> Option<McpReply> {
            if t != "pad_state" {
                return None;
            }
            let sum = h.call("calc.add", json!({ "a": 2, "b": 40 }));
            let units = h.call("calc.units", json!({}));
            let missing = h.call("calc.nope", json!({})).unwrap_err();
            let nobody = h.call("weather.today", json!({})).unwrap_err();
            let ch = h.open_channel("calc", "echo", json!({})).unwrap();
            ch.send.send(json!("hi")).unwrap();
            let echo = ch.recv.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
            drop(ch.send);
            let closed = ch.recv.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
            Some(McpReply::Done(Ok(json!({ "sum": sum.unwrap(), "units": units.unwrap(), "missing": missing, "nobody": nobody, "echo": format!("{echo:?}"), "closed": format!("{closed:?}") }))))
        }
        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }
    }
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("services");
    // Pad needs calc: refused before it is loaded.
    let err = ui.harness.state_mut().add_module(Box::new(Pad)).unwrap_err();
    assert!(err.iter().any(|e| e.contains("needs module `calc`")), "{err:?}");
    ui.harness.state_mut().add_module(Box::new(Calc::default())).unwrap();
    ui.harness.state_mut().add_module(Box::new(Pad)).unwrap();
    let v = mcp(&mut ui, "pad_state", serde_json::json!({})).unwrap();
    assert_eq!(v["sum"], 42, "{v}");
    assert_eq!(v["units"], serde_json::json!(["pad:kg"]));
    assert!(v["missing"].as_str().unwrap().contains("has no `calc.nope`"), "{v}");
    assert!(v["nobody"].as_str().unwrap().contains("no loaded module provides the service `weather`"), "{v}");
    assert!(v["echo"].as_str().unwrap().contains("echo"), "{v}");
    assert!(v["closed"].as_str().unwrap().contains("bye"), "{v}");
    assert_eq!(mcp(&mut ui, "calc_state", serde_json::json!({})).unwrap()["served"], 3);
}

/// A module serving a kind of file: completion, Go to Declaration and a say
/// in leaving the project — the hooks the database module uses for SQL files.
struct Gate {
    /// Leaving is held until the test lets it go.
    hold: bool,
    /// Go to Declaration was asked of it.
    declared: bool,
}

impl kernway::module::Module for Gate {
    fn id(&self) -> &'static str {
        "gate"
    }
    fn description(&self) -> &'static str {
        "test module: completion and declarations in .gate files, holds leaving"
    }
    fn mcp_tools(&self) -> Vec<kernway::module::McpTool> {
        vec![kernway::module::McpTool { screen: false, name: "gate_state", group: "test", description: "nothing to show", params: serde_json::json!({ "type": "object" }), risk: kernway::module::Risk::Read }]
    }
    fn completions(&mut self, tab: kernway::module::TabId, ask: &kernway::module::CompletionAsk, host: &mut dyn kernway::module::Host) -> Option<kernway::module::Completion> {
        use kernway::module::{Completion, CompletionItem};
        if !host.tab_path(tab)?.to_string_lossy().ends_with(".gate") {
            return None;
        }
        let line = host.tab_text(tab)?.lines().nth(ask.caret.0).unwrap_or("").to_string();
        let start = line[..ask.caret.1.min(line.len())].rfind(' ').map(|i| i + 1).unwrap_or(0);
        let word = &line[start..ask.caret.1.min(line.len())];
        if !(ask.explicit || (ask.typed && word.len() >= 2)) {
            return Some(if ask.open.is_some() && !ask.typed { Completion::Keep } else { Completion::Close });
        }
        let items: Vec<CompletionItem> = ["gatekeeper", "gateway", "other"]
            .iter()
            .filter(|w| w.starts_with(word))
            .map(|w| CompletionItem { label: w.to_string(), insert: w.to_string(), kind: "keyword", detail: "gate word".into() })
            .collect();
        Some(if items.is_empty() { Completion::Close } else { Completion::Show { start, items, waiting: None, explicit: ask.explicit } })
    }
    fn goto_declaration(&mut self, tab: kernway::module::TabId, host: &mut dyn kernway::module::Host) -> bool {
        if !host.tab_path(tab).is_some_and(|p| p.to_string_lossy().ends_with(".gate")) {
            return false;
        }
        self.declared = true;
        host.set_caret(tab, (1, 0), None);
        true
    }
    fn may_leave(&mut self, _leave: &kernway::module::Leave, _host: &mut dyn kernway::module::Host) -> bool {
        !self.hold
    }
    fn holds_leave(&self) -> bool {
        self.hold
    }
    fn probe(&mut self, q: &str, _args: &serde_json::Value, host: &mut dyn kernway::module::Host) -> Option<serde_json::Value> {
        match q {
            "declared" => Some(serde_json::json!(self.declared)),
            // The person agreed: let go, and go on with what was held.
            "release" => {
                self.hold = false;
                host.continue_leaving(kernway::module::Leave::Open(PathBuf::from(_args["to"].as_str()?)));
                Some(serde_json::json!(true))
            }
            _ => None,
        }
    }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

#[test]
fn a_module_completes_and_declares_in_its_files() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("gate-complete");
    ui.harness.state_mut().add_module(Box::new(Gate { hold: false, declared: false })).expect("meets the module standard");
    let proj = ui.home.join("p");
    std::fs::create_dir_all(&proj).unwrap();
    let f = proj.join("a.gate");
    std::fs::write(&f, "\nsecond line\n").unwrap();
    ui.harness.state_mut().open_folder_for_test(proj.clone());
    ui.harness.state_mut().open_file_for_test(&f);
    ui.frames(3);
    ui.harness.input_mut().events.push(egui::Event::Text("ga".into()));
    ui.frames(3);
    assert!(ui.has("gatekeeper") && ui.has("gateway"), "the module's items are listed");
    assert!(!ui.has("other"), "filtered by what was typed");
    // ↓ then Enter inserts the second one, replacing the word.
    let key = |k| egui::Event::Key { key: k, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE };
    ui.harness.input_mut().events.push(key(egui::Key::ArrowDown));
    ui.frames(1);
    ui.harness.input_mut().events.push(key(egui::Key::Enter));
    ui.frames(3);
    assert_eq!(ui.harness.state().active_text_for_test().lines().next(), Some("gateway"));
    assert!(!ui.has("gatekeeper"), "the list closed");
    // Go to Declaration is the module's in its files.
    ui.harness.state_mut().goto_declaration_for_test();
    ui.frames(2);
    assert_eq!(ui.harness.state_mut().module_probe_for_test("gate", "declared", serde_json::json!({})), Some(serde_json::json!(true)));
}

#[test]
fn a_module_holds_leaving_until_the_person_agrees() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("gate-leave");
    ui.harness.state_mut().add_module(Box::new(Gate { hold: true, declared: false })).expect("meets the module standard");
    let (a, b) = (ui.home.join("a"), ui.home.join("b"));
    std::fs::create_dir_all(&a).unwrap();
    std::fs::create_dir_all(&b).unwrap();
    ui.harness.state_mut().open_folder_for_test(a.clone());
    ui.frames(2);
    let root = |ui: &Ui| ui.harness.state().project_root_for_test().map(|p| p.file_name().unwrap().to_string_lossy().to_string());
    // Opening another folder is held: the project stays.
    ui.harness.state_mut().open_folder_for_test(b.clone());
    ui.frames(2);
    assert_eq!(root(&ui).as_deref(), Some("a"), "held by the module");
    // Closing the window is held too.
    ui.close_window();
    assert!(ui.sent(&ViewportCommand::CancelClose), "closing is held back");
    // The person agrees: the module lets go and the folder opens.
    ui.harness.state_mut().module_probe_for_test("gate", "release", serde_json::json!({ "to": b.display().to_string() }));
    ui.frames(2);
    assert_eq!(root(&ui).as_deref(), Some("b"), "opened once the module let go");
}

/// The database is a module: its tools answer through MCP like any module's
/// (`db_state`, connections, the SQL analysis), the old names say what they
/// became, and a SQL file's right-click menu gets the module's items, each
/// running `db_sql_action`.
#[test]
fn database_module_tools_and_sql_menu() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("db-module");
    // A connection made by an agent (no project: a quick session first).
    let saved = mcp(&mut ui, "db_connection_set", serde_json::json!({ "name": "ora", "type": "oracle", "host": "127.0.0.1", "port": 9, "database": "FREEPDB1", "user": "u", "password": "p" })).unwrap();
    assert_eq!(saved["saved"], "ora", "{saved}");
    let state = mcp(&mut ui, "db_state", serde_json::json!({})).unwrap();
    assert_eq!(state["connections"][0]["name"], "ora", "{state}");
    assert_eq!(state["locked"], false);
    // The static analysis of a SQL text, under the module's name; the old name points to it.
    let tables = mcp(&mut ui, "db_sql_tables", serde_json::json!({ "sql": "UPDATE stock SET qty = 0 WHERE id IN (SELECT id FROM orders)" })).unwrap();
    assert!(tables.to_string().contains("STOCK") || tables.to_string().contains("stock"), "{tables}");
    let old = mcp(&mut ui, "sql_tables", serde_json::json!({ "sql": "SELECT 1 FROM dual" })).unwrap_err();
    assert!(old.contains("db_sql_tables"), "{old}");
    // Not on a SQL file: the menu's tool says so.
    let err = mcp(&mut ui, "db_sql_action", serde_json::json!({ "action": "run" })).unwrap_err();
    assert!(err.contains("not a SQL file"), "{err}");
    // A SQL file: the editor's right-click menu has the module's items.
    let pkb = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("samples/sql-debug/oracle/order_pkg.pkb");
    ui.harness.state_mut().open_file_for_test(&pkb);
    ui.frames(4);
    ui.harness.state_mut().editor_menu_for_test();
    ui.frames(2);
    for item in ["Explain Plan", "Measure", "Compile", "Simulate…", "Go to Spec"] {
        assert!(ui.has(item), "{item} in the right-click menu");
    }
    // An item runs the module's tool: Go to Spec opens the package's other file.
    ui.click("Go to Spec");
    ui.frames(3);
    let active = ui.harness.state().active_file_for_test().unwrap();
    assert_eq!(active.extension().unwrap(), "pks", "the menu item ran db_sql_action");
}

/// Every tool the database module lists is one it answers: called with no
/// arguments each says what is missing (or answers), none is "not
/// implemented" and none takes the window down.
#[test]
fn every_database_tool_is_answered() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("db-tools");
    let mods = mcp(&mut ui, "modules", serde_json::json!({})).unwrap();
    let db = mods.as_array().unwrap().iter().find(|m| m["id"] == "db").expect("the db module is loaded").clone();
    let tools: Vec<String> = db["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().to_string()).collect();
    assert!(tools.len() >= 30, "{tools:?}");
    for t in &tools {
        let r = mcp(&mut ui, t, serde_json::json!({}));
        if let Err(e) = &r {
            assert!(!e.contains("not implemented") && !e.contains("unknown tool"), "{t}: {e}");
        }
    }
}

/// A breakpoint condition is written in the file's language: kernway checks
/// Java / Kotlin ones itself (it evaluates them), and leaves a script's
/// (`[[ $n -eq 3 ]]`) to its debugger. A refused condition leaves no
/// breakpoint behind — one that would stop every time.
#[test]
fn breakpoint_conditions_follow_the_files_language() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("bp-conditions");
    let dir = std::env::temp_dir().join(format!("kw-bpcond-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (sh, java) = (dir.join("sum.sh"), dir.join("App.java"));
    std::fs::write(&sh, "total=0\nfor n in 1 2 3; do\n  total=$((total + n))\ndone\n").unwrap();
    std::fs::write(&java, "class App {\n  void f(int n) {\n    int x = n;\n  }\n}\n").unwrap();
    let set = |ui: &mut Ui, p: &std::path::Path, line: u64, c: &str| mcp(ui, "debug_breakpoint_set", serde_json::json!({ "path": p, "line": line, "condition": c }));
    let count = |ui: &mut Ui| mcp(ui, "debug_breakpoints", serde_json::json!({})).unwrap()["breakpoints"].as_array().unwrap().len();

    let b = set(&mut ui, &sh, 3, "[[ $n -eq 3 ]]").expect("a bash condition is the debugger's to evaluate");
    assert_eq!(b["condition"], "[[ $n -eq 3 ]]");
    assert_eq!(count(&mut ui), 1);

    let e = set(&mut ui, &java, 3, "n >").unwrap_err();
    assert!(e.contains("invalid condition"), "{e}");
    assert_eq!(count(&mut ui), 1, "the refused one was not added");
    assert!(set(&mut ui, &java, 3, "n > 2 && x != 0").is_ok());
    assert_eq!(count(&mut ui), 2);
    mcp(&mut ui, "debug_breakpoints_clear", serde_json::json!({})).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

/// "Remember on this computer": unlocking keeps the project's key (never the
/// password) in the OS keychain — here the test's stand-in folder — so the
/// project opens unlocked next time; a changed password keeps working; Forget
/// makes it ask again.
#[test]
fn a_remembered_master_password_opens_the_project_unlocked() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("vault-remember");
    let proj = ui.home.join("remembered");
    let dir = proj.join(".kernway");
    std::fs::create_dir_all(&dir).unwrap();
    let pw = "lantern river coffee bicycle";
    let mut v = kernway::vault::Vault::create(pw).unwrap();
    v.doc["x"] = serde_json::json!(1);
    v.save(&dir).unwrap();
    let state = |ui: &mut Ui| mcp(ui, "vault_state", serde_json::json!({})).unwrap();
    let password = |ui: &mut Ui, text: &str| {
        let f = ui.harness.get_by_role(egui::accesskit::Role::PasswordInput);
        f.focus();
        f.type_text(text);
        ui.frames(2);
    };

    ui.harness.state_mut().open_folder_for_test(proj.clone());
    ui.frames(4);
    assert!(ui.has("Unlock Project Settings"));
    kit(&mut ui, "state", serde_json::json!({})).unwrap();
    ui.frames(3);
    let remember = kit(&mut ui, "tree", serde_json::json!({ "label": "Remember on this computer" })).unwrap();
    assert_eq!(remember["widgets"][0]["checked"], true, "on by default: {remember}");
    password(&mut ui, pw);
    ui.button("Unlock");
    assert_eq!(state(&mut ui)["status"], "unlocked");
    assert_eq!(state(&mut ui)["remembered"], true);
    let kept: Vec<_> = std::fs::read_dir(ui.home.join("keychain")).unwrap().flatten().collect();
    assert_eq!(kept.len(), 1, "one entry, in the stand-in keychain");
    assert!(!std::fs::read_to_string(kept[0].path()).unwrap().contains("lantern"), "the key, not the password");

    // Opened again: unlocked at once, no question.
    ui.harness.state_mut().open_folder_for_test(ui.home.clone());
    ui.frames(3);
    ui.harness.state_mut().open_folder_for_test(proj.clone());
    ui.frames(4);
    assert!(!ui.has("Unlock Project Settings"), "not asked");
    assert_eq!(state(&mut ui)["status"], "unlocked");

    // A new master password: the remembered key follows.
    mcp(&mut ui, "vault_change_password_dialog", serde_json::json!({})).unwrap();
    ui.frames(3);
    let new_pw = "harbour violet engine morning";
    for f in ui.harness.get_all_by_role(egui::accesskit::Role::PasswordInput) {
        f.focus();
        f.type_text(new_pw);
    }
    ui.frames(3);
    ui.button("Change");
    ui.harness.state_mut().open_folder_for_test(ui.home.clone());
    ui.frames(3);
    ui.harness.state_mut().open_folder_for_test(proj.clone());
    ui.frames(4);
    assert_eq!(state(&mut ui)["status"], "unlocked", "the remembered key was updated");

    // Forget: asked again next time.
    mcp(&mut ui, "vault_forget", serde_json::json!({})).unwrap();
    assert_eq!(state(&mut ui)["remembered"], false);
    ui.harness.state_mut().open_folder_for_test(ui.home.clone());
    ui.frames(3);
    ui.harness.state_mut().open_folder_for_test(proj.clone());
    ui.frames(4);
    assert!(ui.has("Unlock Project Settings"), "asked again");

    // Unticked: not remembered.
    let r = ui.harness.get_by_label("Remember on this computer");
    r.click();
    ui.frames(2);
    password(&mut ui, new_pw);
    ui.button("Unlock");
    assert_eq!(state(&mut ui)["status"], "unlocked");
    assert_eq!(state(&mut ui)["remembered"], false);
}



/// A folder of the Project tree opens on a click and closes on the next —
/// and a double click (two clicks) leaves it open, not closed again.
#[test]
fn a_double_click_on_a_folder_opens_it() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("tree-double-click");
    let proj = ui.home.join("tree");
    std::fs::create_dir_all(proj.join("pkg")).unwrap();
    std::fs::write(proj.join("pkg").join("inner.txt"), "x").unwrap();
    ui.harness.state_mut().open_folder_for_test(proj.clone());
    ui.frames(4);
    assert!(!ui.has("inner.txt"));
    let at = ui.rect_of("pkg").center();
    ui.frames(30);
    ui.harness.event(egui::Event::PointerMoved(at));
    ui.harness.step();
    // A person's double click: two clicks in two frames. The test's clock moves
    // 0.25 s per pass (more than one pass per step when the tree changes), so
    // egui's 0.3 s double-click window is widened to what a person's 0.2 s is.
    ui.harness.ctx.options_mut(|o| o.input_options.max_double_click_delay = 5.0);
    for _ in 0..2 {
        for pressed in [true, false] {
            ui.harness.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() });
        }
        ui.harness.step();
    }
    ui.frames(3);
    assert!(ui.has("inner.txt"), "a double click opened it");
    ui.harness.ctx.options_mut(|o| o.input_options.max_double_click_delay = 0.3);
    ui.pointer(at, egui::PointerButton::Primary);
    assert!(!ui.has("inner.txt"), "a click closes it");
}

/// The connection form is laid out like IntelliJ's: every field (and each
/// two-part row) ends on one right edge, and the longest form — SQL Server,
/// with errors under fields — fits its dialog without a scroll bar.
#[test]
fn the_connection_form_lines_up_and_fits() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("db-form-layout");
    mcp(&mut ui, "db_connection_form", serde_json::json!({ "type": "sqlserver" })).unwrap();
    ui.frames(4);
    kit(&mut ui, "state", serde_json::json!({})).unwrap();
    ui.frames(3);
    let tree = kit(&mut ui, "tree", serde_json::json!({ "window": "New Database Connection" })).unwrap();
    let widgets = tree["widgets"].as_array().unwrap();
    let rect = |w: &serde_json::Value| -> [f64; 4] { [0, 1, 2, 3].map(|i| w["rect"][i].as_f64().unwrap()) };
    let dialog = widgets.iter().find(|w| w["role"] == "Window").map(rect).expect("the dialog");
    let fields: Vec<[f64; 4]> = widgets.iter().filter(|w| ["TextInput", "PasswordInput", "ComboBox"].contains(&w["role"].as_str().unwrap())).map(rect).collect();
    assert!(fields.len() >= 10, "{tree}");
    let right = fields.iter().map(|r| r[0] + r[2]).fold(f64::MIN, f64::max);
    for r in &fields {
        let end = r[0] + r[2];
        // A text box with a combo box after it on its row is not the row's end.
        let ends_row = !fields.iter().any(|o| (o[1] - r[1]).abs() < 2.0 && o[0] > r[0]);
        if ends_row {
            assert!((end - right).abs() <= 1.0, "a field ends at {end}, the others at {right}: {tree}");
        }
    }
    let trust = widgets.iter().find(|w| w["label"].as_str().is_some_and(|l| l.starts_with("Trust the server certificate"))).map(rect).expect("SQL Server's last row");
    assert!(trust[1] + trust[3] <= dialog[1] + dialog[3] - 60.0, "the last row is above the footer, no scrolling: {trust:?} in {dialog:?}");
}


/// Main Menu ▸ Modules…: a module is turned off with its check box, kept in
/// the settings, and not loaded at the next start (the dialog says so); the
/// `modules` tool lists it as turned off.
#[test]
fn a_module_is_turned_off_in_the_modules_dialog() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("modules-off");
    ui.click("Main Menu");
    ui.click("Modules…");
    assert!(ui.has("Modules"));
    assert!(!ui.has("Restart now"));
    kit(&mut ui, "state", serde_json::json!({})).unwrap();
    ui.frames(3);
    // Further down the list: not clickable until scrolled to (as for a person).
    let far = kit(&mut ui, "click", serde_json::json!({ "label": "docker", "role": "CheckBox" }));
    assert!(far.as_ref().is_err_and(|e| e.contains("scroll to it")), "{far:?}");
    let docker_y = |ui: &mut Ui| kit(ui, "tree", serde_json::json!({ "label": "docker", "role": "CheckBox" })).unwrap()["widgets"][0]["rect"][1].as_f64().unwrap();
    for _ in a_minute() {
        if docker_y(&mut ui) < 400.0 {
            break;
        }
        kit(&mut ui, "scroll", serde_json::json!({ "x": 640, "y": 350, "dy": 150 })).unwrap();
        ui.frames(3);
    }
    kit(&mut ui, "click", serde_json::json!({ "label": "docker", "role": "CheckBox" })).unwrap();
    ui.frames(3);
    let settings = std::fs::read_to_string(kernway::settings::config_dir().unwrap().join("settings.txt")).unwrap();
    assert!(settings.contains("disabled_modules=docker"), "{settings}");
    assert!(ui.has("Restart now"), "a change: Restart now is offered");
    // Ticked again: back to how kernway started, nothing to restart for.
    kit(&mut ui, "click", serde_json::json!({ "label": "docker", "role": "CheckBox" })).unwrap();
    ui.frames(3);
    assert!(!ui.has("Restart now") && ui.has("Close"), "no change, no restart");
    assert!(!ui.has("Changes apply when kernway restarts: Restart now saves everything and opens this project again."));
    kit(&mut ui, "click", serde_json::json!({ "label": "docker", "role": "CheckBox" })).unwrap();
    ui.frames(3);
    let loaded = |ui: &mut Ui| mcp(ui, "modules", serde_json::json!({})).unwrap();
    assert!(loaded(&mut ui).as_array().unwrap().iter().any(|m| m["id"] == "docker" && m.get("loaded").is_none()), "still loaded until the restart");

    // The next start (same settings): docker is left out.
    let mut next = Ui { harness: Harness::builder().with_size(egui::vec2(1280.0, 800.0)).allow_missing_glyphs().build_eframe(|cc| App::new(cc, vec![])), home: ui.home.clone() };
    next.frames(4);
    let mods = loaded(&mut next);
    let docker = mods.as_array().unwrap().iter().find(|m| m["id"] == "docker").expect("listed");
    assert_eq!((docker["loaded"].clone(), docker["enabled"].clone()), (serde_json::json!(false), serde_json::json!(false)), "{docker}");
    assert!(mcp(&mut next, "docker_state", serde_json::json!({})).is_err(), "its tools are gone");
    // Started with docker off: that is no change, so no Restart now.
    next.click("Main Menu");
    next.click("Modules…");
    next.frames(3);
    assert!(next.has("Modules") && !next.has("Restart now"), "started that way: nothing to restart for");
    std::mem::forget(next); // the first one cleans the folder up
}

/// Choose… in a dialog: the dialog goes away, the OS picker opens a couple of
/// frames later (never over our dialog — that froze the app on macOS), and
/// the dialog comes back with the chosen path, the output following it.
#[test]
fn choose_puts_the_dialog_away_while_the_picker_is_up() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("picker");
    let proj = ui.home.join("p");
    std::fs::create_dir_all(&proj).unwrap();
    std::fs::write(proj.join("doc.xml"), "<a/>\n").unwrap();
    std::fs::write(proj.join("style.xsl"), "<xsl:stylesheet version=\"1.0\" xmlns:xsl=\"http://www.w3.org/1999/XSL/Transform\"/>\n").unwrap();
    ui.harness.state_mut().open_folder_for_test(proj.clone());
    mcp(&mut ui, "xml_transform_dialog", serde_json::json!({ "path": proj.join("doc.xml") })).unwrap();
    ui.frames(3);
    assert!(ui.has("Transform with XSLT"));
    // SAFETY: tests touching the environment hold ENV.
    unsafe { std::env::set_var("KERNWAY_PICKER", "wait") };
    let chooses = kit(&mut ui, "tree", serde_json::json!({ "label": "Choose…" })).unwrap();
    let second = &chooses["widgets"][1]["rect"];
    kit(&mut ui, "click", serde_json::json!({ "x": second[0].as_f64().unwrap() + 10.0, "y": second[1].as_f64().unwrap() + 10.0 })).unwrap();
    ui.frames(4);
    assert!(kernway::dialog::picker_pending("xml-transform") && !ui.has("Transform with XSLT"), "the dialog is away while the picker is up");
    // …and the main window stays dimmed and shut to clicks, as under the dialog.
    ui.click("Main Menu");
    ui.frames(2);
    assert!(!ui.has("Modules…"), "the main window takes no click while the picker is up");
    // The person picks the stylesheet.
    unsafe { std::env::set_var("KERNWAY_PICKER", proj.join("style.xsl")) };
    ui.frames(4);
    unsafe { std::env::remove_var("KERNWAY_PICKER") };
    assert!(ui.has("Transform with XSLT"), "back after the picker");
    let fields = kit(&mut ui, "tree", serde_json::json!({ "role": "TextInput", "window": "Transform with XSLT" })).unwrap();
    let values: Vec<String> = fields["widgets"].as_array().unwrap().iter().map(|w| w["value"].as_str().unwrap_or("").to_string()).collect();
    assert!(values.iter().any(|v| v.ends_with("style.xsl")), "the chosen stylesheet: {values:?}");
    assert!(values.iter().any(|v| v.ends_with(".xml") && v.contains("doc") && !v.ends_with("doc.xml")), "the output follows: {values:?}");
}

/// Every bottom window opens as tall as Debug's (one height for all, as in
/// IntelliJ) and keeps it, however little it shows: a terminal with one
/// prompt line used to shrink its panel to that line.
#[test]
fn bottom_windows_keep_one_height_whatever_they_show() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("bottom-height");
    let proj = ui.home.join("p");
    std::fs::create_dir_all(&proj).unwrap();
    std::fs::write(proj.join("README.md"), "# P\n").unwrap();
    ui.harness.state_mut().open_folder_for_test(proj.clone());
    ui.frames(3);
    let height = |ui: &mut Ui, title: &str| {
        let t = kit(ui, "tree", serde_json::json!({ "label": title, "role": "Label" })).unwrap();
        let top = t["widgets"].as_array().unwrap().iter().map(|w| w["rect"][1].as_f64().unwrap()).fold(f64::MAX, f64::min);
        let window_h = ui.harness.ctx.content_rect().height() as f64;
        window_h - top
    };
    for (tool, title) in [("terminal_show", "Terminal"), ("run_show", "Run")] {
        mcp(&mut ui, tool, serde_json::json!({})).unwrap();
        ui.frames(8);
        let h = height(&mut ui, title);
        eprintln!("H {title} {h} {}", kit(&mut ui, "tree", serde_json::json!({ "label": title })).unwrap());
        assert!(h > kernway::theme::BOTTOM_H as f64 * 0.9, "{title}: the bottom window is {h:.0} px tall, not ~{}", kernway::theme::BOTTOM_H);
    }
}

/// Too many tabs for the bar: no scroll bar, but ‹ › to step through them and
/// ▾ listing them all (IntelliJ). The active tab is always in view.
#[test]
fn tabs_that_overflow_have_arrows_and_a_list() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("tabs-overflow");
    let proj = ui.home.join("p");
    std::fs::create_dir_all(&proj).unwrap();
    ui.harness.state_mut().open_folder_for_test(proj.clone());
    for i in 0..15 {
        let f = proj.join(format!("a-rather-long-file-name-{i:02}.md"));
        std::fs::write(&f, "x\n").unwrap();
        ui.harness.state_mut().open_file_for_test(&f);
    }
    ui.frames(4);
    let window_w = ui.harness.ctx.content_rect().width() as f64;
    let tab = |ui: &mut Ui, name: &str| {
        let t = kit(ui, "tree", serde_json::json!({ "label": name, "role": "Tab" })).unwrap();
        let r = &t["widgets"][0]["rect"];
        (r[0].as_f64().unwrap(), r[0].as_f64().unwrap() + r[2].as_f64().unwrap())
    };
    let in_view = |(x0, x1): (f64, f64)| x0 >= 300.0 && x1 <= window_w;
    assert!(in_view(tab(&mut ui, "a-rather-long-file-name-14.md")), "the active (last opened) tab is in view: {:?}", tab(&mut ui, "a-rather-long-file-name-14.md"));
    assert!(!in_view(tab(&mut ui, "a-rather-long-file-name-00.md")), "the first one is not");
    for _ in a_minute() {
        if kit(&mut ui, "click", serde_json::json!({ "label": "Tabs before" })).is_err() {
            break; // disabled: at the start
        }
        ui.frames(2);
    }
    assert!(in_view(tab(&mut ui, "a-rather-long-file-name-00.md")), "‹ brings the first tab back: {:?}", tab(&mut ui, "a-rather-long-file-name-00.md"));
    // ▾ lists every tab; picking one makes it active (and in view).
    kit(&mut ui, "click", serde_json::json!({ "label": "All open tabs" })).unwrap();
    ui.frames(2);
    let picked = kit(&mut ui, "click", serde_json::json!({ "label": "a-rather-long-file-name-09.md", "role": "Button" }));
    assert!(picked.is_ok(), "the list has it: {picked:?}");
    ui.frames(3);
    assert!(ui.harness.state().active_title_for_test().contains("09"), "picked from the list");
    assert!(in_view(tab(&mut ui, "a-rather-long-file-name-09.md")));
}

/// The Push dialog opened straight away (menu, ⇧⌘K, an agent) without the
/// Commit window ever shown: it still names the branch and the remote push
/// really uses (the first one, not always "origin"), and with no remote it
/// says so and Push stays off.
#[test]
fn push_dialog_names_the_branch_and_the_real_remote() {
    use egui_kittest::kittest::NodeT;
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("git-push-target");
    let dir = ui.home.join("shop");
    git_repo(&dir);
    ui.harness.state_mut().open_folder_for_test(dir.clone());
    ui.frames(3);
    mcp(&mut ui, "git_push_dialog", serde_json::json!({})).unwrap();
    ui.frames(3);
    assert!(ui.has("This repository has no remote"), "no remote: said");
    let push = ui.harness.get(By::new().role(egui::accesskit::Role::Button).label("Push"));
    assert!(push.accesskit_node().is_disabled(), "nothing to push to: Push is off");
    ui.button("Cancel");
    ui.frames(2);
    let bare = ui.home.join("server.git");
    assert!(std::process::Command::new("git").args(["init", "-q", "--bare"]).arg(&bare).status().unwrap().success());
    assert!(std::process::Command::new("git").arg("-C").arg(&dir).args(["remote", "add", "company"]).arg(&bare).status().unwrap().success());
    mcp(&mut ui, "git_push_dialog", serde_json::json!({})).unwrap();
    ui.frames(3);
    assert!(ui.has("main → company/main (new: set as its upstream)"), "branch and remote named");
    assert!(ui.has("fix line three"), "the commits to push");
    let push = ui.harness.get(By::new().role(egui::accesskit::Role::Button).label("Push"));
    assert!(!push.accesskit_node().is_disabled());
}

/// "Allow agent action?" is asked the first time in a project only: Deny
/// refuses that one (the next asks again); Allow runs it and the ones
/// already waiting, and every later action in the project runs without
/// asking — kept in its workspace.json, still there when it is opened again.
#[test]
fn agent_actions_are_asked_once_per_project() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("ask-once");
    let dir = ui.home.join("proj");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.txt"), "x\n").unwrap();
    ui.harness.state_mut().open_folder_for_test(dir.clone());
    ui.frames(3);
    let echo = |n: &str| serde_json::json!({ "command": format!("echo {n}"), "wait": true });
    let got = |ui: &mut Ui, rx: &std::sync::mpsc::Receiver<Result<serde_json::Value, String>>| {
        for _ in a_minute() {
            ui.frames(1);
            if let Ok(a) = rx.try_recv() {
                return a;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("no answer");
    };
    // Deny: only that one.
    let denied = ui.harness.state_mut().mcp_call_as_agent_for_test("run_task", echo("zero"));
    ui.frames(3);
    assert!(ui.has("Allow agent action?"), "asked the first time");
    ui.button("Deny");
    assert!(got(&mut ui, &denied).is_err());
    let first = ui.harness.state_mut().mcp_call_as_agent_for_test("run_task", echo("one"));
    ui.frames(3);
    assert!(ui.has("Allow agent action?"), "denied before: asked again");
    let second = ui.harness.state_mut().mcp_call_as_agent_for_test("run_task", echo("two"));
    ui.frames(2);
    ui.button("Allow");
    assert!(got(&mut ui, &first).is_ok());
    assert!(got(&mut ui, &second).is_ok(), "the one already waiting went ahead");
    assert!(!ui.has("Allow agent action?"));
    let ws = std::fs::read_to_string(dir.join(".kernway/workspace.json")).unwrap();
    assert!(ws.contains("\"agentActionsAllowed\": true"), "{ws}");
    // Later, any action: no dialog.
    let third = ui.harness.state_mut().mcp_call_as_agent_for_test("run_task", echo("three"));
    ui.frames(3);
    assert!(!ui.has("Allow agent action?"), "not asked again");
    assert!(got(&mut ui, &third).is_ok());
    // Opened again (another project in between): still allowed; the other one asks.
    let other = ui.home.join("other");
    std::fs::create_dir_all(&other).unwrap();
    ui.harness.state_mut().open_folder_for_test(other.clone());
    ui.frames(3);
    let _o = ui.harness.state_mut().mcp_call_as_agent_for_test("run_task", echo("elsewhere"));
    ui.frames(3);
    assert!(ui.has("Allow agent action?"), "another project asks for itself");
    ui.button("Deny");
    ui.frames(2);
    ui.harness.state_mut().open_folder_for_test(dir.clone());
    ui.frames(3);
    let again = ui.harness.state_mut().mcp_call_as_agent_for_test("run_task", echo("back"));
    ui.frames(3);
    assert!(!ui.has("Allow agent action?"), "kept for the project");
    assert!(got(&mut ui, &again).is_ok());
}

/// The agent chat's permission card for one of kernway's tools: Allow once
/// in the project → the agent's next asks are answered without a card, and
/// kernway's own approval is skipped too (one setting for both).
#[cfg(unix)]
#[test]
fn chat_permission_allowed_once_is_kept_for_the_project() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("chat-dont-ask");
    let dir = ui.home.join("proj");
    std::fs::create_dir_all(&dir).unwrap();
    let log = ui.home.join("answers.txt");
    // A Claude Code stand-in: asks twice to use kernway's run_task, logs the answers.
    let fake = ui.home.join("claude");
    std::fs::write(
        &fake,
        format!(
            r#"#!/bin/sh
read first
ask() {{ echo '{{"type":"control_request","request_id":"'$1'","request":{{"subtype":"can_use_tool","tool_name":"mcp__kernway__run_task","input":{{"command":"echo hi"}},"permission_suggestions":[]}}}}'; read answer; echo "$answer" >> "{log}"; }}
ask r1
ask r2
echo '{{"type":"result","subtype":"success","duration_ms":5,"result":"done"}}'
while read x; do :; done
"#,
            log = log.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&fake, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    unsafe { std::env::set_var("KERNWAY_CLAUDE", &fake) };
    // The chat view (stream-json), not Claude Code's own CLI in a terminal.
    unsafe { std::env::set_var("KERNWAY_CLAUDE_SDK_CHAT", "1") };
    ui.harness.state_mut().open_folder_for_test(dir.clone());
    ui.frames(3);
    mcp(&mut ui, "agent_chat", serde_json::json!({ "message": "run it", "agent": "claude", "new": true })).unwrap();
    ui.wait_secs("the card", 10, |_| true);
    for _ in a_minute() {
        ui.frames(1);
        if ui.has("Allow kernway · run_task?") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(ui.has("Allow kernway · run_task?"), "asked the first time");
    assert!(ui.has("run without asking from now on"), "says what Allow means");
    ui.button("Allow");
    for _ in a_minute() {
        ui.frames(1);
        if std::fs::read_to_string(&log).unwrap_or_default().lines().count() >= 2 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    unsafe { std::env::remove_var("KERNWAY_CLAUDE") };
    unsafe { std::env::remove_var("KERNWAY_CLAUDE_SDK_CHAT") };
    let answers = std::fs::read_to_string(&log).unwrap_or_default();
    assert_eq!(answers.lines().count(), 2, "both asks answered: {answers}");
    assert!(answers.lines().all(|l| l.contains("\"behavior\":\"allow\"")), "{answers}");
    assert!(ui.has("Allowed without asking (this project): run_task"), "the second ask: no card");
    assert!(std::fs::read_to_string(dir.join(".kernway/workspace.json")).unwrap().contains("\"agentActionsAllowed\": true"));
    // kernway's own approval of run_task: skipped as well.
    let rx = ui.harness.state_mut().mcp_call_as_agent_for_test("run_task", serde_json::json!({ "command": "echo x", "wait": true }));
    ui.frames(3);
    assert!(!ui.has("Allow agent action?"));
    for _ in a_minute() {
        ui.frames(1);
        if let Ok(r) = rx.try_recv() {
            assert!(r.is_ok());
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("run_task did not run");
}

/// "Agent · auto": Claude Code runs in its auto mode (and tells its kernway
/// MCP server so), its permission asks are answered by themselves, and a Run
/// action from an agent in auto mode starts without kernway's approval —
/// while the same action from another agent still asks.
#[cfg(unix)]
#[test]
fn agent_auto_mode_does_everything_without_asking() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("agent-auto");
    let dir = ui.home.join("proj");
    std::fs::create_dir_all(&dir).unwrap();
    let log = ui.home.join("seen.txt");
    let fake = ui.home.join("claude");
    std::fs::write(
        &fake,
        format!(
            r#"#!/bin/sh
echo "args: $*" >> "{log}"
echo "env: $KERNWAY_AGENT_AUTO" >> "{log}"
read first
echo '{{"type":"control_request","request_id":"r1","request":{{"subtype":"can_use_tool","tool_name":"mcp__kernway__debug_start","input":{{}},"permission_suggestions":[]}}}}'
read answer; echo "answer: $answer" >> "{log}"
echo '{{"type":"result","subtype":"success","duration_ms":5,"result":"done"}}'
while read x; do :; done
"#,
            log = log.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&fake, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    unsafe { std::env::set_var("KERNWAY_CLAUDE", &fake) };
    // The chat view (stream-json), not Claude Code's own CLI in a terminal.
    unsafe { std::env::set_var("KERNWAY_CLAUDE_SDK_CHAT", "1") };
    ui.harness.state_mut().open_folder_for_test(dir.clone());
    ui.frames(3);
    mcp(&mut ui, "agent_chat", serde_json::json!({ "message": "debug it", "agent": "claude", "new": true, "mode": "auto" })).unwrap();
    // (A whole line: it is there before its text is.)
    ui.until(|_| std::fs::read_to_string(&log).unwrap_or_default().lines().any(|l| l.starts_with("answer: {") && l.ends_with('}')));
    unsafe { std::env::remove_var("KERNWAY_CLAUDE") };
    let seen = std::fs::read_to_string(&log).unwrap_or_default();
    assert!(seen.contains("--permission-mode auto"), "{seen}");
    assert!(seen.contains("env: 1"), "its MCP server is told: {seen}");
    assert!(seen.contains("answer:") && seen.contains("\"behavior\":\"allow\""), "answered by itself: {seen}");
    ui.frames(2);
    assert!(!ui.has("Allow kernway · debug_start?"), "no card");
    assert!(ui.has("Allowed (auto mode): debug_start"));
    // kernway's approval: not for an agent in auto mode …
    let echo = serde_json::json!({ "command": "echo x", "wait": true });
    let rx = ui.harness.state_mut().mcp_call_from_agent_for_test("run_task", echo.clone(), true);
    ui.frames(3);
    assert!(!ui.has("Allow agent action?"), "auto: not asked");
    let mut ok = false;
    ui.until(|_| rx.try_recv().is_ok_and(|r| {
        ok = r.is_ok();
        true
    }));
    assert!(ok, "ran");
    // … but still for one that is not.
    let _rx = ui.harness.state_mut().mcp_call_from_agent_for_test("run_task", echo, false);
    ui.frames(3);
    assert!(ui.has("Allow agent action?"), "another agent still asks");
    ui.button("Deny");
    ui.frames(2);
    unsafe { std::env::remove_var("KERNWAY_CLAUDE_SDK_CHAT") };
}

/// Two open files with the same name (`data.csv`, `bad/data.csv`): each tab
/// says which folder it is in, as IntelliJ does; a unique name says nothing more.
#[test]
fn tabs_with_the_same_name_show_their_folder() {
    use egui_kittest::kittest::NodeT;
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("same-name");
    let dir = ui.home.join("shop");
    std::fs::create_dir_all(dir.join("bad")).unwrap();
    std::fs::write(dir.join("data.csv"), "a,b\n1,2\n").unwrap();
    std::fs::write(dir.join("bad/data.csv"), "a,b\n1\n").unwrap();
    std::fs::write(dir.join("order.json"), "{}\n").unwrap();
    ui.harness.state_mut().open_folder_for_test(dir.clone());
    ui.frames(2);
    for f in ["data.csv", "bad/data.csv", "order.json"] {
        mcp(&mut ui, "open_file", serde_json::json!({ "path": f })).unwrap();
    }
    ui.frames(3);
    let labels: Vec<String> = ui.harness.query_all(By::new().role(egui::accesskit::Role::Tab)).map(|n| n.accesskit_node().label().unwrap_or_default()).collect();
    assert!(labels.iter().any(|l| l == "data.csv — shop"), "the root one: the project's folder: {labels:?}");
    assert!(labels.iter().any(|l| l == "data.csv — bad"), "{labels:?}");
    assert!(labels.iter().any(|l| l == "order.json"), "a unique name has no folder: {labels:?}");
}

/// A table in the Markdown preview: each cell on one line, words whole
/// (cells used to wrap while the table measured its columns: "Modu/le").
#[test]
fn markdown_tables_keep_their_words_whole() {
    use egui_kittest::kittest::NodeT;
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("md-table");
    let dir = ui.home.join("docs");
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join("README.md");
    std::fs::write(&f, "# Tour\n\n| Module | File |\n|---|---|\n| CSV | `data.csv` |\n| HTTP | `api.http` |\n").unwrap();
    ui.harness.state_mut().open_folder_for_test(dir.clone());
    ui.harness.state_mut().open_file_for_test(&f);
    mcp(&mut ui, "markdown_set_view", serde_json::json!({ "view": "Preview", "path": f.display().to_string() })).unwrap();
    ui.frames(4);
    for word in ["Module", "File", "CSV", "HTTP"] {
        let n = ui.harness.get_by_label(word);
        let h = n.rect().height();
        assert!(h < 24.0, "{word} is on one line ({h} px high)");
        let _ = n.accesskit_node();
    }
}

/// A Markdown file changed on disk and reloaded: the preview shows the new
/// text. A reloaded file is a new document, and versions used to restart at
/// 0, so the preview's cache (kept per version) still showed the old text.
#[test]
fn markdown_preview_follows_a_file_reloaded_from_disk() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("md-reload");
    let dir = ui.home.join("docs");
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join("notes.md");
    std::fs::write(&f, "# Before\n").unwrap();
    ui.harness.state_mut().open_folder_for_test(dir.clone());
    ui.harness.state_mut().open_file_for_test(&f);
    mcp(&mut ui, "markdown_set_view", serde_json::json!({ "view": "Preview", "path": f.display().to_string() })).unwrap();
    ui.frames(4);
    let blocks = |ui: &mut Ui| mcp(ui, "markdown_state", serde_json::json!({})).unwrap()["active"]["blocks"].clone();
    assert_eq!(blocks(&mut ui), serde_json::json!(["# Before"]));
    std::fs::write(&f, "# After\n").unwrap();
    // Opening it again finds it changed on disk and reloads it.
    ui.harness.state_mut().open_file_for_test(&f);
    ui.frames(4);
    assert_eq!(blocks(&mut ui), serde_json::json!(["# After"]), "the preview shows the reloaded text");
}

/// Opening another project closes the files of the one left (saved first),
/// and they come back when it is opened again.
#[test]
fn opening_another_project_closes_the_files_of_the_one_left() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("switch-project");
    let a = ui.home.join("shop");
    let b = ui.home.join("tour");
    std::fs::create_dir_all(&a).unwrap();
    std::fs::create_dir_all(&b).unwrap();
    std::fs::write(a.join("order.json"), "{}\n").unwrap();
    std::fs::write(b.join("api.http"), "GET http://x\n").unwrap();
    ui.harness.state_mut().open_folder_for_test(a.clone());
    mcp(&mut ui, "open_file", serde_json::json!({ "path": "order.json" })).unwrap();
    ui.frames(2);
    ui.harness.state_mut().open_folder_for_test(b.clone());
    mcp(&mut ui, "open_file", serde_json::json!({ "path": "api.http" })).unwrap();
    ui.frames(2);
    let tabs = |ui: &mut Ui| -> Vec<String> { mcp(ui, "app_state", serde_json::json!({})).unwrap()["tabs"].as_array().unwrap().iter().filter_map(|t| t["path"].as_str().map(|p| p.rsplit('/').next().unwrap().to_string())).collect() };
    assert_eq!(tabs(&mut ui), ["api.http"], "only the open project's files");
    // What the project has open in the modules: a terminal, a task's output.
    unsafe { std::env::set_var("KERNWAY_SHELL", "/bin/sh") };
    mcp(&mut ui, "terminal_open", serde_json::json!({})).unwrap();
    mcp(&mut ui, "run_task", serde_json::json!({ "command": "echo from-tour", "wait": true })).unwrap();
    let state = |ui: &mut Ui, tool: &str| mcp(ui, tool, serde_json::json!({})).unwrap();
    assert_eq!(state(&mut ui, "terminal_state")["sessions"].as_array().unwrap().len(), 1);
    // The same project opened again: nothing is lost.
    ui.harness.state_mut().open_folder_for_test(b.clone());
    ui.frames(3);
    assert_eq!(state(&mut ui, "terminal_state")["sessions"].as_array().unwrap().len(), 1, "same project: its terminal goes on");
    assert!(state(&mut ui, "run_output")["lines"].to_string().contains("from-tour") || state(&mut ui, "run_output").to_string().contains("from-tour"));
    // Another project: none of it comes along.
    ui.harness.state_mut().open_folder_for_test(a.clone());
    ui.frames(3);
    assert_eq!(tabs(&mut ui), ["order.json"], "its files back from its workspace");
    assert_eq!(state(&mut ui, "terminal_state")["sessions"].as_array().unwrap().len(), 0, "the other project's shells closed");
    assert!(!state(&mut ui, "run_output").to_string().contains("from-tour"), "the other project's output is gone");
    assert_eq!(state(&mut ui, "git_state")["repository"], serde_json::Value::Null, "no repository of the other project");
}

/// Purpose: the connection form's "Through SSH" row — the form view of a
/// connection's `ssh` (its file view is "ssh": "<host>"). Input: a project
/// first without, then with a Remote Host. Expected: without hosts the row
/// is off, saying where to add one; with one, picking it and saving keeps
/// `ssh` on the connection, the form shows it again, and the row lines up
/// with the other fields.
#[test]
fn a_connection_goes_through_a_remote_host_picked_in_its_form() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("db-through-ssh");
    // Settings unlocked (typed, as a person does), so hosts can exist.
    let proj = ui.home.join("through-ssh");
    std::fs::create_dir_all(proj.join(".kernway")).unwrap();
    let pw = "river lantern coffee bicycle";
    kernway::vault::Vault::create(pw).unwrap().save(&proj.join(".kernway")).unwrap();
    ui.harness.state_mut().open_folder_for_test(proj);
    ui.frames(4);
    let f = ui.harness.get_by_role(egui::accesskit::Role::PasswordInput);
    f.focus();
    f.type_text(pw);
    ui.frames(2);
    ui.click("Unlock");
    ui.frames(4);
    // The Through SSH box: a combo box showing its choice.
    let ssh_box_in = |ui: &mut Ui, window: &str| -> serde_json::Value {
        let t = kit(ui, "tree", serde_json::json!({ "window": window, "role": "ComboBox" })).unwrap();
        t["widgets"].as_array().unwrap().iter().find(|w| w["value"] == "— directly —" || w["value"] == "box").cloned().unwrap_or_default()
    };
    let ssh_box = |ui: &mut Ui| ssh_box_in(ui, "New Database Connection");
    let directly = |ui: &mut Ui| ssh_box(ui);
    // No Remote Host yet: the row is there, off.
    mcp(&mut ui, "db_connection_form", serde_json::json!({ "type": "postgres" })).unwrap();
    ui.frames(4);
    let row = directly(&mut ui);
    assert_eq!(row["disabled"], true, "nothing to pick: {row}");
    ui.harness.key_press(egui::Key::Escape);
    ui.frames(3);
    // A host; the form again: the row is on, and picking it is kept.
    mcp(&mut ui, "ssh_host_set", serde_json::json!({ "name": "box", "host": "10.0.0.5", "user": "ops", "auth": "agent" })).unwrap();
    mcp(&mut ui, "db_connection_form", serde_json::json!({ "type": "postgres", "name": "behind", "host": "db.internal", "port": 5432, "database": "shop", "user": "app" })).unwrap();
    ui.frames(4);
    assert_eq!(directly(&mut ui)["disabled"], false, "a host to pick");
    let r = directly(&mut ui)["rect"].clone();
    let (x, y) = (r[0].as_f64().unwrap() + r[2].as_f64().unwrap() / 2.0, r[1].as_f64().unwrap() + r[3].as_f64().unwrap() / 2.0);
    kit(&mut ui, "click", serde_json::json!({ "x": x, "y": y })).unwrap();
    ui.frames(3);
    kit(&mut ui, "click", serde_json::json!({ "label": "box", "role": "Button" })).or_else(|_| kit(&mut ui, "click", serde_json::json!({ "label": "box" }))).unwrap();
    ui.frames(3);
    assert_eq!(ssh_box(&mut ui)["value"], "box", "picked");
    // Its row lines up with the other fields.
    let tree = kit(&mut ui, "tree", serde_json::json!({ "window": "New Database Connection" })).unwrap();
    let ends: Vec<f64> = tree["widgets"].as_array().unwrap().iter().filter(|w| ["TextInput", "ComboBox"].contains(&w["role"].as_str().unwrap_or(""))).map(|w| w["rect"][0].as_f64().unwrap() + w["rect"][2].as_f64().unwrap()).collect();
    let right = ends.iter().cloned().fold(f64::MIN, f64::max);
    let ssh = tree["widgets"].as_array().unwrap().iter().find(|w| w["value"] == "box" && w["role"] == "ComboBox").map(|w| w["rect"][0].as_f64().unwrap() + w["rect"][2].as_f64().unwrap()).expect("the Through SSH box shows box");
    assert!((ssh - right).abs() <= 1.0, "Through SSH ends with the other fields ({ssh} vs {right})");
    ui.click("OK");
    ui.frames(4);
    let c = mcp(&mut ui, "db_connections", serde_json::json!({})).unwrap();
    let saved = c["connections"].as_array().unwrap().iter().find(|x| x["name"] == "behind").cloned().expect("saved");
    assert_eq!(saved["ssh"], "box", "{saved}");
    // Edit: the form shows it again.
    mcp(&mut ui, "db_connection_form", serde_json::json!({ "name": "behind" })).unwrap();
    ui.frames(4);
    assert_eq!(ssh_box_in(&mut ui, "Edit Database Connection")["value"], "box", "shown again");
}

/// Purpose: the toolbar's Run/Debug configuration picker is a combo box for
/// screen readers and flows (it was "Unknown": a flow could not find it),
/// named for what it picks, with the chosen configuration as its value.
/// Input: a project with two configurations; the picker opened and the second
/// one clicked. Expected: value "First", then "Second" — and the Debug
/// button names the one chosen.
#[test]
fn the_run_configuration_picker_is_a_combo_box_showing_the_chosen_one() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("cfgpicker");
    let dir = ui.home.join("picker");
    std::fs::create_dir_all(dir.join(".kernway")).unwrap();
    std::fs::write(dir.join("a.sh"), "echo a\n").unwrap();
    let cfg = |n: &str| serde_json::json!({ "name": n, "type": "shell", "request": "launch", "program": dir.join("a.sh"), "target": "local" });
    std::fs::write(dir.join(".kernway/launch.json"), serde_json::json!({ "version": "0.2.0", "configurations": [cfg("First"), cfg("Second")] }).to_string()).unwrap();
    ui.harness.state_mut().open_folder_for_test(dir.clone());
    ui.frames(3);
    let picker = |ui: &mut Ui| -> serde_json::Value {
        let t = kit(ui, "tree", serde_json::json!({ "role": "ComboBox", "contains": "Run/Debug Configurations" })).unwrap();
        t["widgets"].as_array().and_then(|w| w.first()).cloned().unwrap_or_else(|| panic!("no Run/Debug Configurations combo box: {t}"))
    };
    let p = picker(&mut ui);
    assert_eq!(p["value"], "First", "the chosen configuration is the combo box's value: {p}");
    ui.harness.get_by(|n| n.role() == egui::accesskit::Role::ComboBox && n.label().as_deref() == Some("Run/Debug Configurations")).click();
    ui.frames(3);
    ui.harness.get_by_label("Second").click();
    ui.frames(3);
    assert_eq!(picker(&mut ui)["value"], "Second", "picking another one changes it");
    ui.harness.get_by(|n| n.role() == egui::accesskit::Role::Button && n.label().is_some_and(|l| l.starts_with("Debug 'Second'")));
}

/// Purpose: File ▸ Open Recent lists the projects opened before, newest
/// first, and opens one with a click (it was missing: only Open Folder…).
/// Input: three folders opened one after the other, one of them then deleted.
/// Expected: the two others listed (the open one marked "(open)", not
/// clickable); the deleted one marked missing, and a click takes it off the
/// list; clicking "alpha" opens alpha; the list survives a restart (the
/// settings file).
#[test]
fn file_open_recent_lists_and_reopens_previous_projects() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("recent");
    let dirs: Vec<std::path::PathBuf> = ["alpha", "beta", "gone", "gamma"].iter().map(|n| ui.home.join("projects").join(n)).collect();
    for d in &dirs {
        std::fs::create_dir_all(d).unwrap();
        std::fs::write(d.join("README.md"), "x\n").unwrap();
        ui.harness.state_mut().open_folder_for_test(d.clone());
        ui.frames(2);
    }
    std::fs::remove_dir_all(&dirs[2]).unwrap();
    ui.click("Main Menu");
    ui.harness.get_by_label("File").hover();
    ui.frames(4);
    ui.harness.get_by_label("Open Recent").hover();
    ui.frames(4);
    assert!(ui.has("gamma  (open)"), "the open project is marked");
    assert!(ui.has("alpha") && ui.has("beta"));
    ui.harness.get_by_label("gone  (missing — click to remove)").click();
    ui.frames(4);
    let saved = |ui: &Ui| -> Vec<String> {
        let _ = ui;
        let t = std::fs::read_to_string(kernway::settings::config_dir().unwrap().join("settings.txt")).unwrap();
        t.lines().filter_map(|l| l.strip_prefix("recent_project=")).map(String::from).collect()
    };
    assert!(!saved(&ui).iter().any(|p| p.ends_with("projects/gone")), "the missing one is off the list: {:?}", saved(&ui));
    ui.click("Main Menu");
    ui.harness.get_by_label("File").hover();
    ui.frames(4);
    ui.harness.get_by_label("Open Recent").hover();
    ui.frames(4);
    assert!(!ui.has("gone  (missing — click to remove)"), "and off the menu");
    ui.harness.get_by_label("alpha").click();
    ui.frames(4);
    // File ▸ Open Projects In is "Ask Each Time" by default: this window.
    assert!(ui.has("This Window"), "asks where to open it");
    ui.harness.get_by_label("This Window").click();
    ui.frames(4);
    let settings = std::fs::read_to_string(kernway::settings::config_dir().unwrap().join("settings.txt")).unwrap();
    let recent: Vec<&str> = settings.lines().filter_map(|l| l.strip_prefix("recent_project=")).collect();
    // (macOS writes the real path: /private/var/… for /var/….)
    assert!(recent.first().is_some_and(|p| p.ends_with("projects/alpha")), "alpha reopened, first now: {recent:?}");
    assert_eq!(recent.len(), 3, "each once, the missing one gone: {recent:?}");
}

/// Purpose: a picture pasted into the agent chat goes with the message (it
/// could not be pasted). Input: a project, the Agent window, its message box
/// focused, a pasted picture (⌘V with a screenshot on the clipboard).
/// Expected: a "picture pasted-….png" chip, the PNG kept in
/// .kernway/agent/images/; × on the chip takes it off.
#[test]
fn a_picture_pasted_into_the_agent_chat_is_attached() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    // The chat view (other agents; Claude Code in it via its stream-json mode).
    let mut ui = Ui::start("paste-picture");
    unsafe { std::env::set_var("KERNWAY_CLAUDE_SDK_CHAT", "1") };
    let dir = ui.home.join("proj");
    std::fs::create_dir_all(&dir).unwrap();
    ui.harness.state_mut().open_folder_for_test(dir.clone());
    ui.frames(3);
    mcp(&mut ui, "agent_show", serde_json::json!({})).unwrap();
    ui.frames(4);
    let input = ui.harness.get_by(|n| n.role() == egui::accesskit::Role::MultilineTextInput);
    input.click();
    ui.frames(2);
    let img = egui::ColorImage::new([4, 3], vec![egui::Color32::RED; 12]);
    ui.harness.event(egui::Event::PasteImage(std::sync::Arc::new(img)));
    ui.frames(3);
    let saved: Vec<_> = std::fs::read_dir(dir.join(".kernway/agent/images")).map(|d| d.flatten().map(|e| e.path()).collect()).unwrap_or_default();
    assert_eq!(saved.len(), 1, "the picture is kept in the project: {saved:?}");
    let name = saved[0].file_name().unwrap().to_string_lossy().into_owned();
    assert!(name.ends_with(".png"));
    let chip = format!("picture {name}");
    assert!(ui.has(&chip), "a chip shows it");
    ui.click(&chip);
    ui.frames(2);
    assert!(!ui.has(&chip), "× takes it off the message");
    unsafe { std::env::remove_var("KERNWAY_CLAUDE_SDK_CHAT") };
}

/// Purpose: an old agent-chat conversation can be deleted (it could not), by
/// its × or by right-click ▸ Delete; and the send button does not sit on the
/// pickers (it was drawn over "Medium effort"). Input: a project with two
/// saved conversations; the Agent window. Expected: × at the right of each
/// conversation; right-click shows Delete and it removes that conversation's
/// file; × removes the other; the send button's rect overlaps no combo box.
/// (The last line staying in view is checked in the real app: the panel's
/// bottom edge is not visible to this harness.)
#[test]
fn agent_chat_conversations_are_deleted_and_send_sits_apart() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    // The chat view (other agents; Claude Code in it via its stream-json mode).
    let mut ui = Ui::start("agent-sessions");
    unsafe { std::env::set_var("KERNWAY_CLAUDE_SDK_CHAT", "1") };
    let dir = ui.home.join("proj");
    let saved = dir.join(".kernway/agent");
    std::fs::create_dir_all(&saved).unwrap();
    for (f, t) in [("100.json", "first question"), ("200.json", "second question")] {
        std::fs::write(saved.join(f), serde_json::json!({ "title": t, "agent": "claude", "items": [{ "user": t }], "updated": 1 }).to_string()).unwrap();
    }
    ui.harness.state_mut().open_folder_for_test(dir.clone());
    ui.frames(3);
    mcp(&mut ui, "agent_show", serde_json::json!({})).unwrap();
    ui.frames(4);
    assert!(ui.has("first question") && ui.has("second question"), "both listed");
    let rect = |ui: &mut Ui, q: serde_json::Value| -> egui::Rect {
        let w = kit(ui, "tree", q.clone()).unwrap();
        let a: Vec<f32> = w["widgets"][0]["rect"].as_array().unwrap_or_else(|| panic!("none: {q}")).iter().map(|x| x.as_f64().unwrap() as f32).collect();
        egui::Rect::from_min_size(egui::pos2(a[0], a[1]), egui::vec2(a[2], a[3]))
    };
    // The panel keeps its width frame after frame (a row as wide as the panel made
    // it grow until it filled the window, and it could not be dragged back).
    let before = rect(&mut ui, serde_json::json!({ "contains": "Delete this conversation" })).max.x - rect(&mut ui, serde_json::json!({ "contains": "second question" })).min.x;
    ui.frames(60);
    let after = rect(&mut ui, serde_json::json!({ "contains": "Delete this conversation" })).max.x - rect(&mut ui, serde_json::json!({ "contains": "second question" })).min.x;
    assert!((after - before).abs() < 1.0, "the chat panel grew from {before} to {after} px");
    // × at the right of its conversation, not before it.
    let title = rect(&mut ui, serde_json::json!({ "contains": "second question" }));
    let del = rect(&mut ui, serde_json::json!({ "contains": "Delete this conversation" }));
    assert!(del.min.x >= title.max.x - 1.0, "× right of the title: {del:?} vs {title:?}");
    // Right-click ▸ Delete.
    ui.harness.get_by(|n| n.label().is_some_and(|l| l.starts_with("first question"))).click_secondary();
    ui.frames(3);
    ui.click("Delete");
    ui.frames(3);
    assert!(!saved.join("100.json").exists(), "right-click ▸ Delete removed it");
    assert!(!ui.has("first question"));
    // × on the other.
    ui.click("Delete this conversation");
    ui.frames(3);
    assert!(!saved.join("200.json").exists(), "× removed it");
    // The send button stands apart from the pickers.
    let send = kit(&mut ui, "tree", serde_json::json!({ "contains": "Send (Enter)" })).unwrap()["widgets"][0]["rect"].clone();
    let combos = kit(&mut ui, "tree", serde_json::json!({ "role": "ComboBox" })).unwrap();
    let r = |v: &serde_json::Value| { let a: Vec<f32> = v.as_array().unwrap().iter().map(|x| x.as_f64().unwrap() as f32).collect(); egui::Rect::from_min_size(egui::pos2(a[0], a[1]), egui::vec2(a[2], a[3])) };
    let s = r(&send);
    for c in combos["widgets"].as_array().unwrap() {
        assert!(!r(&c["rect"]).intersects(s), "the send button is drawn over {}", c["label"]);
    }
    unsafe { std::env::remove_var("KERNWAY_CLAUDE_SDK_CHAT") };
}

/// Purpose: the Events window's toolbar never draws one control over another
/// (in a narrow window "Follow" was covered by the right group). Input: the
/// Events window in a window 760 px wide. Expected: Follow, the filter and
/// the event filters overlap none of the right group (count, Probes…, Log
/// file, Clear); they wrap below instead.
#[test]
fn the_events_toolbar_wraps_instead_of_overlapping() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("events-narrow");
    ui.harness.set_size(egui::vec2(760.0, 900.0));
    ui.frames(3);
    mcp(&mut ui, "show_tool_window", serde_json::json!({ "name": "debug-events" })).unwrap();
    ui.frames(4);
    let rect = |ui: &mut Ui, q: serde_json::Value| -> egui::Rect {
        let w = kit(ui, "tree", q.clone()).unwrap();
        let a: Vec<f32> = w["widgets"][0]["rect"].as_array().unwrap_or_else(|| panic!("none: {q}")).iter().map(|x| x.as_f64().unwrap() as f32).collect();
        egui::Rect::from_min_size(egui::pos2(a[0], a[1]), egui::vec2(a[2], a[3]))
    };
    let right: Vec<egui::Rect> = ["events", "Probes…", "Log file", "Clear"].iter().map(|l| rect(&mut ui, serde_json::json!({ "contains": l }))).collect();
    for l in ["Follow", "Would change", "Commands"] {
        let r = rect(&mut ui, serde_json::json!({ "contains": l }));
        for o in &right {
            assert!(!r.intersects(*o), "{l} {r:?} is drawn over {o:?}");
        }
    }
}

/// Purpose: opening the Events window keeps the window's layout (seen
/// broken: the editor squeezed to a strip at the top, the Events filters
/// floating in the middle of an empty area, no list). Input: a project with
/// a file open, the Events window shown from the tool strip. Expected: the
/// window stays under the editor at its place (its title where the Terminal's
/// would be, the editor's tab at the top); the filters sit right under its
/// title, not in the middle of it.
#[test]
fn the_events_window_keeps_the_layout() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("events-layout");
    ui.harness.set_size(egui::vec2(1400.0, 900.0));
    let proj = ui.home.join("evl");
    std::fs::create_dir_all(&proj).unwrap();
    let f = proj.join("orders.txt");
    std::fs::write(&f, "one\n").unwrap();
    ui.harness.state_mut().open_folder_for_test(proj.clone());
    ui.frames(3);
    ui.harness.state_mut().open_file_for_test(&f);
    ui.frames(3);
    mcp(&mut ui, "show_tool_window", serde_json::json!({ "name": "debug-events" })).unwrap();
    ui.frames(8);
    let expand = "Expand: fill the whole window (Collapse puts it back)";
    let title_y = ui.harness.query_all(By::new().role(egui::accesskit::Role::Button).label(expand)).map(|n| n.rect().top()).fold(f32::MIN, f32::max);
    assert!(title_y > 450.0, "the Events window took the editor's room: its title at y={title_y}");
    let tab = ui.harness.query_all_by_label_contains("orders.txt").filter(|n| n.rect().top() < 200.0).count();
    assert!(tab > 0, "the editor's tab is still at the top");
    let all = ui.harness.query_all_by_label("All").map(|n| n.rect().top()).fold(f32::MIN, f32::max);
    assert!(all > title_y && all - title_y < 60.0, "the filters right under the title ({title_y}), not floating: y={all}");
}

/// Messages written while the agent works are kept, not refused (as in
/// Claude Code and claude.ai): Enter queues them, they show under the
/// transcript as queued, and when the turn ends they go as one message.
/// Input: a Claude Code stand-in that holds its first turn until told; two
/// messages typed meanwhile. Expected: the stand-in's second message holds
/// both, in order, after the first turn ended — not before.
#[cfg(unix)]
#[test]
fn chat_queues_messages_while_the_agent_works() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("chat-queue");
    let dir = ui.home.join("proj");
    std::fs::create_dir_all(&dir).unwrap();
    let log = ui.home.join("got.txt");
    let go = ui.home.join("go");
    let fake = ui.home.join("claude");
    std::fs::write(
        &fake,
        format!(
            r#"#!/bin/sh
read first
echo "first: $first" >> "{log}"
while [ ! -f "{go}" ]; do sleep 0.05; done
echo '{{"type":"result","subtype":"success","duration_ms":5,"result":"done"}}'
read -r second
printf "second: %s\n" "$second" >> "{log}"
echo '{{"type":"result","subtype":"success","duration_ms":5,"result":"done"}}'
while read x; do :; done
"#,
            log = log.display(),
            go = go.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&fake, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    unsafe { std::env::set_var("KERNWAY_CLAUDE", &fake) };
    // The chat view (stream-json), not Claude Code's own CLI in a terminal.
    unsafe { std::env::set_var("KERNWAY_CLAUDE_SDK_CHAT", "1") };
    ui.harness.state_mut().open_folder_for_test(dir.clone());
    ui.frames(3);
    mcp(&mut ui, "agent_chat", serde_json::json!({ "message": "one", "agent": "claude", "new": true })).unwrap();
    for _ in a_minute() {
        ui.frames(1);
        if std::fs::read_to_string(&log).unwrap_or_default().contains("first:") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    // The turn is under way: type two messages, Enter after each.
    mcp(&mut ui, "agent_show", serde_json::json!({})).unwrap();
    ui.frames(3);
    let inputs: Vec<_> = ui.harness.query_all(By::new().role(egui::accesskit::Role::MultilineTextInput)).collect();
    assert_eq!(inputs.len(), 1, "only the chat's message box");
    inputs[0].click();
    ui.frames(2);
    for m in ["two", "three"] {
        ui.type_text(m);
        ui.key(egui::Key::Enter);
    }
    ui.frames(3);
    assert!(ui.has("Queued — sent when this turn ends"), "shown as queued");
    assert!(ui.has("three"), "the queued text is shown");
    std::thread::sleep(std::time::Duration::from_millis(300));
    ui.frames(3);
    assert!(!std::fs::read_to_string(&log).unwrap_or_default().contains("second:"), "nothing sent before the turn ends");
    std::fs::write(&go, "").unwrap();
    for _ in a_minute() {
        ui.frames(1);
        if std::fs::read_to_string(&log).unwrap_or_default().contains("second:") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    unsafe { std::env::remove_var("KERNWAY_CLAUDE") };
    unsafe { std::env::remove_var("KERNWAY_CLAUDE_SDK_CHAT") };
    let got = std::fs::read_to_string(&log).unwrap_or_default();
    let second = got.lines().find(|l| l.starts_with("second:")).unwrap_or_else(|| panic!("the queue was not sent: {got}"));
    assert!(second.contains(r"two\n\nthree"), "both queued messages, in order, as one: {second}");
    ui.frames(3);
    assert!(!ui.has("Queued — sent when this turn ends"), "the queue is empty again");
}

/// Purpose: the Agent window is Claude Code itself — one conversation,
/// reachable from the phone / claude.ai from the start — not a chat with
/// sessions. Input: a project that had a Claude Code conversation; a stand-in
/// `claude` that logs its arguments and every byte it is sent; the Agent
/// window opened; a picture pasted (⌘V); a message sent through agent_chat.
/// Expected: started with `--continue --remote-control <name>` and no
/// `--permission-mode` (it shows and changes its mode itself); no Sessions /
/// New chat / Remote Control buttons; its screen in the window; the pasted
/// picture reaches it as Ctrl+V (Claude Code then reads the clipboard); the
/// message is typed and submitted.
#[cfg(unix)]
#[test]
fn agent_window_is_claude_code_with_remote_control() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("agent-cli");
    let dir = ui.home.join("proj");
    std::fs::create_dir_all(&dir).unwrap();
    let dir = dir.canonicalize().unwrap();
    // The folder's last conversation, where Claude Code keeps it.
    let key: String = dir.to_string_lossy().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    let convs = ui.home.join(".claude/projects").join(key);
    std::fs::create_dir_all(&convs).unwrap();
    std::fs::write(convs.join("abc.jsonl"), "{}\n").unwrap();
    let args = ui.home.join("args.txt");
    let got = ui.home.join("got.bin");
    let fake = ui.home.join("claude");
    std::fs::write(
        &fake,
        format!(
            r#"#!/bin/sh
printf '%s\n' "$*" >> "{args}"
# (kernway also runs it headless once to list the models: that run ends here.)
case "$*" in *--remote-control*) ;; *) exit 0 ;; esac
stty raw -echo
printf 'STAND-IN CLAUDE READY\r\n────────\r\n❯ \r\n'
exec cat > "{got}"
"#,
            args = args.display(),
            got = got.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&fake, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    unsafe { std::env::set_var("KERNWAY_CLAUDE", &fake) };
    ui.harness.state_mut().open_folder_for_test(dir.clone());
    ui.frames(3);
    mcp(&mut ui, "agent_show", serde_json::json!({})).unwrap();
    ui.until(|_| std::fs::read_to_string(&args).is_ok_and(|a| a.contains("--remote-control")));
    let all = std::fs::read_to_string(&args).unwrap_or_default();
    let a = all.lines().find(|l| !l.starts_with("-p ")).unwrap_or_default().to_string();
    assert!(a.contains("--continue") && a.contains("--remote-control"), "{a}");
    assert!(!a.contains("--permission-mode"), "its own mode (footer, Shift+Tab), not one forced by kernway: {a}");
    for gone in ["Sessions", "New chat (/new)", "Remote Control"] {
        assert!(ui.harness.query_all_by_label_contains(gone).next().is_none(), "no {gone} button");
    }
    // Its first screen drawn.
    ui.until(|ui| mcp(ui, "agent_transcript", serde_json::json!({})).is_ok_and(|t| t["screen"].as_str().unwrap_or("").contains('❯')));
    let t = mcp(&mut ui, "agent_transcript", serde_json::json!({})).unwrap();
    assert!(t["screen"].as_str().unwrap_or("").contains("STAND-IN CLAUDE READY"), "its screen in the window: {t}");
    // ⌘V with a picture (the window has the keyboard when it opens): Claude Code's own key for it.
    let img = egui::ColorImage::new([4, 3], vec![egui::Color32::RED; 12]);
    ui.harness.event(egui::Event::PasteImage(std::sync::Arc::new(img)));
    ui.frames(3);
    mcp(&mut ui, "agent_chat", serde_json::json!({ "message": "hello there" })).unwrap();
    ui.until(|_| std::fs::read(&got).unwrap_or_default().ends_with(b"\r"));
    unsafe { std::env::remove_var("KERNWAY_CLAUDE") };
    let bytes = std::fs::read(&got).unwrap_or_default();
    assert!(bytes.contains(&0x16), "the pasted picture as Ctrl+V: {bytes:?}");
    let text = String::from_utf8_lossy(&bytes);
    assert!(text.contains("\x1b[200~hello there\x1b[201~") && text.ends_with('\r'), "typed and submitted: {text:?}");
}

/// Purpose: a message sent before the Agent window was ever opened reaches
/// Claude Code (it was answered "sent" and lost), and never answers its
/// question about trusting the folder. Input: a project that keeps another
/// agent; a stand-in `claude` that takes a second to start, asks to trust the
/// folder, reads one key as the answer, then shows its input box and keeps
/// what it is sent; agent_chat as the first calls, a short and a long
/// message. Expected: told to wait; nothing typed while the question is
/// there; once the person answered it, both messages, each with its Enter.
#[cfg(unix)]
#[test]
fn the_first_agent_chat_reaches_claude_code() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("agent-first-message");
    let dir = ui.home.join("proj");
    std::fs::create_dir_all(dir.join(".kernway")).unwrap();
    std::fs::write(dir.join(".kernway/agent.json"), r#"{ "agent": "codex" }"#).unwrap();
    let (got, answer) = (ui.home.join("got.bin"), ui.home.join("answer.bin"));
    let fake = ui.home.join("claude");
    std::fs::write(
        &fake,
        format!(
            "#!/bin/sh\ncase \"$*\" in *--remote-control*) ;; *) exit 0 ;; esac\nsleep 1\nstty raw -echo\nprintf '────────\\r\\n Trust this folder?\\r\\n ❯ No, exit\\r\\n   Yes, I trust this folder\\r\\n'\ndd bs=1 count=1 2>/dev/null > '{}'\nprintf '\\033[2J\\033[H────────\\r\\n❯ \\r\\n'\nexec cat > '{}'\n",
            answer.display(),
            got.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&fake, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    unsafe { std::env::set_var("KERNWAY_CLAUDE", &fake) };
    ui.harness.state_mut().open_folder_for_test(dir);
    ui.frames(3);
    let long = "việc đầu tiên ".repeat(200);
    let first = mcp(&mut ui, "agent_chat", serde_json::json!({ "message": "xin chào", "agent": "claude" }));
    let second = mcp(&mut ui, "agent_chat", serde_json::json!({ "message": long }));
    let frames = |ui: &mut Ui, n: usize, done: &dyn Fn(&mut Ui) -> bool| {
        for _ in 0..n {
            ui.frames(1);
            if done(ui) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    };
    frames(&mut ui, 3000, &|ui| mcp(ui, "agent_transcript", serde_json::json!({})).is_ok_and(|t| t["screen"].as_str().unwrap_or("").contains("Yes, I trust")));
    frames(&mut ui, 100, &|_| false);
    let answered = std::fs::read(&answer).unwrap_or_default();
    // The person answers.
    ui.harness.event(egui::Event::Text("1".into()));
    frames(&mut ui, 2000, &|_| std::fs::read(&got).unwrap_or_default().iter().filter(|b| **b == b'\r').count() == 2);
    unsafe { std::env::remove_var("KERNWAY_CLAUDE") };
    for r in [&first, &second] {
        assert!(r.as_ref().is_ok_and(|v| v["to"].as_str().unwrap_or("").contains("interactive") && v["sent"] == false && !v["waiting"].is_null()), "{r:?}");
    }
    assert!(answered.is_empty(), "typed into the question: {answered:?}");
    assert_eq!(std::fs::read(&answer).unwrap_or_default(), b"1", "the person's answer");
    assert_eq!(String::from_utf8_lossy(&std::fs::read(&got).unwrap_or_default()), format!("\x1b[200~xin chào\x1b[201~\r\x1b[200~{long}\x1b[201~\r"));
}

/// Purpose: Claude Code (and its Remote Control session) starts only when
/// the person opens the Agent window — opening a project starts nothing;
/// switching folders stops the old one. Input: a stand-in `claude` logging
/// its arguments and pid; folder "shop" opened; frames pass; the Agent
/// window shown; then folder "kernway-ui" opened and its Agent window shown.
/// Expected: nothing started by opening shop; one launch, `--remote-control
/// "… — shop"`, once the window is shown; shop's process gone after the
/// switch; the next launch named "… — kernway-ui".
#[cfg(unix)]
#[test]
fn claude_code_starts_only_from_the_agent_window() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("agent-on-demand");
    let shop = ui.home.join("shop");
    let other = ui.home.join("kernway-ui");
    std::fs::create_dir_all(&shop).unwrap();
    std::fs::create_dir_all(&other).unwrap();
    let args = ui.home.join("args.txt");
    let fake = ui.home.join("claude");
    std::fs::write(
        &fake,
        format!(
            "#!/bin/sh\ncase \"$*\" in *--remote-control*) ;; *) exit 0 ;; esac\nprintf '%s %s\\n' \"$$\" \"$*\" >> \"{}\"\nexec sleep 600\n",
            args.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&fake, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    unsafe { std::env::set_var("KERNWAY_CLAUDE", &fake) };
    let lines = |a: &std::path::Path| std::fs::read_to_string(a).unwrap_or_default().lines().map(str::to_string).collect::<Vec<_>>();
    let wait_for = |ui: &mut Ui, n: usize| {
        for _ in a_minute() {
            ui.frames(1);
            if lines(&args).len() >= n {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    };
    ui.harness.state_mut().open_folder_for_test(shop.clone());
    for _ in 0..30 {
        ui.frames(1);
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(lines(&args).is_empty(), "opening a project starts no Claude Code: {:?}", lines(&args));
    mcp(&mut ui, "agent_show", serde_json::json!({})).unwrap();
    wait_for(&mut ui, 1);
    let first = lines(&args);
    assert!(first.len() == 1 && first[0].contains("--remote-control") && first[0].contains("— shop"), "started by the Agent window: {first:?}");
    let shop_pid = first[0].split(' ').next().unwrap().to_string();
    ui.harness.state_mut().open_folder_for_test(other.clone());
    let mut gone = false;
    for _ in a_minute() {
        ui.frames(1);
        if !std::process::Command::new("kill").args(["-0", &shop_pid]).status().is_ok_and(|s| s.success()) {
            gone = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(gone, "shop's Claude Code stopped with its project");
    mcp(&mut ui, "agent_show", serde_json::json!({})).unwrap();
    wait_for(&mut ui, 2);
    unsafe { std::env::remove_var("KERNWAY_CLAUDE") };
    let all = lines(&args);
    assert!(all.len() == 2 && all[1].contains("— kernway-ui"), "the other folder's own session: {all:?}");
}

/// Purpose: the person can keep Claude Code to one agent — no subagents or
/// workflows running in parallel (on some company machines each burst of
/// agents asks for authentication, which ends a remote session when nobody
/// is at the desk). Input: a stand-in `claude` logging its arguments; the
/// Agent window opened; its row's "Many agents" picker set to "One agent".
/// Expected: first started without --disallowedTools; after the choice,
/// started again with `--disallowedTools Agent,Workflow`; agent_state says
/// one_agent; the choice is kept for the project (.kernway/agent.json); a
/// model change then is typed as `/model sonnet` into the same process (no
/// third launch).
#[cfg(unix)]
#[test]
fn agent_window_can_be_kept_to_one_agent() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("agent-one");
    let dir = ui.home.join("proj");
    std::fs::create_dir_all(&dir).unwrap();
    let dir = dir.canonicalize().unwrap();
    let args = ui.home.join("args.txt");
    let typed = ui.home.join("typed.txt");
    let fake = ui.home.join("claude");
    std::fs::write(
        &fake,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"{}\"\ncase \"$*\" in *--remote-control*) ;; *) exit 0 ;; esac\nstty raw -echo\nprintf 'READY\\r\\n────────\\r\\n❯ \\r\\n'\nexec cat >> \"{}\"\n",
            args.display(),
            typed.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&fake, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    unsafe { std::env::set_var("KERNWAY_CLAUDE", &fake) };
    ui.harness.state_mut().open_folder_for_test(dir.clone());
    ui.frames(3);
    mcp(&mut ui, "agent_show", serde_json::json!({})).unwrap();
    let launches = |n: usize| std::fs::read_to_string(&args).unwrap_or_default().lines().filter(|l| l.contains("--remote-control")).count() >= n;
    ui.until(|_| launches(1));
    let last = |a: &std::path::Path| std::fs::read_to_string(a).unwrap_or_default().lines().filter(|l| l.contains("--remote-control")).last().unwrap_or_default().to_string();
    let first = last(&args);
    assert!(first.contains("--remote-control") && !first.contains("--disallowedTools"), "many agents by default: {first}");
    assert_eq!(mcp(&mut ui, "agent_state", serde_json::json!({})).unwrap()["one_agent"], false);
    ui.harness.get(By::new().role(egui::accesskit::Role::ComboBox).value("Many agents")).click();
    ui.frames(3);
    ui.click("One agent");
    ui.frames(3);
    ui.until(|_| launches(2));
    let second = last(&args);
    assert!(second.contains("--disallowedTools Agent,Workflow"), "restarted without subagents / workflows: {second}");
    assert_eq!(mcp(&mut ui, "agent_state", serde_json::json!({})).unwrap()["one_agent"], true);
    let ws = std::fs::read_to_string(dir.join(".kernway/agent.json")).unwrap_or_default();
    assert!(ws.contains("\"agents\": \"one\"") || ws.contains("\"agents\":\"one\""), "kept for the project: {ws}");
    // Model (and effort, the same way): told to the running Claude Code with
    // its own /model, not a restart (a restart is another Remote Control
    // session, the old one left disconnected in claude.ai's list).
    ui.harness.get(By::new().role(egui::accesskit::Role::ComboBox).value("Default model")).click();
    ui.frames(3);
    ui.click("Sonnet");
    ui.until(|_| std::fs::read_to_string(&typed).unwrap_or_default().contains("/model sonnet"));
    ui.frames(20);
    unsafe { std::env::remove_var("KERNWAY_CLAUDE") };
    assert!(std::fs::read_to_string(&typed).unwrap_or_default().contains("/model sonnet"), "typed into the running session");
    let n = std::fs::read_to_string(&args).unwrap_or_default().lines().filter(|l| l.contains("--remote-control")).count();
    assert_eq!(n, 2, "no third launch for a model change");
}

/// Purpose: the person sees and sets what the code index covers. Input: a
/// project whose Cargo.toml uses ../lib (a path dependency) and a sibling
/// folder ../shared. Expected: the status bar asks "Index ../lib too?" —
/// No hides it for good; the Code Index dialog opens with the focus in
/// "Add folder"; a missing folder is marked red with Save off; Enter on a
/// real one saves it into workspace.json (index.also) and closes; Esc
/// closes without saving; code_index_state reports the same.
#[test]
fn code_index_dialog_links_folders_and_the_status_bar_suggests_them() {
    use egui_kittest::kittest::NodeT;
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("code-index");
    let proj = ui.home.join("app");
    std::fs::create_dir_all(proj.join("src")).unwrap();
    std::fs::create_dir_all(ui.home.join("lib")).unwrap();
    std::fs::create_dir_all(ui.home.join("shared")).unwrap();
    std::fs::write(proj.join("Cargo.toml"), "[package]\nname = \"app\"\n[dependencies]\nlib = { path = \"../lib\" }\n").unwrap();
    std::fs::write(proj.join("src/main.rs"), "fn main() {}\n").unwrap();
    ui.harness.state_mut().open_folder_for_test(proj.clone());
    ui.frames(4);
    // The suggestion, then No: gone, and remembered.
    assert!(ui.has("Index ../lib too?"), "the path dependency is offered");
    ui.button("No");
    assert!(!ui.has("Index ../lib too?"));
    let ws = || serde_json::from_str::<serde_json::Value>(&std::fs::read_to_string(proj.join(".kernway/workspace.json")).unwrap()).unwrap();
    assert_eq!(ws()["index"]["ignore"], serde_json::json!(["../lib"]));
    // The dialog: focus in its field.
    mcp(&mut ui, "code_index_dialog", serde_json::json!({})).unwrap();
    ui.frames(4);
    assert!(ui.has("Code Index") && ui.has("Linked folders"));
    ui.type_text("../nope");
    assert_eq!(ui.harness.get_by_label("Add folder").value().as_deref(), Some("../nope"), "typing went to Add folder: it has the focus");
    assert!(ui.has("No such folder"), "a missing folder is marked");
    assert!(ui.harness.get(egui_kittest::kittest::By::new().role(egui::accesskit::Role::Button).label("Save")).accesskit_node().is_disabled(), "Save is off while it is wrong");
    // Esc: nothing saved.
    ui.key(egui::Key::Escape);
    ui.frames(3);
    assert!(!ui.has("Add folder"), "Esc closes it");
    assert!(ws()["index"]["also"].is_null(), "nothing saved");
    // Again, a real folder, Enter: saved and closed.
    mcp(&mut ui, "code_index_dialog", serde_json::json!({})).unwrap();
    ui.frames(4);
    ui.type_text("../shared");
    ui.key(egui::Key::Enter);
    ui.frames(4);
    assert!(!ui.has("Add folder"), "Enter saves and closes");
    assert_eq!(ws()["index"]["also"], serde_json::json!(["../shared"]));
    assert_eq!(ws()["index"]["ignore"], serde_json::json!(["../lib"]), "the rest of index is kept");
    let st = mcp(&mut ui, "code_index_state", serde_json::json!({})).unwrap();
    assert_eq!(st["linked"], serde_json::json!(["../shared"]));
    assert_eq!(st["suggestions"], serde_json::json!([]), "../lib was said no to");
    // An agent sets it too (the same model).
    mcp(&mut ui, "code_index_set", serde_json::json!({ "linked": ["../lib", "../shared"] })).unwrap();
    assert_eq!(ws()["index"]["also"], serde_json::json!(["../lib", "../shared"]));
    assert!(mcp(&mut ui, "code_index_set", serde_json::json!({ "linked": ["src"] })).unwrap_err().contains("Inside the project"));
}

/// Purpose: W4 — a git worktree inside the project is not indexed with it,
/// and the person and the agent are told so. Input: a repository with its
/// worktree `wt/feat`, opened. Expected: code_index_state names it, the Code
/// Index dialog says it, code_search and find_in_files find the function once.
#[test]
fn worktrees_inside_the_project_are_named_and_not_indexed() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("index-worktrees");
    let proj = ui.home.join("shop");
    std::fs::create_dir_all(&proj).unwrap();
    std::fs::write(proj.join("total.py"), "def order_total():\n    return 1\n").unwrap();
    for a in [&["init", "-q", "-b", "main"][..], &["add", "."], &["commit", "-q", "-m", "first"], &["worktree", "add", "-q", "-b", "feat", "wt/feat"]] {
        let st = std::process::Command::new("git").arg("-C").arg(&proj).args(["-c", "user.name=Lan", "-c", "user.email=lan@example.com"]).args(a).status().unwrap();
        assert!(st.success(), "{a:?}");
    }
    ui.harness.state_mut().open_folder_for_test(proj.clone());
    ui.frames(4);
    assert_eq!(mcp(&mut ui, "code_index_state", serde_json::json!({})).unwrap()["worktrees_not_indexed"], serde_json::json!(["wt/feat"]));
    assert_eq!(mcp(&mut ui, "code_search", serde_json::json!({ "query": "order_total" })).unwrap()["hits"].as_array().unwrap().len(), 1);
    assert_eq!(mcp(&mut ui, "find_in_files", serde_json::json!({ "query": "order_total" })).unwrap()["matches"].as_array().unwrap().len(), 1);
    mcp(&mut ui, "code_index_dialog", serde_json::json!({})).unwrap();
    ui.frames(4);
    assert!(ui.has("the same code again: wt/feat"), "the dialog says it");
}

// ---- The Main Menu, item by item ----
//
// One case per menu item and starting state: what a person sees when they
// click it. Each case runs in a fresh app on a small project that is not
// under Git and has no compose file or run configuration. A dead click — an
// item that looks clickable and does nothing — fails its case. A menu item
// with no case fails the suite (add the case with the item).

/// The state a case starts from.
#[derive(Clone, Copy, Debug)]
enum Given {
    /// Only the project is open: no file, nothing searched, nothing running.
    Project,
    /// `a.txt` ("hello\nworld\n") is open, caret at its start.
    File,
    /// `README.md` is open.
    Markdown,
    /// No file open; Find in Files searched the project for "world" (1 hit in a.txt).
    Searched,
    /// The project has a compose.yaml; this machine has no Docker.
    ComposeNoDocker,
    /// compose.yaml; Docker is installed but its engine is stopped (Docker
    /// Desktop closed): `docker compose config` works, `docker ps` fails.
    ComposeDockerStopped,
    /// compose.yaml; Docker answers.
    ComposeDockerRunning,
}

/// A stand-in `docker` program: lists the services ("db", "app") for
/// `compose config`, and for anything else answers like a running engine
/// (`running`: an empty container list) or a stopped one (the CLI's error).
fn fake_docker(dir: &std::path::Path, running: bool) -> std::path::PathBuf {
    #[cfg(windows)]
    {
        let other = if running { "echo []\r\nexit /b 0" } else { ">&2 echo error during connect: open //./pipe/dockerDesktopLinuxEngine: The system cannot find the file specified.\r\nexit /b 1" };
        let p = dir.join("docker.cmd");
        std::fs::write(&p, format!("@echo off\r\nset A=%*\r\nif not \"%A:config=%\"==\"%A%\" (\r\n  echo db\r\n  echo app\r\n  exit /b 0\r\n)\r\n{other}\r\n")).unwrap();
        p
    }
    #[cfg(not(windows))]
    {
        use std::os::unix::fs::PermissionsExt;
        let other = if running { "echo '[]'; exit 0" } else { "echo 'Cannot connect to the Docker daemon at unix:///var/run/docker.sock. Is the docker daemon running?' >&2; exit 1" };
        let p = dir.join("docker");
        std::fs::write(&p, format!("#!/bin/sh\ncase \"$*\" in *config*) printf 'db\\napp\\n'; exit 0;; esac\n{other}\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p
    }
}

/// What the click must do.
#[derive(Clone, Copy, Debug)]
enum Expect {
    /// Greyed out: it cannot work in this state.
    Disabled,
    /// Enabled (its effect is checked by its own test elsewhere).
    Enabled,
    /// A widget whose label contains this appears.
    Shows(&'static str),
    /// The open file's text becomes this.
    Text(&'static str),
    /// The editor font size becomes the default plus this.
    Font(f32),
    /// This file is opened (its name).
    Opens(&'static str),
    /// The module's tool window with this id is shown.
    Window(&'static str),
    /// The Search Everywhere / Recent Files popup is up.
    Popup,
    /// The app's state passes this check after the click (named: says what it checks).
    State(fn(&App) -> bool),
    /// Not clicked here, for this reason (covered elsewhere).
    Skip(&'static str),
}

struct MenuCase {
    menu: &'static str,
    /// The start of the item's label (shortcuts differ per OS).
    item: &'static str,
    given: Given,
    expect: Expect,
    why: &'static str,
}

const fn case(menu: &'static str, item: &'static str, given: Given, expect: Expect, why: &'static str) -> MenuCase {
    MenuCase { menu, item, given, expect, why }
}

use Expect::*;
use Given::*;

const MENU_CASES: &[MenuCase] = &[
    // File
    case("File", "Open File…", Project, Skip("OS file picker (a person answers it): Ultimate flow"), "open a file from disk"),
    case("File", "Open Folder…", Project, Skip("OS folder picker: Ultimate flow"), "open another project"),
    case("File", "Open Recent", Project, Shows("Clear Recently Opened"), "the recent projects submenu"),
    case("File", "New Window", Project, Skip("starts another copy of the app: a process, not this window"), "open another kernway window"),
    case("File", "Open Projects In", Project, Shows("Ask Each Time"), "where an opened project goes: this window, a new one, or ask"),
    case("File", "Relaunch", Project, Skip("closes this window and starts a fresh one: a process"), "pick up an installed update"),
    case("File", "Set master password…", Project, Skip("person-only dialog: vault tests"), "protect the project's secrets"),
    case("File", "Save", Project, Disabled, "nothing to save without an open file"),
    case("File", "Save", File, Enabled, "saves the open file"),
    case("File", "Save As…", Project, Disabled, "nothing to save without an open file"),
    case("File", "Exit", Project, Skip("quits the app: quit tests"), "leave kernway"),
    // View
    case("View", "Zoom In", Project, Font(1.0), "bigger editor text, even with no file open"),
    case("View", "Zoom Out", Project, Font(-1.0), "smaller editor text"),
    case("View", "Reset Font Size", Project, Font(0.0), "back to the default size"),
    case("View", "Markdown: Editor Only", Project, Disabled, "only for a Markdown file"),
    case("View", "Markdown: Editor and Preview", Project, Disabled, "only for a Markdown file"),
    case("View", "Markdown: Preview Only", Project, Disabled, "only for a Markdown file"),
    case("View", "Markdown: Preview Only", Markdown, Enabled, "a Markdown file is open"),
    case("View", "Terminal", Project, Shows("New Terminal"), "a shell in the project"),
    case("View", "New Terminal", Project, Window("terminal"), "a shell tab (the first one when none is open)"),
    case("View", "Remote Hosts", Project, Shows("New Host…"), "the SSH hosts window, ready to add one"),
    case("View", "Agent Chat", Project, Window("agent"), "the agent window"),
    case("View", "Dracula", Project, State(dark_theme), "the dark theme"),
    case("View", "IntelliJ Light", Project, State(light_theme), "the light theme"),
    case("View", "Project tool window", Project, State(project_window_hidden), "unticked: the Project window goes away"),
    case("View", "Bottom tool window", Project, State(bottom_window_toggled), "ticks the bottom tool window area"),
    // Edit: with no file, search means the whole project
    case("Edit", "Find…", Project, Shows("In Project"), "no file open: Find searches every file of the project"),
    case("Edit", "Find…", File, Shows("Next Occurrence"), "a file open: the find bar in it"),
    case("Edit", "Replace…", Project, Shows("Replace All"), "no file open: replace in the files found"),
    case("Edit", "Find Next Occurrence", Project, Shows("In Project"), "nothing searched yet: asks what to find, in the project"),
    case("Edit", "Find Next Occurrence", Searched, Opens("a.txt"), "after a project search: the next result, opened at its line"),
    case("Edit", "Find Previous Occurrence", Project, Shows("In Project"), "nothing searched yet: asks what to find"),
    case("Edit", "Find Previous Occurrence", Searched, Opens("a.txt"), "after a project search: the previous result"),
    case("Edit", "Find in Files…", Project, Shows("In Project"), "search the project"),
    case("Edit", "Replace in Files…", Project, Shows("Replace All"), "replace in the project's files"),
    // Code: edits the open file
    case("Code", "Generate…", Project, Disabled, "needs an open file"),
    case("Code", "Override Methods…", Project, Disabled, "needs an open file"),
    case("Code", "Implement Methods…", Project, Disabled, "needs an open file"),
    case("Code", "Surround With…", Project, Disabled, "needs an open file"),
    case("Code", "Insert Live Template…", Project, Disabled, "needs an open file"),
    case("Code", "Reformat Code", Project, Disabled, "needs an open file"),
    case("Code", "Optimize Imports", Project, Disabled, "needs an open file"),
    case("Code", "Complete Current Statement", Project, Disabled, "needs an open file"),
    case("Code", "Extend Selection", Project, Disabled, "needs an open file"),
    case("Code", "Shrink Selection", Project, Disabled, "needs an open file"),
    case("Code", "Move Statement Up", Project, Disabled, "needs an open file"),
    case("Code", "Move Statement Down", Project, Disabled, "needs an open file"),
    case("Code", "Move Line Up", Project, Disabled, "needs an open file"),
    case("Code", "Move Line Down", Project, Disabled, "needs an open file"),
    case("Code", "Move Line Down", File, Text("world\nhello\n"), "the caret's line goes below the next"),
    case("Code", "Duplicate Line or Selection", Project, Disabled, "needs an open file"),
    case("Code", "Duplicate Line or Selection", File, Text("hello\nhello\nworld\n"), "the caret's line, twice"),
    case("Code", "Delete Line", Project, Disabled, "needs an open file"),
    case("Code", "Delete Line", File, Text("world\n"), "the caret's line removed"),
    case("Code", "Comment with Line Comment", Project, Disabled, "needs an open file"),
    case("Code", "Comment with Block Comment", Project, Disabled, "needs an open file"),
    case("Code", "Start New Line Before Current", Project, Disabled, "needs an open file"),
    case("Code", "Start New Line Before Current", File, Text("\nhello\nworld\n"), "an empty line above the caret's"),
    case("Code", "Start New Line", Project, Disabled, "needs an open file"),
    case("Code", "Start New Line", File, Text("hello\n\nworld\n"), "an empty line below the caret's"),
    case("Code", "Join Lines", Project, Disabled, "needs an open file"),
    case("Code", "Join Lines", File, Text("hello world\n"), "the next line joined to the caret's"),
    case("Code", "Toggle Case", Project, Disabled, "needs an open file"),
    // Refactor: needs code in an open file
    case("Refactor", "Refactor This…", Project, Disabled, "needs an open file"),
    case("Refactor", "Rename…", Project, Disabled, "needs an open file"),
    case("Refactor", "Change Signature…", Project, Disabled, "needs an open file"),
    case("Refactor", "Extract Variable", Project, Disabled, "needs an open file"),
    case("Refactor", "Extract Constant", Project, Disabled, "needs an open file"),
    case("Refactor", "Extract Field", Project, Disabled, "needs an open file"),
    case("Refactor", "Extract Parameter", Project, Disabled, "needs an open file"),
    case("Refactor", "Extract Method", Project, Disabled, "needs an open file"),
    case("Refactor", "Inline", Project, Disabled, "needs an open file"),
    // Navigate
    case("Navigate", "Search Everywhere", Project, Shows("Symbols"), "search classes, files, symbols, actions"),
    case("Navigate", "Go to Class…", Project, Shows("Classes"), "the Classes tab"),
    case("Navigate", "Go to File…", Project, Shows("Files"), "the Files tab"),
    case("Navigate", "Go to Symbol…", Project, Shows("Symbols"), "the Symbols tab"),
    case("Navigate", "Find Action…", Project, Shows("Actions"), "the Actions tab"),
    case("Navigate", "Recent Files", Project, Popup, "the recent files popup (empty: says so)"),
    case("Navigate", "Recent Files", File, Shows("a.txt"), "lists the file just opened"),
    case("Navigate", "File Structure", Project, Disabled, "the structure of the open file"),
    case("Navigate", "Go to Line…", Project, Disabled, "a line of the open file"),
    // Run
    case("Run", "Run Task…", Project, Shows("Spring Boot"), "the Run Task form"),
    case("Run", "Stop Task", Project, Disabled, "nothing is running"),
    case("Run", "Debug", Project, Shows("Add New Configuration"), "no configuration yet: the Run/Debug Configurations dialog, to add one (IntelliJ)"),
    case("Run", "Resume Program", Project, Disabled, "nothing is being debugged"),
    case("Run", "Pause Program", Project, Disabled, "nothing is being debugged"),
    case("Run", "Stop", Project, Disabled, "nothing is being debugged"),
    case("Run", "Step Over", Project, Disabled, "nothing is being debugged"),
    case("Run", "Step Into", Project, Disabled, "nothing is being debugged"),
    case("Run", "Step Out", Project, Disabled, "nothing is being debugged"),
    case("Run", "Run to Cursor", Project, Disabled, "nothing is being debugged"),
    case("Run", "Toggle Line Breakpoint", Project, Disabled, "a breakpoint is on a line of an open file"),
    case("Run", "Toggle Line Breakpoint", File, Enabled, "a file is open"),
    case("Run", "Edit Breakpoint / View Breakpoints…", Project, Window("debug"), "no file open: the breakpoints list in the Debug window"),
    case("Run", "Edit Configurations…", Project, Shows("Add New Configuration"), "the Run/Debug Configurations dialog"),
    case("Run", "Reload Changed Classes (HotSwap)", Project, Disabled, "nothing is being debugged"),
    case("Run", "Breakpoints", Project, Shows("Remove All Breakpoints"), "the breakpoints submenu"),
    case("Run", "Run Tests with Coverage", Project, Shows("Coverage"), "the Coverage window says what it needs"),
    case("Run", "Kernway", Project, Shows("Run App (kernway dev)"), "the Kernway submenu: kernway-cli's actions (greyed without a deploy.properties)"),
    // Docker
    case("Docker", "Compose Up Without Building", Project, Disabled, "no compose file"),
    case("Docker", "Compose Up", Project, Disabled, "no compose file"),
    case("Docker", "Compose Down", Project, Disabled, "no compose file"),
    case("Docker", "Restart Services", Project, Disabled, "no compose file"),
    case("Docker", "Stop Services", Project, Disabled, "no compose file"),
    case("Docker", "Pull Images", Project, Disabled, "no compose file"),
    case("Docker", "Show Services", Project, Window("docker"), "the Services window (it says there is no compose file)"),
    case("Docker", "Compose Up", ComposeNoDocker, Disabled, "a compose file but no Docker on this machine"),
    case("Docker", "Compose Down", ComposeNoDocker, Disabled, "no Docker on this machine"),
    case("Docker", "Show Services", ComposeNoDocker, Shows("not installed"), "the Services window says Docker is missing"),
    case("Docker", "Compose Up", ComposeDockerStopped, Disabled, "Docker Desktop closed: it would fail on click"),
    case("Docker", "Pull Images", ComposeDockerStopped, Disabled, "Docker Desktop closed"),
    case("Docker", "Show Services", ComposeDockerStopped, Shows("not running"), "says to start Docker, not a list that looks usable"),
    case("Docker", "Compose Up", ComposeDockerRunning, Enabled, "Docker answers: the stack can be started"),
    // Git: the project is not under Git
    case("Git", "Commit…", Project, Shows("Create Git Repository"), "not under Git: offers to create the repository"),
    case("Git", "Push…", Project, Disabled, "no repository to push"),
    case("Git", "Update Project", Project, Disabled, "no repository to pull"),
    case("Git", "Commit Tool Window", Project, Shows("Create Git Repository"), "the Commit window, offering a repository"),
];

fn dark_theme(a: &App) -> bool {
    a.view_state_for_test().0
}
fn light_theme(a: &App) -> bool {
    !a.view_state_for_test().0
}
fn project_window_hidden(a: &App) -> bool {
    !a.view_state_for_test().1
}
/// A fresh app starts with the bottom area off: the click turns it on.
fn bottom_window_toggled(a: &App) -> bool {
    a.view_state_for_test().2
}

/// Main Menu ▸ `menu` open; the item whose label starts with `item` (exact
/// label first: "Compose Up" vs "Compose Up Without Building").
fn menu_open(ui: &mut Ui, menu: &str) {
    for _ in 0..2 {
        ui.key(egui::Key::Escape);
    }
    ui.frames(2);
    ui.click("Main Menu");
    ui.harness.get_by_label(menu).hover();
    ui.frames(4);
}

fn menu_item_label(ui: &Ui, item: &str) -> Option<String> {
    use egui_kittest::kittest::NodeT as _;
    let labels: Vec<String> = ui.harness.query_all(By::new()).filter_map(|n| n.accesskit_node().label().map(|s| s.to_string())).collect();
    // The label itself, or the label then its shortcut (two spaces): "Stop"
    // is not "Stop Task".
    let is = |l: &String| l == item || l.strip_prefix(item).is_some_and(|r| r.starts_with("  "));
    labels.iter().find(|l| is(l)).cloned()
}

fn all_labels(ui: &Ui) -> std::collections::BTreeSet<String> {
    use egui_kittest::kittest::NodeT as _;
    // A button's text is its label; a plain text label's is its value.
    ui.harness
        .query_all(By::new())
        .flat_map(|n| {
            let a = n.accesskit_node();
            [a.label().map(|s| s.to_string()), a.value().map(|s| s.to_string())]
        })
        .flatten()
        .filter(|s| !s.is_empty())
        .collect()
}

/// Run one case in a fresh app; Err says what happened instead.
fn run_menu_case(i: usize, c: &MenuCase) -> Result<(), String> {
    use egui_kittest::kittest::NodeT as _;
    let mut ui = Ui::start(&format!("menu-case-{i}"));
    let dir = ui.home.join("proj");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.txt"), "hello\nworld\n").unwrap();
    std::fs::write(dir.join("README.md"), "# Title\n").unwrap();
    // Not under Git, even inside a checkout: git stops at the scratch home.
    // Docker: none (Ui::start) unless the case brings its stand-in.
    // SAFETY: tests holding ENV run one at a time.
    unsafe { std::env::set_var("GIT_CEILING_DIRECTORIES", &ui.home) };
    let docker = match c.given {
        ComposeNoDocker => Some(ui.home.join("no-docker-here")),
        ComposeDockerStopped => Some(fake_docker(&ui.home, false)),
        ComposeDockerRunning => Some(fake_docker(&ui.home, true)),
        _ => None,
    };
    if let Some(d) = &docker {
        std::fs::write(dir.join("compose.yaml"), "services:\n  db:\n    image: postgres\n  app:\n    build: .\n").unwrap();
        // SAFETY: as above.
        unsafe { std::env::set_var("KERNWAY_DOCKER", d) };
    }
    ui.harness.state_mut().open_folder_for_test(dir.clone());
    ui.frames(3);
    match c.given {
        Project => {}
        File => {
            ui.harness.state_mut().open_file_for_test(&dir.join("a.txt"));
            ui.frames(3);
        }
        Markdown => {
            ui.harness.state_mut().open_file_for_test(&dir.join("README.md"));
            ui.frames(3);
        }
        Searched => {
            ui.harness.key_press_modifiers(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, egui::Key::F);
            ui.frames(3);
            ui.type_text("world");
            // The search waits for typing to pause (real time), then runs on a worker.
            for _ in a_minute() {
                ui.frames(1);
                let (busy, r) = ui.harness.state().find_files_results_for_test();
                if !busy && !r.is_empty() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            if ui.harness.state().find_files_results_for_test().1.is_empty() {
                return Err("setup: the project search found nothing".into());
            }
            ui.key(egui::Key::Escape);
            ui.frames(3);
        }
        ComposeNoDocker | ComposeDockerStopped | ComposeDockerRunning => {
            // The module asks docker in the background: wait for its answer.
            let mut known = false;
            for _ in a_minute() {
                let rx = ui.harness.state_mut().mcp_call_for_test("docker_state", serde_json::json!({}));
                ui.frames(2);
                if let Ok(Ok(v)) = rx.try_recv()
                    && (v["docker"] == false || !v["engine_running"].is_null())
                {
                    known = true;
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            if !known {
                return Err("setup: Docker's state never became known".into());
            }
            ui.frames(2);
        }
    }
    // What is on screen before the menu opens: the click's effect is what is new after.
    let before = all_labels(&ui);
    menu_open(&mut ui, c.menu);
    let Some(label) = menu_item_label(&ui, c.item) else { return Err("not in the menu".into()) };
    // The menu's row: the last node with the label (the menu is drawn above the window).
    let row = || ui.harness.query_all(By::new().label(&label)).last();
    let Some(node) = row() else { return Err("not in the menu".into()) };
    let disabled = node.accesskit_node().is_disabled();
    match c.expect {
        Skip(_) => return Ok(()),
        Disabled => return if disabled { Ok(()) } else { Err("clickable".into()) },
        Enabled => return if disabled { Err("greyed out".into()) } else { Ok(()) },
        _ if disabled => return Err("greyed out".into()),
        _ => {}
    }
    let font = ui.harness.state().font_size_for_test();
    ui.harness.query_all(By::new().label(&label)).last().unwrap().click();
    ui.frames(10);
    let new: Vec<String> = all_labels(&ui).difference(&before).cloned().collect();
    match c.expect {
        Shows(m) => {
            if new.iter().any(|l| l.contains(m)) {
                Ok(())
            } else {
                Err(format!("no new \"{m}\"; new: {:?}", new.iter().take(8).collect::<Vec<_>>()))
            }
        }
        Text(t) => {
            let got = ui.harness.state().active_text_for_test();
            if got == t { Ok(()) } else { Err(format!("text {got:?}")) }
        }
        Font(d) => {
            let want = if d == 0.0 { kernway::settings::DEFAULT_FONT_SIZE } else { font + d };
            let got = ui.harness.state().font_size_for_test();
            if got == want { Ok(()) } else { Err(format!("font {got}, want {want}")) }
        }
        Opens(name) => {
            let got = ui.harness.state().active_file_for_test();
            if got.as_ref().and_then(|p| p.file_name()).is_some_and(|n| n == name) { Ok(()) } else { Err(format!("active file {got:?}")) }
        }
        Window(id) => {
            if ui.harness.state().tool_window_open_for_test(id) { Ok(()) } else { Err(format!("the {id} window is not shown; new: {:?}", new.iter().take(8).collect::<Vec<_>>())) }
        }
        Popup => {
            if ui.harness.state().goto_open_for_test() { Ok(()) } else { Err("no popup".into()) }
        }
        State(check) => {
            if check(ui.harness.state()) { Ok(()) } else { Err(format!("state {:?}", ui.harness.state().view_state_for_test())) }
        }
        Disabled | Enabled | Skip(_) => Ok(()),
    }
}

/// Purpose: every Main Menu item does what it says in each state a person
/// can be in — only a project open (no file, no Git, no compose file, no
/// configuration), a file open, a project search done — and none is a dead
/// click; and every item has a case. Input: MENU_CASES, one fresh app each.
/// Expected: each case passes; a failing one is listed with what happened.
#[test]
fn every_main_menu_item_does_what_it_says() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut failed = vec![];
    for (i, c) in MENU_CASES.iter().enumerate() {
        let r = run_menu_case(i, c);
        let tag = match (&r, c.expect) {
            (_, Skip(why)) => format!("SKIP  ({why})"),
            (Ok(()), _) => "ok".to_string(),
            (Err(e), _) => format!("FAIL  {e}"),
        };
        println!("{:<9} {:<38} {:<9} {:<52} {tag}", c.menu, c.item, format!("{:?}", c.given), c.why);
        if let Err(e) = r {
            failed.push(format!("{} ▸ {} ({:?}): {e} — {}", c.menu, c.item, c.given, c.why));
        }
    }
    // Every item of these menus has a case: a new item comes with its own.
    let mut ui = Ui::start("menu-cases-coverage");
    let dir = ui.home.join("proj");
    std::fs::create_dir_all(&dir).unwrap();
    ui.harness.state_mut().open_folder_for_test(dir);
    ui.frames(3);
    let menus: std::collections::BTreeSet<&str> = MENU_CASES.iter().map(|c| c.menu).collect();
    for m in menus {
        // The menu's own rows: what appears when it is hovered, not the window around it.
        for _ in 0..2 {
            ui.key(egui::Key::Escape);
        }
        ui.frames(2);
        ui.click("Main Menu");
        // Rows only (a row's text is its label; headings like "Theme" are values).
        let rows = |ui: &Ui| -> std::collections::BTreeSet<String> {
            use egui_kittest::kittest::NodeT as _;
            ui.harness.query_all(By::new()).filter_map(|n| n.accesskit_node().label().map(|s| s.to_string())).filter(|s| !s.is_empty()).collect()
        };
        let with_main = rows(&ui);
        ui.harness.get_by_label(m).hover();
        ui.frames(4);
        for l in rows(&ui).difference(&with_main) {
            if !MENU_CASES.iter().any(|c| c.menu == m && l.starts_with(c.item)) {
                failed.push(format!("{m} ▸ {l}: no case"));
            }
        }
    }
    assert!(failed.is_empty(), "{} menu case(s) failed:\n{}", failed.len(), failed.join("\n"));
}

/// Purpose: every tool not marked `screen` leaves the screen as it was, so
/// flows running side by side need not take it in turn for them (and a new
/// tool that opens a tab, a tool window or a dialog without saying so is
/// caught here). Input: each Read tool not marked `screen`, called with no
/// arguments on a project with a file open. Expected: none is found changing
/// the screen (the window's own check, which logs a WARN in real use).
#[test]
fn tools_not_marked_screen_leave_the_screen_alone() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("screen-sweep");
    let proj = ui.home.join("shop");
    std::fs::create_dir_all(proj.join("src")).unwrap();
    std::fs::write(proj.join("src/order.json"), "{\"id\": 7}\n").unwrap();
    ui.harness.state_mut().open_folder_for_test(proj.clone());
    ui.frames(4);
    ui.harness.state_mut().open_file_for_test(&proj.join("src/order.json"));
    ui.frames(6);
    kernway::modules::register_builtin_tools();
    let tools: Vec<_> = kernway::automation::registry().into_iter().filter(|t| t.risk == kernway::automation::Risk::Read && !t.screen).collect();
    assert!(tools.len() > 50, "the sweep covers the read tools: {}", tools.len());
    // Waiting tools would only wait; the rest answer at once (an error for missing arguments is fine).
    for t in tools.iter().filter(|t| !t.name.contains("wait")) {
        let _rx = ui.harness.state_mut().mcp_call_for_test(t.name, serde_json::json!({}));
        ui.frames(5);
    }
    assert_eq!(ui.harness.state().screen_warnings_for_test(), Vec::<String>::new(), "these change the screen: mark them `screen`");
}

/// Purpose: the Endpoints window of a Kernway app (Spring's Mappings) —
/// each route with the access its HttpSecurity policy gives it, and a click
/// on where it is declared opens the file there. Input: a Cargo project with
/// a security policy and a builder's routes. Expected: the rows, then the
/// editor on main.rs at the DELETE route's line.
#[test]
fn kernway_endpoints_list_routes_with_their_access_and_open_where_declared() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("kernway-endpoints");
    let p = ui.home.join("shop");
    std::fs::create_dir_all(p.join("src")).unwrap();
    std::fs::write(p.join("Cargo.toml"), "[package]\nname = \"shop\"\nversion = \"0.1.0\"\nedition = \"2021\"\n").unwrap();
    std::fs::write(p.join("deploy.properties"), "app.name = shop\napp.port = 8080\n").unwrap();
    std::fs::write(
        p.join("src/main.rs"),
        "fn security_policy() -> SecurityLayer {\n    HttpSecurity::new()\n        .permit_all(\"/health\")\n        .request(\"DELETE\", \"/api/orders/{id}\", Access::HasRole(\"MANAGER\".into()))\n        .any_request(Access::Authenticated)\n        .build()\n}\n\nfn main() {\n    let app = KernwayApp::builder()\n        .get(\"/health\", health)\n        .delete(\"/api/orders/{id}\", orders::remove)\n        .get(\"/api/me\", me::show)\n        .layer(security_policy());\n}\n",
    )
    .unwrap();
    ui.harness.state_mut().open_folder_for_test(p.clone());
    mcp(&mut ui, "show_tool_window", serde_json::json!({ "name": "kernway-endpoints" })).unwrap();
    for _ in a_minute() {
        ui.frames(1);
        if ui.has("orders::remove") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(ui.has("3 routes") && ui.has("in 1 HttpSecurity policy"), "the summary");
    assert!(ui.has("role MANAGER") && ui.has("public") && ui.has("me::show"), "each route's access and handler");
    ui.click("main.rs:12");
    ui.frames(3);
    let a = mcp(&mut ui, "app_state", serde_json::json!({})).unwrap()["active"].clone();
    assert!(a["path"].as_str().is_some_and(|f| f.ends_with("src/main.rs")), "{a}");
    assert_eq!(a["line"], 12, "on the DELETE route");
    // The filter keeps the rows that say it.
    let f = ui.field("");
    f.focus();
    f.type_text("MANAGER");
    ui.frames(3);
    assert!(ui.has("orders::remove") && !ui.has("me::show"));
}

/// Purpose: tasks running side by side are told apart in the Run window — a
/// dropdown, not a row of tabs that scrolls away. Input: a task that ends
/// with 3, then one that ends with 0; the first is picked, then closed.
/// Expected: "All output" at first; both listed with how they ended; the
/// picked one's state beside it; closed, "All output" again and it is gone.
#[test]
fn a_tasks_output_is_picked_in_a_dropdown() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let mut ui = Ui::start("run-picker");
    let dir = ui.home.join("proj");
    std::fs::create_dir_all(&dir).unwrap();
    ui.harness.state_mut().open_folder_for_test(dir);
    ui.frames(3);
    for command in ["echo first; exit 3", "echo second"] {
        let rx = ui.harness.state_mut().mcp_call_for_test("run_task", serde_json::json!({ "command": command, "wait": true }));
        for _ in a_minute() {
            ui.frames(1);
            if rx.try_recv().is_ok() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
    let combo = |ui: &mut Ui| {
        // The Run window's: the widest on screen.
        let rects: Vec<_> = ui.harness.query_all(By::new().role(egui::accesskit::Role::ComboBox)).map(|n| n.rect()).collect();
        let at = rects.into_iter().max_by(|a, b| a.width().total_cmp(&b.width())).unwrap().center();
        ui.pointer(at, egui::PointerButton::Primary);
        ui.frames(4);
    };
    combo(&mut ui);
    assert!(ui.has("#2 echo second   exit 0"), "how the second ended");
    let at = ui.harness.get(By::new().label_contains("#1 echo first; exit 3   exit 3")).rect().center();
    ui.pointer(at, egui::PointerButton::Primary);
    ui.frames(4);
    assert!(ui.has("exit 3 · 0 s"), "the picked task's state beside it");
    ui.button("Close this ended task");
    ui.frames(3);
    combo(&mut ui);
    assert!(ui.has("#2 echo second") && !ui.has("#1 echo first"), "closed: gone from the list");
}
