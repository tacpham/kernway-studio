//! A tour of every screen, switching between them the ways a person does,
//! with a picture of each step: to review the app's look and transitions.
//! Off by default (it renders with wgpu); run it with
//!
//!     KERNWAY_TOUR=<folder for the pictures> cargo test --test ui_tour -- --nocapture
//!
//! It works on a copy of `samples/microshop` inside a throwaway Git
//! repository (a monorepo, like the user's), in its own HOME.

#![allow(clippy::disallowed_methods)] // a test starts its tools itself (no window to keep quiet)

use eframe::egui;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use kernway::app::App;
use std::path::{Path, PathBuf};

struct Tour {
    h: Harness<'static, App>,
    out: PathBuf,
    n: usize,
    home: PathBuf,
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap().flatten() {
        let p = e.path();
        let name = e.file_name();
        if name == "target" || name == "node_modules" || name == ".kernway" {
            continue;
        }
        if p.is_dir() {
            copy_dir(&p, &to.join(&name));
        } else {
            std::fs::copy(&p, to.join(&name)).unwrap();
        }
    }
}

impl Tour {
    fn frames(&mut self, n: usize) {
        self.h.run_steps(n);
    }

    /// A picture of the screen now, named after the step.
    fn shot(&mut self, what: &str) {
        self.frames(4);
        self.n += 1;
        let img = self.h.render().expect("render");
        let f = self.out.join(format!("{:02}-{what}.png", self.n));
        img.save(&f).unwrap();
        println!("shot {}", f.display());
    }

    /// Click the first widget whose label contains `part`.
    fn click(&mut self, part: &str) {
        let n = self.h.query_all_by_label_contains(part).next();
        match n {
            Some(n) => n.click(),
            None => panic!("no widget labelled like {part:?}"),
        }
        self.frames(4);
    }

    /// Click the widget labelled exactly `label`.
    /// (The leftmost one: the tool stripe's.)
    fn click_exact(&mut self, label: &str) {
        let n = self.h.query_all_by_label(label).min_by(|a, b| a.rect().min.x.total_cmp(&b.rect().min.x)).expect("a widget");
        n.click();
        self.frames(4);
    }

    /// Where the left tool window ends: the first column right of the stripe
    /// where the panel's colour turns into the editor's (at y = 400).
    fn panel_edge(&mut self) -> f32 {
        self.frames(2);
        // The content's right edge + the frame's margin: the resize handle.
        self.h.state().left_panel_right_for_test().map(|x| x + 6.0).unwrap_or(300.0)
    }

    /// Drag from x=`from` to x=`to` at mid height: a picture while dragging and after.
    fn drag_edge(&mut self, from: f32, to: f32, what: &str) {
        let y = 400.0;
        self.h.event(egui::Event::PointerMoved(egui::pos2(from, y)));
        self.frames(2);
        self.h.event(egui::Event::PointerButton { pos: egui::pos2(from, y), button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() });
        self.frames(1);
        for k in 1..=10 {
            let x = from + (to - from) * k as f32 / 10.0;
            self.h.event(egui::Event::PointerMoved(egui::pos2(x, y)));
            self.frames(1);
        }
        self.n += 1;
        let img = self.h.render().expect("render");
        img.save(self.out.join(format!("{:02}-{what}-dragging.png", self.n))).unwrap();
        // Never a black gap while dragging (the window's background showing through).
        let black = (60..800).step_by(10).any(|y| (40..1000u32).collect::<Vec<_>>().windows(20).any(|w| w.iter().all(|&x| img.get_pixel(x, y).0[..3].iter().map(|c| *c as u32).sum::<u32>() < 40)));
        assert!(!black, "a black gap while dragging ({what})");
        self.h.event(egui::Event::PointerButton { pos: egui::pos2(to, y), button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() });
        self.shot(what);
    }

    /// Let real time pass (debounced searches, workers).
    fn wait(&mut self, ms: u64) {
        let t0 = std::time::Instant::now();
        while t0.elapsed() < std::time::Duration::from_millis(ms) {
            self.frames(1);
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    fn key(&mut self, m: egui::Modifiers, k: egui::Key) {
        self.h.key_press_modifiers(m, k);
        self.frames(4);
    }
}

#[test]
fn tour_every_screen() {
    let Ok(out) = std::env::var("KERNWAY_TOUR") else {
        eprintln!("set KERNWAY_TOUR=<folder> to run the tour");
        return;
    };
    let out = PathBuf::from(out);
    let _ = std::fs::remove_dir_all(&out);
    std::fs::create_dir_all(&out).unwrap();
    let home = std::env::temp_dir().join(format!("kw-tour-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    // SAFETY: this test is alone in its binary.
    unsafe {
        for k in ["HOME", "USERPROFILE", "APPDATA", "XDG_CONFIG_HOME"] {
            std::env::set_var(k, &home);
        }
        // The person's real keychain is never touched: "remembered" keys go here.
        std::env::set_var("KERNWAY_KEYCHAIN", home.join("keychain"));
        // No schema downloads: the tour is the same with or without a network.
        std::env::set_var("KERNWAY_OFFLINE", "1");
    }
    // A fake `docker`: the Services window looks the same on every machine.
    let fake = home.join("docker");
    std::fs::write(
        &fake,
        r#"#!/bin/sh
case "$*" in
  *"config --services"*) printf 'postgres\nkafka\ncatalog-service\norder-service\npayment-service\ngateway\n' ;;
  *"ps -a --format json"*)
    echo '{"Name":"microshop-postgres-1","Service":"postgres","State":"running","Health":"healthy","Image":"postgres:16","Publishers":[{"PublishedPort":5432,"TargetPort":5432}]}'
    echo '{"Name":"microshop-kafka-1","Service":"kafka","State":"running","Health":"","Image":"apache/kafka:3.8","Publishers":[{"PublishedPort":9092,"TargetPort":9092}]}'
    echo '{"Name":"microshop-catalog-service-1","Service":"catalog-service","State":"running","Health":"","Image":"microshop-catalog","Publishers":[{"PublishedPort":18082,"TargetPort":8080},{"PublishedPort":5102,"TargetPort":5005}]}'
    echo '{"Name":"microshop-order-service-1","Service":"order-service","State":"exited","Status":"Exited (1) 2 minutes ago","Health":"","Image":"microshop-order","Publishers":[]}' ;;
  *" logs "*) printf 'catalog-service-1  | Started CatalogApplication in 3.912 seconds\ncatalog-service-1  | Tomcat started on port 8080 (http)\n' ;;
  *) echo "docker $*" ;;
esac
"#,
    )
    .unwrap();
    #[cfg(unix)]
    std::fs::set_permissions(&fake, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    unsafe { std::env::set_var("KERNWAY_DOCKER", &fake) };
    // The sample inside a monorepo (like kernway's own samples/).
    let mono = home.join("mono");
    let proj = mono.join("samples/microshop");
    copy_dir(&PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("samples/microshop"), &proj);
    std::fs::write(mono.join("README.md"), "mono\n").unwrap();
    std::process::Command::new("git").arg("-C").arg(&mono).args(["init", "-q", "-b", "main"]).status().unwrap();
    // The app's own theme decides (the harness defaults to dark before the app starts).
    let h = Harness::builder().with_size(egui::vec2(1400.0, 860.0)).with_theme(egui::Theme::Light).wgpu().build_eframe(|cc| App::new(cc, vec![]));
    let mut t = Tour { h, out, n: 0, home };
    t.frames(6);
    let cmd = egui::Modifiers::COMMAND;
    let shift = egui::Modifiers::SHIFT;

    t.shot("welcome");
    t.h.state_mut().open_folder_for_test(proj.clone());
    t.frames(10);
    t.shot("project-open");
    let java = proj.join("order-service/src/main/java/com/acme/shop/order/OrderController.java");
    let java = if java.exists() { java } else { walk_first(&proj, "java").expect("a java file") };
    t.h.state_mut().open_file_for_test(&java);
    t.frames(10);
    t.h.state_mut().caret_at_for_test(20, 8);
    t.shot("java-editor");
    // The editor's right-click menu, with a module's submenu open.
    t.h.state_mut().add_module(Box::new(Demo)).unwrap();
    t.h.state_mut().editor_menu_for_test();
    t.frames(4);
    t.h.query_all_by_label_contains("Demo Tools").next().unwrap().hover();
    t.frames(6);
    t.shot("editor-menu-submenu");
    t.key(egui::Modifiers::NONE, egui::Key::Escape);
    t.frames(2);
    // Main Menu ▸ File, and the Project tree's right-click menu ▸ Git: every
    // submenu looks the same (chrome::submenu_row).
    t.click_exact("Main Menu");
    t.h.get_by_label("File").hover();
    t.frames(6);
    t.shot("main-menu-submenu");
    t.key(egui::Modifiers::NONE, egui::Key::Escape);
    t.frames(4);
    t.h.get(egui_kittest::kittest::By::new().role(egui::accesskit::Role::TreeItem).label("pom.xml")).click_secondary();
    t.frames(4);
    t.h.get_by_label("Git").hover();
    t.frames(6);
    t.shot("tree-menu-submenu");
    t.key(egui::Modifiers::NONE, egui::Key::Escape);
    t.frames(4);
    // The json module: Convert to ▸, and the JSONPath dialog.
    t.h.state_mut().open_file_for_test(&proj.join("http-client.env.json"));
    t.frames(8);
    t.h.state_mut().editor_menu_for_test();
    t.frames(4);
    t.h.query_all_by_label_contains("Convert to").next().unwrap().hover();
    t.frames(6);
    t.shot("json-convert-menu");
    t.key(egui::Modifiers::NONE, egui::Key::Escape);
    t.frames(2);
    let rx = t.h.state_mut().mcp_call_for_test("json_query_dialog", serde_json::json!({ "path": proj.join("http-client.env.json"), "query": "$..gateway" }));
    t.frames(8);
    let _ = rx.try_recv();
    t.shot("json-query");
    t.key(egui::Modifiers::NONE, egui::Key::Escape);
    t.frames(4);
    // The csv module: the Table view (a row with an extra field is flagged).
    let csv = proj.join("orders.csv");
    let mut text = String::from("id,customer,city,total,status\n");
    for i in 1..=60 {
        text.push_str(&format!("{i},Khách {i},{},{}.50,{}\n", ["Hà Nội", "Huế", "Đà Nẵng", "Sài Gòn"][i % 4], i * 3, if i == 7 { "paid,late" } else { "paid" }));
    }
    std::fs::write(&csv, text).unwrap();
    let _ = t.h.state_mut().mcp_call_for_test("csv_view", serde_json::json!({ "path": csv, "view": "Table" }));
    t.frames(10);
    t.shot("csv-table");
    // The vault module: Set Master Password, with the strength meter.
    let _ = t.h.state_mut().mcp_call_for_test("vault_set_password_dialog", serde_json::json!({}));
    t.frames(4);
    for f in t.h.get_all_by_role(egui::accesskit::Role::PasswordInput).collect::<Vec<_>>() {
        f.focus();
        f.type_text("lantern river coffee bicycle");
    }
    t.frames(4);
    t.shot("vault-set-password");
    t.key(egui::Modifiers::NONE, egui::Key::Escape);
    t.frames(4);
    // The docker module: Services with a service's logs.
    let _ = t.h.state_mut().mcp_call_for_test("docker_show", serde_json::json!({ "service": "catalog-service" }));
    for _ in 0..50 {
        t.frames(2);
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    t.shot("docker-services");
    // The shell module: a script with Simulate… and Debug (runs for real).
    let script = proj.join("deploy.sh");
    std::fs::write(&script, "#!/bin/bash\nset -e\nAPP=shop\nif [ -d releases ]; then\n  ls releases\nfi\nrm -rf releases/old\nsystemctl restart $APP\n").unwrap();
    t.h.state_mut().open_file_for_test(&script);
    t.frames(6);
    t.shot("shell-script");
    // The terminal module: a shell in the project's folder.
    unsafe { std::env::set_var("KERNWAY_SHELL", "/bin/sh") };
    let _ = t.h.state_mut().mcp_call_for_test("terminal_open", serde_json::json!({}));
    t.frames(4);
    let _ = t.h.state_mut().mcp_call_for_test("terminal_send", serde_json::json!({ "text": "export PS1='$ '; clear; echo \"kernway terminal\"; ls" }));
    for _ in 0..40 {
        t.frames(2);
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    t.shot("terminal");
    // The left side, one by one, then back.
    for (part, what) in [("Database Navigator", "db-nav"), ("HTTP — requests", "http-nav"), ("Remote Hosts", "ssh-nav"), ("Commit — changes", "commit"), ("Project", "project-again")] {
        t.click(part);
        t.shot(what);
    }
    // Drag the left panel's edge wide, then narrow (it must stay painted).
    // Commit again then Project: the Commit window must give way.
    t.key(cmd, egui::Key::Num0);
    t.shot("commit-by-key");
    // Drag the Commit window's edge wide, then narrow (it must stay painted).
    let edge = t.panel_edge();
    println!("left panel edge at x={edge}");
    t.drag_edge(edge - 1.0, 1100.0, "drag-wide");
    let edge = t.panel_edge();
    println!("after: x={edge}");
    t.drag_edge(edge - 1.0, 120.0, "drag-narrow");
    let edge = t.panel_edge();
    println!("after: x={edge}");
    t.drag_edge(edge - 1.0, 340.0, "drag-back");
    println!("after: x={}", t.panel_edge());

    t.click("Database Navigator");
    t.shot("db-after-commit");
    t.click("Database Navigator");
    t.shot("db-closed");
    // The bottom tool windows.
    for (part, what) in [("Run — output", "run-console"), ("Events (SQL", "events"), ("Git — history", "git-history")] {
        t.click(part);
        t.shot(what);
    }
    // The stripe's Debug button (the toolbar has a "Debug '…'" one too).
    t.click_exact("Debug");
    t.shot("debug");
    t.click_exact("Debug");
    t.shot("bottom-closed");
    // Other kinds of files.
    for (file, what) in [(proj.join("requests.http"), "http-file"), (walk_first(&proj, "sql").unwrap(), "sql-file"), (proj.join("compose.yaml"), "yaml-file"), (proj.join("README.md"), "markdown-file")] {
        t.h.state_mut().open_file_for_test(&file);
        t.frames(8);
        t.shot(what);
    }
    // Popups and dialogs.
    t.key(cmd | shift, egui::Key::O);
    t.h.event(egui::Event::Text("order".into()));
    t.frames(8);
    t.shot("go-to-file");
    t.key(egui::Modifiers::NONE, egui::Key::Escape);
    t.h.state_mut().open_file_for_test(&java);
    t.frames(6);
    t.key(cmd, egui::Key::F12);
    t.shot("file-structure");
    t.key(egui::Modifiers::NONE, egui::Key::Escape);
    t.key(cmd, egui::Key::F);
    t.h.event(egui::Event::Text("order".into()));
    t.frames(4);
    t.shot("find-bar");
    t.key(cmd, egui::Key::R);
    t.shot("replace-bar");
    t.key(egui::Modifiers::NONE, egui::Key::Escape);
    t.key(cmd | shift, egui::Key::F);
    t.h.event(egui::Event::Text("Order".into()));
    t.wait(800);
    t.shot("find-in-files");
    t.key(egui::Modifiers::NONE, egui::Key::Escape);
    t.shot("after-find-in-files");
    t.key(cmd | shift, egui::Key::A);
    t.h.event(egui::Event::Text("debug".into()));
    t.frames(4);
    t.shot("find-action");
    t.key(egui::Modifiers::NONE, egui::Key::Escape);
    t.h.state_mut().open_configurations_for_test();
    t.frames(6);
    t.shot("run-debug-configurations");
    t.key(egui::Modifiers::NONE, egui::Key::Escape);
    t.shot("after-configurations");
    // Local History: an agent's decision (checkpoint + edit), shown with its request.
    for (tool, args) in [
        ("local_history_checkpoint", serde_json::json!({ "label": "Add discount", "request": "add a discount to the order total" })),
        ("replace_in_file", serde_json::json!({ "path": java, "old": "class", "new": "class" })),
        ("replace_in_file", serde_json::json!({ "path": proj.join("README.md"), "old": "# microshop", "new": "# microshop\n\nOrders now get a discount." })),
        ("local_history", serde_json::json!({ "path": proj, "show": true })),
    ] {
        let rx = t.h.state_mut().mcp_call_for_test(tool, args);
        for _ in 0..500 {
            t.frames(1);
            if rx.try_recv().is_ok() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
    t.frames(10);
    t.shot("local-history");
    // The agent on the right.
    if t.h.query_all_by_label_contains("Agent chat").next().is_some() {
        t.click("Agent chat");
        t.shot("agent");
        t.click("Agent chat");
    }
    // Close every tab: the empty editor with a project.
    for _ in 0..12 {
        t.key(cmd, egui::Key::W);
    }
    t.shot("all-tabs-closed");
    println!("home {}", t.home.display());
}

fn walk_first(dir: &Path, ext: &str) -> Option<PathBuf> {
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).ok()?.flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.extension().is_some_and(|x| x == ext) {
                return Some(p);
            }
        }
    }
    None
}

/// A module with a submenu in the editor's right-click menu (for the shot).
struct Demo;

impl kernway::module::Module for Demo {
    fn id(&self) -> &'static str {
        "demo"
    }
    fn description(&self) -> &'static str {
        "a submenu in the editor's right-click menu"
    }
    fn mcp_tools(&self) -> Vec<kernway::module::McpTool> {
        let o = serde_json::json!({ "type": "object" });
        vec![kernway::module::McpTool { screen: false, name: "demo_state", group: "demo", risk: kernway::module::Risk::Read, description: "state", params: o }]
    }
    fn context_menu(&self, at: &kernway::module::ContextAt, _h: &dyn kernway::module::Host) -> Vec<kernway::module::Command> {
        use kernway::module::{Command, ContextAt};
        if !matches!(at, ContextAt::Editor { .. }) {
            return vec![];
        }
        let c = |l: &str| Command::new("demo_state", serde_json::json!({}), l).submenu("Demo Tools");
        vec![c("Explain Line").icon(kernway::chrome::Icon::Agent), c("Copy as Snippet")]
    }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}
