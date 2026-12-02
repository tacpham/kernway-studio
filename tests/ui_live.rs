//! Code insight end to end, with the REAL language servers and only what a
//! user does: kernway is started on a project folder (as `kernway <folder>`),
//! the file is opened from the Project tree, the caret moves with the
//! keyboard, text is typed, files are saved with ⌘S / Ctrl+S, and the pointer
//! rests on words. Nothing is injected into the app; the test reads the
//! window (popup and list labels), the editor text, and — to know where to
//! point — where the caret was drawn.
//!
//! Slow (servers import the project): runs with `KERNWAY_LSP_LIVE=1`. The
//! servers must be installed (kernway installs them on first use); a missing
//! one fails the test instead of skipping it, so a green run means each
//! language was really exercised.

use eframe::egui::{self, Key, Modifiers};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use kernway::app::App;
use kernway::lsp::servers::Server;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

static ENV: Mutex<()> = Mutex::new(());

fn live() -> bool {
    std::env::var("KERNWAY_LSP_LIVE").is_ok()
}

struct Ui {
    h: Harness<'static, App>,
    home: PathBuf,
    /// The environment before the test (restored when it ends, also on failure).
    saved: Vec<(&'static str, Option<std::ffi::OsString>)>,
}

const ENV_KEYS: [&str; 6] = ["HOME", "USERPROFILE", "APPDATA", "XDG_CONFIG_HOME", "RUSTUP_HOME", "CARGO_HOME"];

impl Ui {
    /// kernway started on `folder` with an empty home folder whose kernway
    /// tools folder is this computer's (a link): the servers are found and
    /// started exactly as for a user. `servers` must be installed.
    fn start(name: &str, folder: &Path, servers: &[Server]) -> Self {
        for s in servers {
            assert!(s.installed(), "{} is not installed — install it from kernway (Go to Declaration offers it) and run again", s.name());
        }
        let saved: Vec<(&'static str, Option<std::ffi::OsString>)> = ENV_KEYS.iter().map(|k| (*k, std::env::var_os(k))).collect();
        let real_tools = kernway::settings::config_dir().expect("config dir").join("tools");
        let real = std::env::var("HOME").unwrap_or_default();
        let home = std::env::temp_dir().join(format!("kw-live-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        // SAFETY: tests holding ENV are the only ones touching the environment.
        unsafe {
            // Toolchains stay the user's (cargo check needs rustup's).
            for (k, d) in [("RUSTUP_HOME", ".rustup"), ("CARGO_HOME", ".cargo")] {
                if std::env::var_os(k).is_none() {
                    std::env::set_var(k, PathBuf::from(&real).join(d));
                }
            }
            for k in ["HOME", "USERPROFILE", "APPDATA", "XDG_CONFIG_HOME"] {
                std::env::set_var(k, &home);
            }
            // The person's real keychain is never touched: "remembered" keys go here.
            std::env::set_var("KERNWAY_KEYCHAIN", home.join("keychain"));
        }
        let tools = kernway::settings::config_dir().unwrap().join("tools");
        std::fs::create_dir_all(tools.parent().unwrap()).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&real_tools, &tools).unwrap();
        #[cfg(windows)]
        std::os::windows::fs::symlink_dir(&real_tools, &tools).unwrap();
        let arg = folder.display().to_string();
        let h = Harness::builder().with_size(egui::vec2(1280.0, 800.0)).with_step_dt(1.0 / 60.0).allow_missing_glyphs().build_eframe(move |cc| App::new(cc, vec![arg.clone()]));
        let mut ui = Self { h, home, saved };
        ui.frames(6);
        ui
    }

    fn frames(&mut self, n: usize) {
        for _ in 0..n {
            self.h.step();
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// A completion list entry with exactly this label.
    fn has_item(&self, label: &str) -> bool {
        self.h.query_all_by_label(label).next().is_some()
    }

    fn has(&self, part: &str) -> bool {
        self.h.query_all_by_label_contains(part).next().is_some()
    }

    /// Run the app (real time) until `f` holds.
    fn until(&mut self, what: &str, secs: u64, f: impl Fn(&mut Self) -> bool) {
        let t0 = Instant::now();
        while t0.elapsed() < Duration::from_secs(secs) {
            self.frames(1);
            if f(self) {
                return;
            }
            std::thread::sleep(Duration::from_millis(40));
        }
        panic!("timed out after {secs}s: {what}\nstatus: {}\nproblems: {:?}", self.h.state().status_for_test(), self.h.state().problems_for_test());
    }

    /// Open a file the way a user does: Expand All in the Project tree, click its name.
    fn open_from_tree(&mut self, file_name: &str) {
        self.h.get_by_label("Expand All").click();
        // The tree reads the folders as it expands them.
        self.frames(20);
        // Double-click its row, as in IntelliJ.
        let at = self.h.query_all_by_label(file_name).next().unwrap_or_else(|| panic!("{file_name} not in the Project tree")).rect().center();
        self.h.event(egui::Event::PointerMoved(at));
        self.h.step();
        self.h.step();
        for _ in 0..2 {
            self.h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
            self.h.step();
            self.h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
            self.h.step();
        }
        self.frames(4);
        assert!(
            self.h.state().active_file_for_test().is_some_and(|p| p.ends_with(file_name)),
            "{file_name} opened: active {:?}, selected {:?}, project {:?}, row at {at:?}, status {}",
            self.h.state().active_file_for_test(),
            self.h.state().tree_selected_for_test(),
            self.h.state().project_root_for_test(),
            self.h.state().status_for_test()
        );
        // Click into the text to type there.
        let r = self.h.ctx.content_rect();
        let p = egui::pos2(r.center().x + 150.0, r.min.y + 160.0);
        self.h.event(egui::Event::PointerMoved(p));
        self.h.event(egui::Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
        self.frames(1);
        self.h.event(egui::Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
        self.frames(3);
    }

    fn key(&mut self, m: Modifiers, k: Key) {
        self.h.key_press_modifiers(m, k);
        self.frames(1);
    }

    fn type_text(&mut self, s: &str) {
        for ch in s.chars() {
            self.h.event(egui::Event::Text(ch.to_string()));
            self.frames(1);
        }
    }

    /// Caret to the start of 0-based `line`, by keys (⌘↑ then ↓ …).
    fn go_line(&mut self, line: usize) {
        self.key(Modifiers::COMMAND, Key::ArrowUp);
        for _ in 0..line {
            self.key(Modifiers::NONE, Key::ArrowDown);
        }
        self.key(Modifiers::NONE, Key::Home);
        self.key(Modifiers::NONE, Key::Home); // column 0, not the indentation
    }

    /// Caret onto `word` on 0-based `line` (by keys).
    fn go_word(&mut self, line: usize, word: &str) {
        self.go_line(line);
        let text = self.line(line);
        let col = text[..text.find(word).unwrap_or_else(|| panic!("{word} not on line {line}: {text}"))].chars().count();
        for _ in 0..col {
            self.key(Modifiers::NONE, Key::ArrowRight);
        }
    }

    fn line(&self, i: usize) -> String {
        self.h.state().active_text_for_test().lines().nth(i).unwrap_or("").to_string()
    }

    /// Rest the real pointer on the text at the caret until the popup has `want`.
    fn hover_caret_until(&mut self, want: &str, secs: u64) {
        let r = self.h.state().caret_rect_for_test().expect("caret drawn");
        // The caret is drawn at the left edge of its character: point a little right of it.
        let p = r.center() + egui::vec2(4.0, 0.0);
        // Away first, so the rest starts now.
        self.h.event(egui::Event::PointerMoved(p + egui::vec2(0.0, 300.0)));
        self.frames(2);
        let t0 = Instant::now();
        let mut rest = Instant::now();
        while t0.elapsed() < Duration::from_secs(secs) {
            // A server still loading answers nothing: move away and back, as a user would.
            if rest.elapsed() > Duration::from_secs(3) {
                self.h.event(egui::Event::PointerMoved(p + egui::vec2(0.0, 300.0)));
                self.frames(2);
                rest = Instant::now();
            }
            self.h.event(egui::Event::PointerMoved(p));
            self.frames(1);
            if self.has(want) {
                return;
            }
            std::thread::sleep(Duration::from_millis(30));
        }
        let labels: Vec<String> = self.h.query_all_by_label_contains("").map(|n| format!("{n:?}").chars().take(160).collect::<String>()).filter(|l| l.contains("label")).take(40).collect();
        panic!(
            "hover never showed {want:?}; caret {:?} at {p:?}; line {:?}; labels: {labels:?}",
            self.h.state().cursor_for_test(),
            self.h.state().cursor_for_test().map(|c| self.line(c.0))
        );
    }
}

impl Drop for Ui {
    fn drop(&mut self) {
        // The link only, never the tools it points to.
        let tools = self.home.join("Library/Application Support/kernway/tools");
        let _ = std::fs::remove_file(&tools);
        let _ = std::fs::remove_file(self.home.join(".config/kernway/tools"));
        let _ = std::fs::remove_dir_all(&self.home);
        // SAFETY: tests holding ENV are the only ones touching the environment.
        unsafe {
            for (k, v) in &self.saved {
                match v {
                    Some(v) => std::env::set_var(k, v),
                    None => std::env::remove_var(k),
                }
            }
        }
    }
}

/// A copy of a sample project (the test edits it).
fn copy_sample(name: &str, files: &[&str]) -> PathBuf {
    let src = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("samples/code-nav").join(name);
    let dst = std::env::temp_dir().join(format!("kw-live-proj-{}-{name}", std::process::id())).join(name);
    let _ = std::fs::remove_dir_all(&dst);
    for f in files {
        std::fs::create_dir_all(dst.join(f).parent().unwrap()).unwrap();
        std::fs::copy(src.join(f), dst.join(f)).unwrap();
    }
    dst.canonicalize().unwrap()
}

fn line_of(text: &str, marker: &str) -> usize {
    text.lines().position(|l| l.contains(marker)).unwrap_or_else(|| panic!("{marker} not found"))
}

#[test]
fn kotlin_problems_hover_and_completion_in_the_editor() {
    if !live() {
        return;
    }
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let proj = copy_sample("kotlin", &["pom.xml", "src/main/kotlin/shop/Pricing.kt", "src/main/kotlin/shop/Orders.kt"]);
    let mut ui = Ui::start("kotlin", &proj, &[Server::KotlinLsp]);
    ui.open_from_tree("Orders.kt");
    let text = ui.h.state().active_text_for_test();

    // 1. A type error typed into main(): kotlin-lsp reports it (asked for, after it imported the Maven project).
    let l = line_of(&text, "val lines = listOf");
    ui.go_line(l);
    ui.key(Modifiers::NONE, Key::End);
    ui.key(Modifiers::NONE, Key::Enter);
    ui.type_text("val count: Int = \"two\"");
    ui.until("kotlin-lsp reports the type mismatch", 240, |u| u.h.state().problems_for_test().iter().any(|p| p.1 == "error" && p.2.contains("mismatch")));
    let p = ui.h.state().problems_for_test().into_iter().find(|p| p.2.contains("mismatch")).unwrap();
    assert_eq!(p.0, l + 1, "on the typed line: {p:?}");
    // The pointer on it: the message in the popup.
    ui.go_word(l + 1, "=");
    ui.hover_caret_until("mismatch", 20);
    // Undo the typing: the error goes.
    for _ in 0..30 {
        if !ui.line(l + 1).contains("count") {
            break;
        }
        ui.key(Modifiers::COMMAND, Key::Z);
    }
    ui.until("the error goes after undo", 120, |u| u.h.state().problems_for_test().iter().all(|p| p.1 != "error"));

    // 2. Hover on a call: its signature and doc comment.
    let text = ui.h.state().active_text_for_test();
    let l = line_of(&text, "println(");
    ui.go_word(l, "orderTotal");
    ui.hover_caret_until("fun orderTotal", 60);
    assert!(ui.has("The total of an order"), "doc comment in the popup");

    // 3. Completion: `lines.` then `si` → size, Enter inserts it.
    let l = line_of(&text, "val lines = listOf");
    ui.go_line(l);
    ui.key(Modifiers::NONE, Key::End);
    ui.key(Modifiers::NONE, Key::Enter);
    ui.type_text("lines.si");
    ui.until("completion offers size", 60, |u| u.has_item("size"));
    ui.key(Modifiers::NONE, Key::Enter);
    // kotlin-lsp inserts through a command: the edit comes back from the server.
    ui.until("size inserted", 30, |u| u.line(l + 1).trim() == "lines.size");
    assert_eq!(ui.h.state().cursor_for_test(), Some((l + 1, ui.line(l + 1).chars().count())), "the caret after it");
}

#[test]
fn rust_problems_on_save_hover_and_completion_in_the_editor() {
    if !live() {
        return;
    }
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let proj = copy_sample("rust", &["Cargo.toml", "src/lib.rs", "src/pricing.rs"]);
    let mut ui = Ui::start("rust", &proj, &[Server::RustAnalyzer]);
    ui.open_from_tree("lib.rs");
    let text = ui.h.state().active_text_for_test();

    // 1. A type error only `cargo check` finds: shown after ⌘S.
    let l = line_of(&text, "lines.iter().map(line_total).sum()");
    ui.go_line(l);
    ui.key(Modifiers::NONE, Key::Enter);
    ui.key(Modifiers::NONE, Key::ArrowUp);
    ui.type_text("    let n: u32 = \"two\";");
    ui.key(Modifiers::COMMAND, Key::S);
    ui.until("cargo check reports mismatched types", 240, |u| u.h.state().problems_for_test().iter().any(|p| p.1 == "error" && p.2.contains("mismatched types")));
    ui.go_word(l, "\"two\"");
    ui.hover_caret_until("mismatched types", 20);
    // Remove the line again and save: clean.
    for _ in 0..40 {
        if !ui.line(l).contains("two") {
            break;
        }
        ui.key(Modifiers::COMMAND, Key::Z);
    }
    ui.key(Modifiers::COMMAND, Key::S);
    ui.until("clean after the fix and a save", 240, |u| u.h.state().problems_for_test().iter().all(|p| p.1 != "error"));

    // 2. Hover on line_total: its signature and doc comment.
    let text = ui.h.state().active_text_for_test();
    let l = line_of(&text, "lines.iter().map(line_total)");
    ui.go_word(l, "line_total");
    ui.hover_caret_until("pub fn line_total", 120);
    assert!(ui.has("Unit price"), "doc comment in the popup");

    // 3. Completion: `order_t` → order_total.
    ui.go_line(l);
    ui.key(Modifiers::NONE, Key::Enter);
    ui.key(Modifiers::NONE, Key::ArrowUp);
    ui.type_text("    order_t");
    ui.until("completion offers order_total", 60, |u| u.has_item("order_total(…)"));
    ui.key(Modifiers::NONE, Key::Enter);
    ui.until("order_total inserted", 30, |u| u.line(l).trim().starts_with("order_total"));
}

/// One language: what the user types and what must show up.
struct Case {
    server: Server,
    sample: &'static str,
    files: &'static [&'static str],
    open: &'static str,
    /// The new lines go above the first line containing this.
    at: &'static str,
    /// A line with an error, and a part of the message (empty: any), at this
    /// severity as the server reports it.
    bad: &'static str,
    err: &'static str,
    severity: &'static str,
    /// Hover: on `hover_word` of the first line with `hover_line`: the popup shows `sig` and `doc`.
    hover_line: &'static str,
    hover_word: &'static str,
    sig: &'static str,
    doc: &'static str,
    /// Completion: typed on a new line; a list entry containing `item`; Enter; the line then contains `result`.
    typed: &'static str,
    item: &'static str,
    result: &'static str,
    /// The import the server adds with it: the file's first line then contains this.
    import: Option<&'static str>,
}

fn run(c: &Case) {
    if !live() {
        return;
    }
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let proj = copy_sample(c.sample, c.files);
    let mut ui = Ui::start(c.sample, &proj, &[c.server]);
    ui.open_from_tree(c.open);
    let text = ui.h.state().active_text_for_test();
    let indent: String = text.lines().nth(line_of(&text, c.at)).unwrap().chars().take_while(|c| c.is_whitespace()).collect();

    // 1. An error typed above `at` (Enter there, ↑, type).
    let l = line_of(&text, c.at);
    let original = text.clone();
    ui.go_line(l);
    ui.key(Modifiers::NONE, Key::Enter);
    assert_eq!(ui.line(l + 1), text.lines().nth(l).unwrap(), "Enter at the start of a line moves it down unchanged");
    ui.key(Modifiers::NONE, Key::ArrowUp);
    ui.type_text(&format!("{indent}{}", c.bad));
    ui.until(&format!("{} reports the error", c.server.name()), 240, |u| u.h.state().problems_for_test().iter().any(|p| p.1 == c.severity && p.2.to_lowercase().contains(&c.err.to_lowercase()) && (p.0 == l || p.0 == l + 1)));
    // The pointer on it: the message in the popup.
    let p = ui.h.state().problems_for_test().into_iter().find(|p| p.1 == c.severity && p.2.to_lowercase().contains(&c.err.to_lowercase())).unwrap();
    ui.go_line(p.0);
    let msg: String = p.2.chars().take(20).collect();
    // Its column (from the problems the editor shows): the caret there with →.
    let pcol = ui.h.state().problem_columns_for_test().into_iter().find(|q| q.2 == p.2).map(|q| q.1).unwrap();
    for _ in 0..pcol {
        ui.key(Modifiers::NONE, Key::ArrowRight);
    }
    ui.hover_caret_until(&msg, 30);
    // Undo the typing: the error goes.
    for _ in 0..80 {
        if ui.h.state().active_text_for_test() == original {
            break;
        }
        ui.key(Modifiers::COMMAND, Key::Z);
    }
    assert_eq!(ui.h.state().active_text_for_test(), original, "undo restores the file");
    ui.until("the problem goes after undo", 240, |u| u.h.state().problems_for_test().iter().all(|p| p.1 != c.severity));

    // 2. Hover: signature and doc comment.
    let text = ui.h.state().active_text_for_test();
    ui.go_word(line_of(&text, c.hover_line), c.hover_word);
    ui.hover_caret_until(c.sig, 120);
    assert!(ui.has(c.doc), "{}: doc comment {:?} in the popup", c.server.name(), c.doc);

    // 3. Completion.
    let l = line_of(&text, c.at);
    ui.go_line(l);
    ui.key(Modifiers::NONE, Key::Enter);
    ui.key(Modifiers::NONE, Key::ArrowUp);
    ui.type_text(&format!("{indent}{}", c.typed));
    ui.until(&format!("completion offers {}", c.item), 90, |u| u.has(c.item));
    ui.key(Modifiers::NONE, Key::Enter);
    let shift = usize::from(c.import.is_some());
    ui.until(&format!("{} inserted", c.result), 30, |u| (l..=l + shift).any(|i| u.line(i).contains(c.result)));
    if let Some(imp) = c.import {
        ui.until("the import added", 30, |u| u.h.state().active_text_for_test().lines().take(5).any(|x| x.contains(imp)));
    }
}

#[test]
fn java() {
    run(&Case {
        server: Server::Jdtls,
        sample: "java",
        files: &["pom.xml", "src/main/java/shop/Orders.java", "src/main/java/shop/Pricing.java", "src/main/java/shop/Line.java"],
        open: "Orders.java",
        at: "return lines.stream()",
        bad: "int n = \"two\";",
        err: "Type mismatch",
        severity: "error",
        // jdtls describes a method reference (`Pricing::lineTotal`) as the functional interface's method: the class instead.
        hover_line: "return lines.stream()",
        hover_word: "Pricing",
        sig: "shop.Pricing",
        doc: "Prices of products",
        typed: "Pricing.priceO",
        item: "priceOf",
        result: "Pricing.priceOf",
        import: None,
    });
}

#[test]
fn python() {
    run(&Case {
        server: Server::Pyright,
        sample: "python",
        files: &["pyproject.toml", "shop/__init__.py", "shop/orders.py", "shop/pricing.py"],
        open: "orders.py",
        at: "return sum(",
        bad: "n: int = \"two\"",
        err: "not assignable",
        severity: "error",
        hover_line: "return sum(",
        hover_word: "line_total",
        sig: "def line_total",
        doc: "Unit price",
        typed: "price_o",
        item: "price_of",
        result: "price_of",
        import: Some("price_of"),
    });
}

#[test]
fn typescript() {
    run(&Case {
        server: Server::TypeScript,
        sample: "typescript",
        files: &["package.json", "tsconfig.json", "src/orders.ts", "src/pricing.ts"],
        open: "orders.ts",
        at: "return lines.reduce",
        bad: "const n: number = \"two\";",
        err: "not assignable",
        severity: "error",
        hover_line: "return lines.reduce",
        hover_word: "lineTotal",
        sig: "lineTotal(line: Line): number",
        doc: "Unit price",
        typed: "priceO",
        item: "priceOf",
        result: "priceOf",
        import: Some("priceOf"),
    });
}

#[test]
fn csharp() {
    run(&Case {
        server: Server::CSharpLs,
        sample: "csharp",
        files: &["Shop.csproj", "Orders.cs", "Pricing.cs"],
        open: "Orders.cs",
        at: "/// <summary>The total",
        bad: "static int N = \"two\";",
        err: "convert",
        severity: "error",
        hover_line: "=> lines.Sum(",
        hover_word: "LineTotal",
        sig: "LineTotal(Line line)",
        doc: "Unit price",
        typed: "static double X => Pricing.PriceO",
        item: "PriceOf",
        result: "Pricing.PriceOf",
        import: None,
    });
}

#[test]
fn swift() {
    run(&Case {
        server: Server::SourceKit,
        sample: "swift",
        files: &["Package.swift", "Sources/Shop/Orders.swift", "Sources/Shop/Pricing.swift"],
        open: "Orders.swift",
        at: "return total",
        bad: "let n: Int = \"two\"",
        err: "cannot convert",
        severity: "error",
        hover_line: "total += lineTotal(l)",
        hover_word: "lineTotal",
        sig: "func lineTotal",
        doc: "Unit price",
        typed: "priceO",
        item: "priceOf",
        result: "priceOf",
        import: None,
    });
}

#[test]
fn groovy() {
    run(&Case {
        server: Server::GroovyLs,
        sample: "groovy",
        files: &["settings.gradle", "build.gradle", "src/main/groovy/shop/Orders.groovy", "src/main/groovy/shop/Pricing.groovy"],
        open: "Orders.groovy",
        at: "return total",
        bad: "def x = )",
        err: "Unexpected input",
        // groovy-language-server reports syntax errors with severity 2 (warning).
        severity: "warning",
        hover_line: "Pricing.lineTotal(l)",
        hover_word: "lineTotal",
        sig: "lineTotal(Line line)",
        doc: "Unit price",
        typed: "Pricing.priceO",
        item: "priceOf",
        result: "Pricing.priceOf",
        import: None,
    });
}

impl Ui {
    /// A real click (pointer down / up) on the first widget whose label contains `part`.
    fn click_on(&mut self, part: &str) {
        let at = self.h.query_all_by_label_contains(part).next().unwrap_or_else(|| panic!("nothing labelled …{part}…")).rect().center();
        self.h.event(egui::Event::PointerMoved(at));
        self.h.step();
        self.h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
        self.h.step();
        self.h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
        self.frames(3);
    }

    /// The counter at the top right of the editor shows this (its label).
    fn counter(&self) -> Option<String> {
        let p = self.h.state().problems_for_test();
        let (e, w) = (p.iter().filter(|x| x.1 == "error").count(), p.iter().filter(|x| x.1 == "warning").count());
        let label = if e + w == 0 { "No problems found".to_string() } else { format!("{e} error{}, {w} warning{}", if e == 1 { "" } else { "s" }, if w == 1 { "" } else { "s" }) };
        let shown = self.h.query_all_by_label(&label).next().is_some();
        shown.then_some(label)
    }
}

/// A quick fix, as a user does it: type a line that needs an import, see the
/// counter, F2 to the error, ⌥⏎ / Alt+Enter, click the fix, the import is there.
struct FixCase {
    server: Server,
    sample: &'static str,
    files: &'static [&'static str],
    open: &'static str,
    at: &'static str,
    bad: &'static str,
    err: &'static str,
    /// Errors only `cargo check` finds: save first.
    save: bool,
    fix: &'static str,
    result: &'static str,
}

fn run_fix(c: &FixCase) {
    if !live() {
        return;
    }
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let proj = copy_sample(c.sample, c.files);
    let mut ui = Ui::start(&format!("fix-{}", c.sample), &proj, &[c.server]);
    ui.open_from_tree(c.open);
    let text = ui.h.state().active_text_for_test();
    let l = line_of(&text, c.at);
    let indent: String = text.lines().nth(l).unwrap().chars().take_while(|c| c.is_whitespace()).collect();
    ui.go_line(l);
    ui.key(Modifiers::NONE, Key::Enter);
    ui.key(Modifiers::NONE, Key::ArrowUp);
    ui.type_text(&format!("{indent}{}", c.bad));
    if c.save {
        ui.key(Modifiers::COMMAND, Key::S);
    }
    let err = c.err.to_lowercase();
    ui.until(&format!("{} reports {:?}", c.server.name(), c.err), 240, |u| u.h.state().problems_for_test().iter().any(|p| p.1 == "error" && p.2.to_lowercase().contains(&err)));
    let bad_line = ui.h.state().problems_for_test().into_iter().find(|p| p.1 == "error" && p.2.to_lowercase().contains(&err)).unwrap().0;
    // The counter shows the errors.
    ui.until("the counter shows the errors", 10, |u| u.counter().is_some_and(|l| l.contains("error") && !l.starts_with("0 ")));
    // F2 from the top: the caret on the first error.
    ui.key(Modifiers::COMMAND, Key::ArrowUp);
    ui.key(Modifiers::NONE, Key::F2);
    let first_error = ui.h.state().problem_columns_for_test().into_iter().filter(|p| ui.h.state().problems_for_test().iter().any(|q| q.0 == p.0 && q.2 == p.2 && q.1 == "error")).map(|p| (p.0, p.1)).min().unwrap();
    assert_eq!(ui.h.state().cursor_for_test(), Some(first_error), "F2 goes to the first error");
    // On our error (F2 again until there), then ⌥⏎ / Alt+Enter.
    for _ in 0..10 {
        if ui.h.state().cursor_for_test().is_some_and(|c| c.0 == bad_line) {
            break;
        }
        ui.key(Modifiers::NONE, Key::F2);
    }
    assert_eq!(ui.h.state().cursor_for_test().map(|c| c.0), Some(bad_line), "F2 reaches the typed error");
    ui.key(Modifiers::ALT, Key::Enter);
    ui.until(&format!("the quick fixes offer {:?}", c.fix), 120, |u| u.has(c.fix));
    ui.click_on(c.fix);
    ui.until(&format!("{:?} in the file", c.result), 60, |u| u.h.state().active_text_for_test().contains(c.result));
    if c.save {
        ui.key(Modifiers::COMMAND, Key::S);
    }
    ui.until("the error is gone", 240, |u| !u.h.state().problems_for_test().iter().any(|p| p.1 == "error" && p.2.to_lowercase().contains(&err)));
}

#[test]
fn quick_fix_java() {
    run_fix(&FixCase {
        server: Server::Jdtls,
        sample: "java",
        files: &["pom.xml", "src/main/java/shop/Orders.java", "src/main/java/shop/Pricing.java", "src/main/java/shop/Line.java"],
        open: "Orders.java",
        at: "return lines.stream()",
        bad: "ArrayList<String> xs = new ArrayList<>();",
        err: "ArrayList cannot be resolved",
        save: false,
        fix: "Import 'ArrayList' (java.util)",
        result: "import java.util.ArrayList;",
    });
}

#[test]
fn quick_fix_typescript() {
    run_fix(&FixCase {
        server: Server::TypeScript,
        sample: "typescript",
        files: &["package.json", "tsconfig.json", "src/orders.ts", "src/pricing.ts"],
        open: "orders.ts",
        at: "return lines.reduce",
        bad: "const p = priceOf(\"A\");",
        err: "Cannot find name 'priceOf'",
        save: false,
        fix: "Update import from \"./pricing\"",
        result: "import { Line, lineTotal, priceOf } from \"./pricing\";",
    });
}

#[test]
fn quick_fix_rust() {
    run_fix(&FixCase {
        server: Server::RustAnalyzer,
        sample: "rust",
        files: &["Cargo.toml", "src/lib.rs", "src/pricing.rs"],
        open: "lib.rs",
        at: "lines.iter().map(line_total).sum()",
        bad: "let _m: HashMap<u8, u8> = HashMap::new();",
        err: "HashMap",
        save: true,
        fix: "Import `std::collections::HashMap`",
        result: "use std::collections::HashMap;",
    });
}

#[test]
fn quick_fix_kotlin() {
    run_fix(&FixCase {
        server: Server::KotlinLsp,
        sample: "kotlin",
        files: &["pom.xml", "src/main/kotlin/shop/Pricing.kt", "src/main/kotlin/shop/Orders.kt"],
        open: "Orders.kt",
        at: "val lines = listOf",
        bad: "val f = File(\"orders.txt\")",
        err: "Unresolved reference",
        save: false,
        fix: "java.io.File",
        result: "import java.io.File",
    });
}

#[test]
fn quick_fix_csharp() {
    run_fix(&FixCase {
        server: Server::CSharpLs,
        sample: "csharp",
        files: &["Shop.csproj", "Orders.cs", "Pricing.cs"],
        open: "Orders.cs",
        at: "/// <summary>The total",
        bad: "static StringBuilder Sb = new();",
        err: "StringBuilder",
        save: false,
        fix: "using System.Text;",
        result: "using System.Text;",
    });
}
