//! Remote Hosts through the real window against a real OpenSSH server (Docker):
//! `tests/support/ssh-docker.sh`, then `KERNWAY_SSH_LIVE=1 cargo test --test ssh_ui_live`.
//!
//! Only what a user does: the stripe button, + New Host, the form, the master
//! password, a double-click, the password and host-key questions, typing in
//! the terminal, ⌘W. The test reads the window and, to check, the app's state.

#![allow(clippy::disallowed_methods)] // a test starts its tools itself (no window to keep quiet)

use eframe::egui::{self, Key, Modifiers};
use egui_kittest::Harness;
use egui_kittest::kittest::{By, NodeT, Queryable};
use kernway::app::App;
use std::path::PathBuf;
use std::time::{Duration, Instant};

fn live() -> bool {
    std::env::var("KERNWAY_SSH_LIVE").is_ok()
}

struct Ui {
    h: Harness<'static, App>,
    home: PathBuf,
}

impl Ui {
    fn start(name: &str) -> Self {
        let home = std::env::temp_dir().join(format!("kw-sshui-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(home.join("proj")).unwrap();
        // SAFETY: one test at a time touches the environment (--test-threads=1).
        unsafe {
            for k in ["HOME", "USERPROFILE", "APPDATA", "XDG_CONFIG_HOME"] {
                std::env::set_var(k, &home);
            }
            // The person's real keychain is never touched: "remembered" keys go here.
            std::env::set_var("KERNWAY_KEYCHAIN", home.join("keychain"));
        }
        let arg = home.join("proj").display().to_string();
        let h = Harness::builder().with_size(egui::vec2(1280.0, 800.0)).with_step_dt(1.0 / 60.0).allow_missing_glyphs().build_eframe(move |cc| App::new(cc, vec![arg.clone()]));
        let mut ui = Self { h, home };
        ui.frames(6);
        ui
    }

    fn frames(&mut self, n: usize) {
        for _ in 0..n {
            self.h.step();
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn has(&self, part: &str) -> bool {
        self.h.query_all_by_label_contains(part).next().is_some()
    }

    fn until(&mut self, what: &str, secs: u64, f: impl Fn(&mut Self) -> bool) {
        let t0 = Instant::now();
        while t0.elapsed() < Duration::from_secs(secs) {
            self.frames(1);
            if f(self) {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let screen = self.h.state_mut().ssh_screen_for_test();
        panic!("timed out: {what}; status: {}; screen: {screen:?}", self.h.state().status_for_test());
    }

    /// A real click (pointer down / up) on a widget, `count` times (2 = double-click).
    fn click_at(&mut self, at: egui::Pos2, count: usize) {
        // Earlier clicks must be over (else egui counts a triple click): half a second, as a person would.
        self.frames(30);
        self.h.event(egui::Event::PointerMoved(at));
        self.h.step();
        for _ in 0..count {
            self.h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
            self.h.step();
            self.h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
            self.h.step();
        }
        self.frames(3);
    }

    // The place is read after a pause, as a person looks before clicking: a
    // dialog sizes itself to its content in its first frames.
    fn click(&mut self, label: &str) {
        self.frames(30);
        let at = self.h.query_all_by_label(label).next().unwrap_or_else(|| panic!("no {label:?}")).rect().center();
        self.click_at(at, 1);
    }

    fn button(&mut self, label: &str) {
        self.frames(30);
        let at = self.h.get(By::new().role(egui::accesskit::Role::Button).label(label)).rect().center();
        self.click_at(at, 1);
    }

    /// A button inside the dialog titled `window` (another of the same name may be elsewhere).
    fn button_in(&mut self, window: &str, label: &str) {
        self.frames(30);
        let w = self.h.get(By::new().role(egui::accesskit::Role::Window).label(window)).rect();
        let at = self
            .h
            .query_all(By::new().role(egui::accesskit::Role::Button).label(label))
            .map(|n| n.rect())
            .find(|r| w.expand(1.0).contains_rect(*r))
            .unwrap_or_else(|| panic!("no {label:?} in {window:?}"))
            .center();
        self.click_at(at, 1);
    }

    fn type_text(&mut self, s: &str) {
        for ch in s.chars() {
            if ch == '\r' {
                self.h.key_press(Key::Enter);
            } else {
                self.h.event(egui::Event::Text(ch.to_string()));
            }
            self.frames(1);
        }
    }

    fn screen(&mut self) -> String {
        self.h.state_mut().ssh_screen_for_test().unwrap_or_default()
    }
}

impl Drop for Ui {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.home);
    }
}

#[test]
fn a_new_host_logs_in_with_a_password_after_the_host_key_question_and_runs_commands() {
    if !live() {
        return;
    }
    let mut ui = Ui::start("login");
    // The stripe: Remote Hosts; + New Host.
    ui.button("Remote Hosts — SSH terminals on your servers");
    assert!(ui.has("No hosts yet"));
    ui.button("New Host…");
    assert!(ui.has("New Host"));
    // The form.
    let fields = ui.h.get_all_by_role(egui::accesskit::Role::TextInput).collect::<Vec<_>>();
    // (the navigator's filter first) Name, Host, Port(22), User(…), …: by order.
    fields[1].focus();
    fields[1].type_text("docker-sshd");
    fields[2].focus();
    fields[2].type_text("127.0.0.1");
    drop(fields);
    ui.frames(2);
    // Port 22 → 2232, user → kw.
    ui.h.get(By::new().role(egui::accesskit::Role::TextInput).value("22")).focus();
    ui.frames(1);
    ui.h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    ui.type_text("2232");
    ui.h.get_all_by_role(egui::accesskit::Role::TextInput).nth(4).unwrap().focus();
    ui.frames(1);
    ui.h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    ui.type_text("kw");
    ui.click("Password");
    ui.button("Save");
    // The project has no master password yet: set one (the hosts are encrypted).
    ui.until("master password asked", 5, |u| u.has("Set Master Password"));
    let pw = "lantern river coffee bicycle";
    let fields = ui.h.get_all_by_role(egui::accesskit::Role::PasswordInput).collect::<Vec<_>>();
    for f in &fields {
        f.focus();
        f.type_text(pw);
    }
    drop(fields);
    ui.frames(3);
    ui.button("Set");
    ui.until("host listed", 5, |u| u.has("kw@127.0.0.1:2232"));
    // Double-click: a terminal tab; the password is asked (not saved).
    let at = ui.h.query_all_by_label("docker-sshd").next().unwrap().rect().center();
    ui.click_at(at, 2);
    ui.until("password asked", 10, |u| u.has("Password for kw@127.0.0.1:2232"));
    let f = ui.h.get(By::new().role(egui::accesskit::Role::PasswordInput));
    f.focus();
    f.type_text("pässwörd 123");
    ui.frames(2);
    ui.button("Connect");
    // An unknown server: its fingerprint, to accept.
    ui.until("host key question", 20, |u| u.has("Unknown Host"));
    assert!(ui.has("SHA256:"), "the fingerprint is shown");
    assert!(!ui.home.join(".ssh/known_hosts").exists(), "nothing remembered before the user accepts");
    ui.button("Connect");
    ui.until("logged in", 20, |u| u.h.state_mut().ssh_connected_for_test("docker-sshd"));
    let kh = std::fs::read_to_string(ui.home.join(".ssh/known_hosts")).unwrap();
    assert!(kh.starts_with("[127.0.0.1]:2232 "), "remembered: {kh}");
    // The terminal: a prompt; click into it and type.
    ui.until("prompt", 20, |u| u.screen().contains('$'));
    let r = ui.h.ctx.content_rect();
    ui.click_at(egui::pos2(r.center().x, r.center().y), 1);
    ui.type_text("echo kernway-$((6*7))\r");
    ui.until("command output", 20, |u| u.screen().contains("kernway-42"));
    // ⌘W closes the tab and logs out.
    ui.h.key_press_modifiers(Modifiers::COMMAND, Key::W);
    ui.frames(5);
    assert!(!ui.h.state_mut().ssh_connected_for_test("docker-sshd"), "logged out with its last terminal");
    // Again: no question now (a known host, and the password typed in this session).
    let at = ui.h.query_all_by_label("docker-sshd").next().unwrap().rect().center();
    ui.click_at(at, 2);
    ui.until("logged in again", 20, |u| u.h.state_mut().ssh_connected_for_test("docker-sshd") && u.screen().contains('$'));
    assert!(!ui.has("Unknown Host") && !ui.has("Password for"), "nothing asked");
}

#[test]
fn a_wrong_password_is_asked_again() {
    if !live() {
        return;
    }
    let mut ui = Ui::start("wrongpw");
    std::fs::create_dir_all(ui.home.join(".ssh")).unwrap();
    // Known host already (as after a first visit).
    let scan = std::process::Command::new("ssh-keyscan").args(["-p", "2232", "-t", "ed25519", "127.0.0.1"]).output().unwrap();
    std::fs::write(ui.home.join(".ssh/known_hosts"), &scan.stdout).unwrap();
    ui.button("Remote Hosts — SSH terminals on your servers");
    let rx = ui.h.state_mut().mcp_call_for_test("ssh_host_set", serde_json::json!({ "name": "pw", "host": "127.0.0.1", "port": 2232, "user": "kw", "auth": "password" }));
    ui.until("master password asked", 5, |u| u.has("Set Master Password"));
    let fields = ui.h.get_all_by_role(egui::accesskit::Role::PasswordInput).collect::<Vec<_>>();
    for f in &fields {
        f.focus();
        f.type_text("lantern river coffee bicycle");
    }
    drop(fields);
    ui.frames(3);
    ui.button("Set");
    let _ = rx.try_recv();
    ui.until("listed", 5, |u| u.has("kw@127.0.0.1:2232"));
    let at = ui.h.query_all_by_label("pw").next().unwrap().rect().center();
    ui.click_at(at, 2);
    ui.until("password asked", 10, |u| u.has("Password for kw@127.0.0.1:2232"));
    let f = ui.h.get(By::new().role(egui::accesskit::Role::PasswordInput));
    f.focus();
    f.type_text("wrong one");
    ui.frames(2);
    ui.button("Connect");
    ui.until("refused, asked again", 30, |u| u.has("The server refused the login"));
    let f = ui.h.get(By::new().role(egui::accesskit::Role::PasswordInput));
    f.focus();
    f.type_text("pässwörd 123");
    ui.frames(2);
    // Remember it this time.
    ui.click("Remember it (in the project's encrypted settings)");
    ui.button("Connect");
    ui.until("logged in", 20, |u| u.h.state_mut().ssh_connected_for_test("pw"));
    let v = ui.h.state_mut().mcp_call_for_test("ssh_hosts", serde_json::json!({}));
    let v = v.try_recv().unwrap().unwrap();
    assert!(!v.to_string().contains("pässwörd"), "agents never see the password: {v}");
    let raw = std::fs::read_to_string(ui.home.join("proj/.kernway").join(kernway::vault::FILE)).unwrap();
    assert!(!raw.contains("pässwörd"), "saved encrypted only");
}

#[test]
fn a_changed_host_key_is_refused_with_a_warning() {
    if !live() {
        return;
    }
    let mut ui = Ui::start("changed");
    std::fs::create_dir_all(ui.home.join(".ssh")).unwrap();
    std::fs::write(ui.home.join(".ssh/known_hosts"), "[127.0.0.1]:2232 ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl\n").unwrap();
    ui.button("Remote Hosts — SSH terminals on your servers");
    // A host made by an agent (MCP), with a key file.
    let key = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/ssh-studio/keys/id_ed25519");
    let rx = ui.h.state_mut().mcp_call_for_test("ssh_host_set", serde_json::json!({ "name": "web", "host": "127.0.0.1", "port": 2232, "user": "kw", "auth": "key", "key": key }));
    ui.until("master password asked", 5, |u| u.has("Set Master Password"));
    let fields = ui.h.get_all_by_role(egui::accesskit::Role::PasswordInput).collect::<Vec<_>>();
    for f in &fields {
        f.focus();
        f.type_text("lantern river coffee bicycle");
    }
    drop(fields);
    ui.frames(3);
    ui.button("Set");
    let _ = rx.try_recv();
    ui.until("listed", 5, |u| u.has("kw@127.0.0.1:2232"));
    let at = ui.h.query_all_by_label("web").next().unwrap().rect().center();
    ui.click_at(at, 2);
    ui.until("warning", 20, |u| u.has("Host Key Changed"));
    assert!(ui.has("impersonating"), "explained as a possible attack");
    assert!(!ui.h.query_all_by_label("Connect").any(|_| true), "no way to connect from it");
    ui.button("Close");
    assert!(!ui.h.state_mut().ssh_connected_for_test("web"));
    assert!(ui.screen().is_empty());
}

impl Ui {
    /// A project with files, a known server, and a host made by key (the master password set).
    fn with_key_host(&mut self, name: &str) {
        std::fs::create_dir_all(self.home.join(".ssh")).unwrap();
        let scan = std::process::Command::new("ssh-keyscan").args(["-p", "2232", "-t", "ed25519", "127.0.0.1"]).output().unwrap();
        std::fs::write(self.home.join(".ssh/known_hosts"), &scan.stdout).unwrap();
        self.button("Remote Hosts — SSH terminals on your servers");
        let key = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/ssh-studio/keys/id_ed25519");
        let rx = self.h.state_mut().mcp_call_for_test("ssh_host_set", serde_json::json!({ "name": name, "host": "127.0.0.1", "port": 2232, "user": "kw", "auth": "key", "key": key }));
        self.until("master password asked", 5, |u| u.has("Set Master Password"));
        let fields = self.h.get_all_by_role(egui::accesskit::Role::PasswordInput).collect::<Vec<_>>();
        for f in &fields {
            f.focus();
            f.type_text("lantern river coffee bicycle");
        }
        drop(fields);
        self.frames(3);
        self.button("Set");
        let _ = rx.try_recv();
        self.until("listed", 5, |u| u.has("kw@127.0.0.1:2232"));
    }

    fn sftp(&mut self) -> (PathBuf, Vec<String>, String, Vec<String>, Vec<String>) {
        self.h.state_mut().sftp_state_for_test().expect("an SFTP tab is active")
    }

    /// The widget labelled `label` that is furthest right (the server pane's).
    fn rightmost(&self, label: &str) -> egui::Pos2 {
        self.h.query_all_by_label(label).map(|n| n.rect().center()).max_by(|a, b| a.x.total_cmp(&b.x)).unwrap_or_else(|| panic!("no {label:?}"))
    }

    fn leftmost(&self, label: &str) -> egui::Pos2 {
        self.h.query_all_by_label(label).map(|n| n.rect().center()).min_by(|a, b| a.x.total_cmp(&b.x)).unwrap_or_else(|| panic!("no {label:?}"))
    }

    /// Drag with the real pointer from `a` to `b`.
    fn drag(&mut self, a: egui::Pos2, b: egui::Pos2) {
        self.frames(30);
        self.h.event(egui::Event::PointerMoved(a));
        self.h.step();
        self.h.event(egui::Event::PointerButton { pos: a, button: egui::PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
        self.h.step();
        for k in 1..=20 {
            let p = a + (b - a) * (k as f32 / 20.0);
            self.h.event(egui::Event::PointerMoved(p));
            self.h.step();
        }
        self.h.event(egui::Event::PointerButton { pos: b, button: egui::PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
        self.frames(3);
    }

    fn docker(&self, cmd: &str) -> String {
        let o = std::process::Command::new("docker").args(["exec", "kernway-studio-sshd", "sh", "-c", cmd]).output().unwrap();
        String::from_utf8_lossy(&o.stdout).into_owned()
    }
}

impl Ui {
    /// Click a menu item (not a button with the same name behind the menu).
    fn menu_item(&mut self, label: &str) {
        let at = self.h.get(By::new().role(egui::accesskit::Role::MenuItem).label(label)).rect().center();
        self.click_at(at, 1);
    }

    /// A real right-click.
    fn right_click(&mut self, at: egui::Pos2) {
        self.frames(30);
        self.h.event(egui::Event::PointerMoved(at));
        self.h.step();
        self.h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Secondary, pressed: true, modifiers: Modifiers::NONE });
        self.h.step();
        self.h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Secondary, pressed: false, modifiers: Modifiers::NONE });
        self.frames(3);
    }

    /// A click with modifiers (⌘ / ⇧).
    fn click_mod(&mut self, at: egui::Pos2, m: Modifiers) {
        self.frames(30);
        self.h.event(egui::Event::PointerMoved(at));
        self.h.event(egui::Event::ModifiersChanged(m));
        self.h.step();
        self.h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: true, modifiers: m });
        self.h.step();
        self.h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: false, modifiers: m });
        self.h.event(egui::Event::ModifiersChanged(Modifiers::NONE));
        self.frames(3);
    }

    /// Empty space at the bottom of a pane.
    fn pane_space(&self, server: bool) -> egui::Pos2 {
        let r = self.h.ctx.content_rect();
        egui::pos2(if server { r.max.x - 250.0 } else { r.min.x + 450.0 }, r.max.y - 150.0)
    }
}

#[test]
fn the_file_manager_works_like_a_commander() {
    if !live() {
        return;
    }
    let mut ui = Ui::start("sftp");
    let _ = ui.docker("rm -rf /config/kw-ui");
    for f in ["a.txt", "b.txt", "c.log"] {
        std::fs::write(ui.home.join("proj").join(f), format!("{f}\n")).unwrap();
    }
    std::fs::create_dir_all(ui.home.join("proj/down")).unwrap();
    ui.with_key_host("files-host");
    // Right-click the host ▸ Open SFTP (files).
    let at = ui.h.query_all_by_label("files-host").next().unwrap().rect().center();
    ui.right_click(at);
    ui.menu_item("New File Manager (SFTP)");
    ui.until("the server's home listed", 20, |u| u.h.state_mut().sftp_state_for_test().is_some_and(|s| s.2 == "/config"));
    // Server pane, right-click empty space ▸ New Folder.
    let p = ui.pane_space(true);
    ui.right_click(p);
    ui.click("New Folder…  F7");
    ui.until("name asked", 5, |u| u.has("Name on the server:"));
    ui.type_text("kw-ui\r");
    ui.until("folder made", 20, |u| u.sftp().3.contains(&"kw-ui".to_string()));
    let p = ui.rightmost("kw-ui");
    ui.click_at(p, 2);
    ui.until("in the folder", 20, |u| u.sftp().2 == "/config/kw-ui");
    // Upload two files at once: click, ⌘-click, F5 Upload (the bar).
    let a = ui.leftmost("a.txt");
    ui.click_at(a, 1);
    let b = ui.leftmost("b.txt");
    ui.click_mod(b, Modifiers::COMMAND);
    ui.button("F5 Upload");
    ui.until("uploaded", 20, |u| u.sftp().3.len() == 2 && u.sftp().4.iter().all(|x| x == "done"));
    assert_eq!(ui.docker("cd /config/kw-ui && cat a.txt b.txt"), "a.txt\nb.txt\n");
    // Rename both at once: click, ⇧-click (a range), F6.
    let a = ui.rightmost("a.txt");
    ui.click_at(a, 1);
    let b = ui.rightmost("b.txt");
    ui.click_mod(b, Modifiers::SHIFT);
    ui.button("F6 Rename");
    ui.until("names asked", 5, |u| u.has("New names of 2 items on the server"));
    ui.h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    ui.type_text("one.txt\rtwo.txt");
    ui.button("Rename");
    ui.until("renamed", 20, |u| u.sftp().3 == ["one.txt", "two.txt"]);
    // A new file on the server, edited in kernway.
    let p = ui.pane_space(true);
    ui.right_click(p);
    ui.click("New File…  ⇧F4");
    ui.type_text("notes.md\r");
    ui.until("file made", 20, |u| u.sftp().3.contains(&"notes.md".to_string()));
    let p = ui.rightmost("notes.md");
    ui.click_at(p, 2);
    ui.until("opened in the editor", 20, |u| u.h.state().active_title_for_test() == "notes.md");
    let r = ui.h.ctx.content_rect();
    ui.click_at(egui::pos2(r.center().x, r.min.y + 120.0), 1);
    ui.type_text("# written in kernway");
    ui.h.key_press_modifiers(Modifiers::COMMAND, Key::S);
    ui.until("uploaded on save", 20, |u| u.h.state().status_for_test().starts_with("Uploaded to files-host:/config/kw-ui/notes.md"));
    assert_eq!(ui.docker("cat /config/kw-ui/notes.md"), "# written in kernway");
    ui.click("SFTP: files-host");
    ui.until("file manager shown", 5, |u| u.h.state_mut().sftp_state_for_test().is_some());
    // Download two by dragging them onto this computer's pane (in its down folder).
    let p = ui.leftmost("down");
    ui.click_at(p, 2);
    ui.until("local down", 5, |u| u.sftp().0.ends_with("down"));
    let one = ui.rightmost("one.txt");
    ui.click_at(one, 1);
    let two = ui.rightmost("two.txt");
    ui.click_mod(two, Modifiers::COMMAND);
    let to = ui.pane_space(false);
    ui.drag(two, to);
    ui.until("downloaded", 20, |u| u.sftp().1 == ["one.txt", "two.txt"] && u.sftp().4.iter().all(|x| x == "done"));
    assert_eq!(std::fs::read_to_string(ui.home.join("proj/down/two.txt")).unwrap(), "b.txt\n");
    // Keys: select one.txt on the server, F8 → asked → Delete.
    let one = ui.rightmost("one.txt");
    ui.click_at(one, 1);
    ui.h.key_press(Key::F8);
    ui.frames(3);
    ui.until("asked", 5, |u| u.has("Delete one.txt on the server?"));
    let p = ui.h.query_all_by_label("Delete").map(|n| n.rect().center()).max_by(|a, b| a.y.total_cmp(&b.y)).unwrap();
    ui.click_at(p, 1);
    ui.until("deleted", 20, |u| !u.sftp().3.contains(&"one.txt".to_string()));
    // ⌫: up; right-click the folder ▸ Delete.
    ui.h.key_press(Key::Backspace);
    ui.until("home", 20, |u| u.sftp().2 == "/config");
    let p = ui.rightmost("kw-ui");
    ui.right_click(p);
    ui.click("Delete…  F8");
    ui.until("asked", 5, |u| u.has("Delete kw-ui on the server?"));
    let p = ui.h.query_all_by_label("Delete").map(|n| n.rect().center()).max_by(|a, b| a.y.total_cmp(&b.y)).unwrap();
    ui.click_at(p, 1);
    ui.until("deleted", 20, |u| !u.sftp().3.contains(&"kw-ui".to_string()));
    assert!(ui.docker("ls /config/kw-ui 2>&1 | head -1").contains("No such file"), "gone from the server");
    // Everything fits in the window.
    let w = ui.h.ctx.content_rect().max.x;
    assert!(ui.h.query_all_by_label_contains("F8 Delete").all(|n| n.rect().max.x <= w), "the bar fits");
}

#[test]
fn agents_list_upload_download_and_open_server_files() {
    if !live() {
        return;
    }
    let mut ui = Ui::start("sftp-mcp");
    let _ = ui.docker("rm -rf /config/kw-mcp && mkdir -p /config/kw-mcp && chown 1000:1000 /config/kw-mcp");
    std::fs::write(ui.home.join("proj/notes.md"), "# notes\n").unwrap();
    ui.with_key_host("agent-host");
    let call = |ui: &mut Ui, tool: &str, args: serde_json::Value| -> Result<serde_json::Value, String> {
        let rx = ui.h.state_mut().mcp_call_for_test(tool, args);
        let t0 = Instant::now();
        while t0.elapsed() < Duration::from_secs(30) {
            ui.frames(1);
            if let Ok(a) = rx.try_recv() {
                return a;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("{tool}: no answer");
    };
    // Not connected yet: the tools log in by themselves.
    let v = call(&mut ui, "ssh_sftp_upload", serde_json::json!({ "host": "agent-host", "local": "notes.md", "remote": "/config/kw-mcp/notes.md" })).unwrap();
    assert_eq!(v["bytes"], 8);
    let v = call(&mut ui, "ssh_sftp_list", serde_json::json!({ "host": "agent-host", "path": "/config/kw-mcp" })).unwrap();
    assert_eq!(v["entries"][0]["name"], "notes.md", "{v}");
    let v = call(&mut ui, "ssh_sftp_download", serde_json::json!({ "host": "agent-host", "remote": "/config/kw-mcp/notes.md", "local": "back.md" })).unwrap();
    assert_eq!(v["bytes"], 8);
    assert_eq!(std::fs::read_to_string(ui.home.join("proj/back.md")).unwrap(), "# notes\n");
    // Open in the editor; the agent edits the local copy with replace_in_file: uploaded.
    let v = call(&mut ui, "ssh_sftp_open", serde_json::json!({ "host": "agent-host", "path": "/config/kw-mcp/notes.md" })).unwrap();
    let local = v["local_copy"].as_str().unwrap().to_string();
    assert_eq!(ui.h.state().active_title_for_test(), "notes.md");
    call(&mut ui, "replace_in_file", serde_json::json!({ "path": local, "old": "# notes", "new": "# notes (by the agent)" })).unwrap();
    ui.until("uploaded", 20, |u| u.h.state().status_for_test().starts_with("Uploaded to agent-host:/config/kw-mcp/notes.md"));
    assert_eq!(ui.docker("cat /config/kw-mcp/notes.md"), "# notes (by the agent)\n");
    let e = call(&mut ui, "ssh_sftp_list", serde_json::json!({ "host": "agent-host", "path": "/no/such/dir" })).unwrap_err();
    assert!(e.to_lowercase().contains("no such") || e.contains("NoSuchFile"), "{e}");
    let _ = ui.docker("rm -rf /config/kw-mcp");
}

#[test]
fn hosts_are_grouped_in_folders_per_customer() {
    if !live() {
        return;
    }
    let mut ui = Ui::start("folders");
    ui.with_key_host("abc-web");
    let key = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/ssh-studio/keys/id_ed25519");
    let set = |ui: &mut Ui, name: &str, folder: &str| {
        let rx = ui.h.state_mut().mcp_call_for_test("ssh_host_set", serde_json::json!({ "name": name, "host": "127.0.0.1", "port": 2232, "user": "kw", "auth": "key", "key": key, "folder": folder }));
        ui.frames(3);
        rx.try_recv().unwrap().unwrap();
    };
    set(&mut ui, "abc-web", "ABC");
    set(&mut ui, "abc-db", "ABC");
    set(&mut ui, "def-api", "DEF");
    ui.frames(3);
    assert!(ui.has("ABC  (2)") && ui.has("DEF  (1)"), "a folder per customer");
    // Collapse ABC: its hosts hide; open it again.
    ui.click("ABC  (2)");
    assert!(!ui.has("abc-db"), "collapsed");
    ui.click("ABC  (2)");
    assert!(ui.has("abc-db"));
    // Hovering a host shows its two buttons: the terminal one opens a command line.
    let at = ui.h.query_all_by_label("abc-web").next().unwrap().rect().center();
    ui.h.event(egui::Event::PointerMoved(at));
    ui.frames(3);
    assert!(ui.has("New File Manager (SFTP)"), "the files button on hover");
    let t = ui.h.query(By::new().role(egui::accesskit::Role::Button).label("New Terminal (command line)")).unwrap().rect().center();
    ui.click_at(t, 1);
    ui.until("command line", 20, |u| u.screen().contains('$'));
    // Right-click ▸ Move to Folder ▸ DEF.
    let at = ui.h.query_all_by_label("abc-db").next().unwrap().rect().center();
    ui.right_click(at);
    ui.click("Move to Folder");
    ui.click("DEF");
    ui.until("moved", 5, |u| u.has("ABC  (1)") && u.has("DEF  (2)"));
    // Drag it back onto ABC.
    let from = ui.h.query_all_by_label("abc-db").next().unwrap().rect().center();
    let to = ui.h.query_all_by_label("ABC  (1)").next().unwrap().rect().center();
    ui.drag(from, to);
    ui.until("dragged back", 5, |u| u.has("ABC  (2)") && u.has("DEF  (1)"));
    // Rename the folder.
    let at = ui.h.query_all_by_label("ABC  (2)").next().unwrap().rect().center();
    ui.right_click(at);
    ui.click("Rename Folder…");
    ui.type_text("ABC Corp\r");
    ui.until("renamed", 5, |u| u.has("ABC Corp  (2)"));
    let v = ui.h.state_mut().mcp_call_for_test("ssh_hosts", serde_json::json!({}));
    let v = v.try_recv().unwrap().unwrap();
    let folder_of = |n: &str| v["hosts"].as_array().unwrap().iter().find(|h| h["name"] == n).unwrap()["folder"].clone();
    assert_eq!((folder_of("abc-web"), folder_of("abc-db"), folder_of("def-api")), (serde_json::json!("ABC Corp"), serde_json::json!("ABC Corp"), serde_json::json!("DEF")));
    // New Host in This Folder: the form starts in it.
    let at = ui.h.query_all_by_label("ABC Corp  (2)").next().unwrap().rect().center();
    ui.right_click(at);
    ui.click("New Host in This Folder…");
    assert!(ui.has("New Host"));
    assert!(ui.h.query(By::new().role(egui::accesskit::Role::TextInput).value("ABC Corp")).is_some(), "the folder filled in");
}

/// A file already on the server: double-click it in the file manager, its
/// contents show in kernway's editor; edit, ⌘S — the server's file is
/// overwritten. Changed on the server meanwhile: opening it again shows the
/// server's version.
#[test]
fn a_server_file_opens_in_the_editor_and_saving_overwrites_it_on_the_server() {
    if !live() {
        return;
    }
    let mut ui = Ui::start("sftp-edit");
    let _ = ui.docker("rm -rf /config/kw-edit && mkdir /config/kw-edit && printf 'port=8080\\nmode=dev\\n' > /config/kw-edit/app.conf && chown -R 1000:1000 /config/kw-edit");
    ui.with_key_host("edit-host");
    let at = ui.h.query_all_by_label("edit-host").next().unwrap().rect().center();
    ui.right_click(at);
    ui.menu_item("New File Manager (SFTP)");
    ui.until("the server's home listed", 20, |u| u.sftp().2 == "/config");
    let p = ui.rightmost("kw-edit");
    ui.click_at(p, 2);
    ui.until("in the folder", 20, |u| u.sftp().2 == "/config/kw-edit" && u.sftp().3.contains(&"app.conf".to_string()));
    // Double-click the file: it opens in the editor with the server's contents.
    let p = ui.rightmost("app.conf");
    ui.click_at(p, 2);
    ui.until("opened in the editor", 20, |u| u.h.state().active_title_for_test() == "app.conf");
    assert_eq!(ui.h.state().active_text_for_test(), "port=8080\nmode=dev\n", "the server's contents");
    assert!(!ui.h.state().active_dirty_for_test());
    // Edit: replace everything, ⌘S.
    let r = ui.h.ctx.content_rect();
    ui.click_at(egui::pos2(r.center().x, r.min.y + 120.0), 1);
    ui.h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    ui.type_text("port=9090");
    ui.h.key_press(Key::Enter);
    ui.type_text("mode=prod");
    ui.h.key_press(Key::Enter);
    ui.frames(3);
    assert!(ui.h.state().active_dirty_for_test(), "edited");
    ui.h.key_press_modifiers(Modifiers::COMMAND, Key::S);
    ui.until("uploaded on save", 20, |u| u.h.state().status_for_test().starts_with("Uploaded to edit-host:/config/kw-edit/app.conf"));
    assert_eq!(ui.docker("cat /config/kw-edit/app.conf"), "port=9090\nmode=prod\n", "overwritten on the server");
    assert_eq!(ui.docker("ls /config/kw-edit"), "app.conf\n", "the same file, no copy beside it");
    assert_eq!(ui.docker("stat -c %U /config/kw-edit/app.conf"), "kw\n", "still the user's file");
    // Someone changes it on the server; opening it again shows their version.
    let _ = ui.docker("printf 'port=7070\\n' > /config/kw-edit/app.conf");
    ui.click("SFTP: edit-host");
    ui.until("file manager shown", 5, |u| u.h.state_mut().sftp_state_for_test().is_some());
    let p = ui.rightmost("app.conf");
    ui.click_at(p, 2);
    ui.until("the server's new version", 20, |u| u.h.state().active_text_for_test() == "port=7070\n");

    // Changed on the server while it is open here: saving asks first.
    let _ = ui.docker("printf 'port=6060\\n# by ops\\n' > /config/kw-edit/app.conf");
    let edit = |ui: &mut Ui, text: &str| {
        let r = ui.h.ctx.content_rect();
        ui.click_at(egui::pos2(r.center().x, r.min.y + 120.0), 1);
        ui.h.key_press_modifiers(Modifiers::COMMAND, Key::A);
        ui.type_text(text);
        ui.h.key_press(Key::Enter);
        ui.frames(2);
        ui.h.key_press_modifiers(Modifiers::COMMAND, Key::S);
    };
    edit(&mut ui, "port=5050");
    ui.until("asked", 20, |u| u.has("File Changed on the Server"));
    assert_eq!(ui.docker("cat /config/kw-edit/app.conf"), "port=6060\n# by ops\n", "nothing written yet");
    // Compare: the server's version → mine.
    ui.button("Compare");
    ui.until("differences", 10, |u| u.has("Server's version → yours"));
    assert!(ui.has("# by ops") && ui.has("port=5050"), "both sides shown");
    // Cancel: the server keeps theirs; mine stays here.
    ui.button("Cancel");
    assert!(!ui.has("File Changed on the Server"));
    assert_eq!(ui.docker("cat /config/kw-edit/app.conf"), "port=6060\n# by ops\n");
    assert!(ui.h.state().status_for_test().starts_with("Not uploaded"), "{}", ui.h.state().status_for_test());
    // Save again ▸ Use Server's Version: theirs in the editor.
    ui.h.key_press_modifiers(Modifiers::COMMAND, Key::S);
    edit(&mut ui, "port=5050");
    ui.until("asked again", 20, |u| u.has("File Changed on the Server"));
    ui.button("Use Server's Version");
    ui.until("theirs in the editor", 10, |u| u.h.state().active_text_for_test() == "port=6060\n# by ops\n");
    // Now based on theirs: a save goes straight up.
    edit(&mut ui, "port=4040");
    ui.until("uploaded", 20, |u| u.h.state().status_for_test().starts_with("Uploaded to edit-host:/config/kw-edit/app.conf"));
    assert_eq!(ui.docker("cat /config/kw-edit/app.conf"), "port=4040\n");
    // Changed again on the server ▸ Overwrite: mine wins.
    let _ = ui.docker("printf 'port=3030\\n' > /config/kw-edit/app.conf");
    edit(&mut ui, "port=2020");
    ui.until("asked", 20, |u| u.has("File Changed on the Server"));
    ui.button("Overwrite");
    ui.until("overwritten", 20, |u| u.h.state().status_for_test().starts_with("Uploaded to edit-host:/config/kw-edit/app.conf"));
    assert_eq!(ui.docker("cat /config/kw-edit/app.conf"), "port=2020\n");
    let _ = ui.docker("rm -rf /config/kw-edit");
}

/// An MCP tool, answered while the window keeps drawing (setting up what the
/// test is not about).
fn mcp(ui: &mut Ui, tool: &str, args: serde_json::Value) -> Result<serde_json::Value, String> {
    let rx = ui.h.state_mut().mcp_call_for_test(tool, args);
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs(30) {
        ui.frames(1);
        if let Ok(r) = rx.try_recv() {
            return r;
        }
    }
    Err(format!("{tool}: no answer"))
}

/// `PING` to the cache through `port` here: its answer (empty when nothing listens).
fn ping(port: u16) -> String {
    use std::io::{Read, Write};
    let Ok(mut s) = std::net::TcpStream::connect_timeout(&format!("127.0.0.1:{port}").parse().unwrap(), Duration::from_secs(2)) else { return String::new() };
    let _ = s.set_read_timeout(Some(Duration::from_secs(3)));
    let _ = s.write_all(b"PING\r\n");
    let mut buf = [0u8; 64];
    let n = s.read(&mut buf).unwrap_or(0);
    String::from_utf8_lossy(&buf[..n]).to_string()
}

/// Purpose: a person adds a tunnel to a host, starts it, uses it, edits and
/// removes it — all in the host's Tunnels dialog. Input: the SSH test server
/// and, behind it, a cache on a private network (tests/support/tunnel-docker.sh
/// up). Expected: Save stays off until the form is valid (the reason shown in
/// red); Start asks the host key once, then the row says "listening on
/// 127.0.0.1:46379" and the cache answers PONG through it; Stop closes the
/// port; Edit keeps the values; Remove empties the list.
#[test]
fn tunnels_are_added_started_edited_and_removed_through_the_window() {
    if !live() {
        return;
    }
    // The project's settings exist (unlocked by typing their password), and a host.
    let pw = "tunnel lantern river";
    let mut ui = Ui::start("tunnels");
    let proj = ui.home.join("proj");
    std::fs::create_dir_all(proj.join(".kernway")).unwrap();
    kernway::vault::Vault::create(pw).unwrap().save(&proj.join(".kernway")).unwrap();
    ui.h.state_mut().open_folder_for_test(proj);
    ui.until("unlock asked", 5, |u| u.has("Unlock Project Settings"));
    let f = ui.h.get(By::new().role(egui::accesskit::Role::PasswordInput));
    f.focus();
    f.type_text(pw);
    ui.frames(2);
    ui.button("Unlock");
    ui.until("unlocked", 5, |u| !u.has("Unlock Project Settings"));
    let key = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/ssh-studio/keys/id_ed25519");
    mcp(&mut ui, "ssh_host_set", serde_json::json!({ "name": "box", "host": "127.0.0.1", "port": 2232, "user": "kw", "auth": "key", "key": key })).unwrap();
    // Remote Hosts; the host's right-click ▸ Tunnels….
    ui.button("Remote Hosts — SSH terminals on your servers");
    ui.until("host listed", 5, |u| u.has("kw@127.0.0.1:2232"));
    let at = ui.h.query_all_by_label("box").next().unwrap().rect().center();
    ui.frames(30);
    ui.h.event(egui::Event::PointerMoved(at));
    ui.h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Secondary, pressed: true, modifiers: Modifiers::NONE });
    ui.h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Secondary, pressed: false, modifiers: Modifiers::NONE });
    ui.frames(4);
    ui.click("Tunnels…");
    ui.until("the Tunnels dialog", 5, |u| u.has("Tunnels — box"));
    assert!(ui.has("No tunnels yet"), "an empty list says what tunnels are for");
    // Add: Save is off until the form is valid, with the reason in red.
    ui.button_in("Tunnels — box", "Add Tunnel…");
    ui.until("the form", 5, |u| u.has("New Tunnel"));
    let save_off = |u: &Ui| u.h.get(By::new().role(egui::accesskit::Role::Button).label("Save")).accesskit_node().is_disabled();
    assert!(save_off(&ui), "Save is off on an empty form");
    // The first field has the focus: typing goes straight into it.
    let first = ui.h.get_all_by_role(egui::accesskit::Role::TextInput).filter(|n| n.is_focused()).count();
    assert_eq!(first, 1, "one field focused when the form opens");
    ui.type_text("1");
    assert!(ui.h.query_all(By::new().role(egui::accesskit::Role::TextInput).value("1")).next().is_some(), "typed into the first field");
    ui.h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    ui.h.key_press(Key::Backspace);
    ui.frames(2);
    assert!(ui.has("the host to forward to is needed"), "and says why");
    let fields = ui.h.get_all_by_role(egui::accesskit::Role::TextInput).collect::<Vec<_>>();
    // (the navigator's filter first) Port here, To host, To port.
    let n = fields.len();
    fields[n - 3].focus();
    fields[n - 3].type_text("46379");
    fields[n - 2].focus();
    fields[n - 2].type_text("kwstudio-tunnel-cache");
    drop(fields);
    ui.frames(2);
    assert!(save_off(&ui), "still off: no port to forward to");
    let f = ui.h.get_all_by_role(egui::accesskit::Role::TextInput).last().unwrap();
    f.focus();
    f.type_text("6379");
    ui.frames(2);
    assert!(!save_off(&ui), "valid now");
    ui.button("Save");
    ui.until("back to the list", 5, |u| u.has("-L 46379:kwstudio-tunnel-cache:6379"));
    assert!(ui.has("stopped"));
    assert!(ping(46379).is_empty(), "nothing listens before Start");
    // Start: the host key is asked once; then it listens and carries the cache's PONG.
    ui.button_in("Tunnels — box", "Start");
    ui.until("host key question", 20, |u| u.has("Unknown Host"));
    ui.button("Connect");
    ui.until("listening", 20, |u| u.has("listening on 127.0.0.1:46379"));
    assert!(ping(46379).contains("+PONG"), "the cache behind the server answers through the tunnel");
    // Stop closes the port.
    ui.button_in("Tunnels — box", "Stop");
    ui.until("stopped", 5, |u| u.has("stopped"));
    ui.frames(10);
    assert!(!ping(46379).contains("+PONG"), "nothing carried after Stop");
    // Edit keeps the values; a new port.
    ui.button_in("Tunnels — box", "Edit…");
    ui.until("edit form", 5, |u| u.has("Edit Tunnel"));
    let f = ui.h.get(By::new().role(egui::accesskit::Role::TextInput).value("46379"));
    f.focus();
    ui.frames(1);
    ui.h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    // Enter saves.
    ui.type_text("46380\r");
    ui.until("changed", 5, |u| u.has("-L 46380:kwstudio-tunnel-cache:6379"));
    // Remove: the list is empty again; Close closes the dialog.
    ui.button_in("Tunnels — box", "Remove");
    ui.until("removed", 5, |u| u.has("No tunnels yet"));
    ui.button_in("Tunnels — box", "Close");
    ui.frames(3);
    assert!(!ui.has("Tunnels — box"));
    let v = mcp(&mut ui, "ssh_tunnels", serde_json::json!({ "host": "box" })).unwrap();
    assert_eq!(v["hosts"][0]["tunnels"], serde_json::json!([]), "saved without it");
}
