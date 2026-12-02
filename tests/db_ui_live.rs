//! Database export, backup and restore through the real window, on a real
//! PostgreSQL (`KERNWAY_POSTGRES_URL=postgres://user:pw@host:port/db`;
//! skipped when unset). Run with `--test-threads=1`.
//!
//! Only what a user does: the result grid's Export menu, the navigator's
//! right-click Backup… / Restore…, the dialogs' fields and buttons. The test
//! checks the files written and the database itself.

use eframe::egui::{self, Key, Modifiers};
use egui_kittest::Harness;
use egui_kittest::kittest::{By, Queryable};
use kernway::app::App;
use kernway::db::{self, ConnConfig, Driver, Kind};
use std::path::PathBuf;
use std::time::{Duration, Instant};
#[path = "support/db.rs"]
mod db_support;
use db_support::DbTest;

struct Ui {
    h: Harness<'static, App>,
    home: PathBuf,
}

impl Ui {
    fn start(name: &str) -> Self {
        let home = std::env::temp_dir().join(format!("kw-dbui-{}-{name}", std::process::id()));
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
        let h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).with_step_dt(1.0 / 60.0).allow_missing_glyphs().build_eframe(move |cc| App::new(cc, vec![arg.clone()]));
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
        panic!("timed out: {what}; status: {}; tab: {}; pending: {:?}; result: {:?}", self.h.state().status_for_test(), self.h.state().active_title_for_test(), self.h.state_mut().db_pending_for_test(), self.h.state_mut().db_result_for_test());
    }

    /// A real click (pointer down / up).
    fn click_at(&mut self, at: egui::Pos2, button: egui::PointerButton) {
        self.frames(30);
        self.h.event(egui::Event::PointerMoved(at));
        self.h.step();
        self.h.event(egui::Event::PointerButton { pos: at, button, pressed: true, modifiers: Modifiers::NONE });
        self.h.step();
        self.h.event(egui::Event::PointerButton { pos: at, button, pressed: false, modifiers: Modifiers::NONE });
        self.frames(3);
    }

    fn click(&mut self, label: &str) {
        self.frames(30);
        let at = self.h.query_all_by_label(label).next().unwrap_or_else(|| panic!("no {label}")).rect().center();
        self.click_at(at, egui::PointerButton::Primary);
    }

    /// Right-click the left-most widget labelled `label` (the navigator's).
    fn right_click(&mut self, label: &str) {
        self.frames(30);
        let at = self.h.query_all_by_label(label).map(|n| n.rect().center()).min_by(|a, b| a.x.total_cmp(&b.x)).unwrap_or_else(|| panic!("no {label}"));
        self.click_at(at, egui::PointerButton::Secondary);
    }

    /// Click the button labelled `label`. A dialog's button wins over one of
    /// the same name behind it (the dialog's "Export" over the result grid's
    /// Export menu): dialogs are drawn last, and the window behind is covered
    /// by the scrim anyway.
    fn button(&mut self, label: &str) {
        self.frames(30);
        let at = self.h.query_all(By::new().role(egui::accesskit::Role::Button).label(label)).last().unwrap_or_else(|| panic!("no {label} button")).rect().center();
        self.click_at(at, egui::PointerButton::Primary);
    }

    /// Replace the text of the field labelled `label`.
    fn fill(&mut self, label: &str, text: &str) {
        self.frames(30);
        let at = self.h.get(By::new().role(egui::accesskit::Role::TextInput).label(label)).rect().center();
        self.click_at(at, egui::PointerButton::Primary);
        self.h.key_press_modifiers(Modifiers::COMMAND, Key::A);
        self.h.event(egui::Event::Text(text.into()));
        self.frames(3);
    }

    fn done(&mut self, what: &str) {
        self.frames(5);
        self.until(what, 60, |u| !u.h.state_mut().db_transfer_busy_for_test());
    }
}

impl Drop for Ui {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.home);
    }
}

fn pg() -> Option<(String, ConnConfig)> {
    let url = std::env::var("KERNWAY_POSTGRES_URL").ok()?;
    let rest = url.split_once("://")?.1;
    let (creds, host) = rest.rsplit_once('@')?;
    let (user, password) = creds.split_once(':')?;
    let (hostport, database) = host.split_once('/')?;
    let (h, port) = hostport.rsplit_once(':')?;
    let cfg = ConnConfig { name: "shop-pg".into(), kind: Kind::Postgres, host: h.into(), port: port.parse().ok()?, database: database.into(), user: user.into(), password: password.into(), auto_commit: true, ..Default::default() };
    Some((url, cfg))
}

fn rows(d: &mut dyn Driver, sql: &str) -> Vec<Vec<Option<String>>> {
    d.query(sql, 1_000_000).unwrap().rows
}

#[test]
fn query_rows_export_to_xml_with_xsd_and_a_database_is_backed_up_and_restored() {
    let Some((_, cfg)) = pg() else { return eprintln!("KERNWAY_POSTGRES_URL not set — skipping") };
    let mut d = db::open(&cfg).unwrap();
    let _ = d.query("DROP TABLE IF EXISTS kw_ui_order", 1);
    let _ = d.query("DROP TABLE IF EXISTS kw_ui_customer", 1);
    d.query("CREATE TABLE kw_ui_customer (id INT PRIMARY KEY, name VARCHAR(40) NOT NULL)", 1).unwrap();
    d.query("CREATE TABLE kw_ui_order (id INT PRIMARY KEY, customer_id INT REFERENCES kw_ui_customer(id), total NUMERIC(10,2))", 1).unwrap();
    d.query("INSERT INTO kw_ui_customer VALUES (1, 'Nguyễn Ánh'), (2, 'B & <C>')", 1).unwrap();
    // More rows than the console shows (10,000): the export must take them all.
    d.query("INSERT INTO kw_ui_order SELECT g, 1 + g % 2, g * 1.25 FROM generate_series(1, 12000) g", 1).unwrap();

    let mut ui = Ui::start("export");
    // The connection, saved encrypted: kernway asks for a master password first.
    let rx = ui.h.state_mut().mcp_call_for_test("db_connection_set", serde_json::json!({ "name": cfg.name, "type": "postgres", "host": cfg.host, "port": cfg.port, "database": cfg.database, "user": cfg.user, "password": cfg.password, "env": "dev" }));
    ui.until("master password asked", 5, |u| u.has("Set Master Password"));
    let fields = ui.h.get_all_by_role(egui::accesskit::Role::PasswordInput).collect::<Vec<_>>();
    for f in &fields {
        f.focus();
        f.type_text("lantern river coffee bicycle");
    }
    drop(fields);
    ui.frames(3);
    ui.button("Set");
    ui.frames(5);
    let _ = rx.try_recv();
    ui.h.state_mut().db_open_for_test("shop-pg");
    ui.click("Database Navigator — connections by folder, tables, packages…");
    // Open the connection in the navigator: its tables are listed.
    ui.until("listed", 10, |u| u.h.query_all_by_label("shop-pg").next().is_some());
    ui.click("shop-pg");
    ui.until("connected", 30, |u| u.has("Tables ("));

    // The console runs a join; it shows 10,000 of 12,000 rows.
    ui.h.state_mut().db_console_run_for_test("shop-pg", "SELECT o.id, c.name, o.total FROM kw_ui_order o JOIN kw_ui_customer c ON c.id = o.customer_id ORDER BY o.id");
    ui.until("rows shown", 30, |u| u.h.state_mut().db_result_for_test().is_some_and(|r| r == "10000 rows"));
    // Export ▸ All Rows of the Query to a File… ▸ XML, with its XSD.
    ui.click("Export");
    ui.click("All Rows of the Query to a File…");
    assert!(ui.has("Export Query Results — shop-pg"));
    let out = ui.home.join("out");
    ui.fill("Name", "orders_report");
    // Format: the dialog's drop-down ▸ XML.
    ui.frames(30);
    let combos: Vec<egui::Rect> = ui.h.query_all(By::new().role(egui::accesskit::Role::ComboBox)).map(|n| n.rect()).collect();
    let label = ui.h.query_all_by_label("Format").next().expect("Format").rect();
    let combo = combos.iter().min_by(|a, b| (a.center().y - label.center().y).abs().total_cmp(&(b.center().y - label.center().y).abs())).unwrap();
    ui.click_at(combo.center(), egui::PointerButton::Primary);
    ui.click("XML");
    assert!(ui.has("Write an XSD beside each XML file"), "the XSD option for XML");
    ui.fill("Folder", &out.display().to_string());
    ui.button("Export");
    ui.done("export");
    let xml = std::fs::read_to_string(out.join("orders_report.xml")).expect("the XML");
    let xsd = std::fs::read_to_string(out.join("orders_report.xsd")).expect("the XSD");
    assert_eq!(xml.matches("<row>").count(), 12000, "every row, not the 10,000 shown");
    assert!(xml.contains("xsi:noNamespaceSchemaLocation=\"orders_report.xsd\"") && xml.contains("<name>B &amp; &lt;C&gt;</name>"));
    assert!(xsd.contains("<xs:element name=\"id\" type=\"xs:integer\"") && xsd.contains("name=\"total\" type=\"xs:decimal\""), "{xsd}");
    let x = kernway::db::transfer::xml_rows(&xml).unwrap();
    let s = kernway::db::xsd::Schema::parse(&xsd).unwrap();
    assert!(s.check(&x.columns, &x.rows, &x.present, 1).is_empty(), "the XML is valid against its XSD");

    // Right-click the connection ▸ Backup… ▸ Back Up: pg_dump of the whole database.
    let before = (rows(d.as_mut(), "SELECT * FROM kw_ui_customer ORDER BY id"), rows(d.as_mut(), "SELECT * FROM kw_ui_order ORDER BY id"));
    ui.right_click("shop-pg");
    ui.click("Backup…");
    assert!(ui.has("Backup — shop-pg") && ui.has("pg_dump — the whole database"));
    let backups = ui.home.join("backups");
    ui.fill("Folder", &backups.display().to_string());
    ui.fill("Name", "shop");
    ui.button("Back Up");
    ui.done("backup");
    let folder = backups.join("shop.kwbackup");
    assert!(ui.h.state().status_for_test().starts_with("Backed up shop-pg"), "{}", ui.h.state().status_for_test());
    let m = kernway::db::native::read_manifest(&folder).expect("the manifest");
    assert!(m.files.contains(&"database.pgdump".to_string()) && folder.join("database.pgdump").exists());
    assert_eq!(m.inventory.tables.get("public.kw_ui_order").map(|t| t.rows), Some(12000), "the inventory counts every row");

    // Damage the data, then right-click ▸ Restore… with the backup folder.
    d.query("DELETE FROM kw_ui_order WHERE id > 10", 1).unwrap();
    d.query("UPDATE kw_ui_customer SET name = 'changed'", 1).unwrap();
    d.query("DROP TABLE kw_ui_customer CASCADE", 1).unwrap();
    ui.right_click("shop-pg");
    ui.click("Restore…");
    assert!(ui.has("Restore — shop-pg"));
    ui.fill("Backup", &folder.display().to_string());
    // The dialog shows what made the backup (`pg_dump 19`, whatever libpq is installed).
    let made_by = m.engine.split(" (").next().unwrap().to_string();
    ui.until("the backup read", 5, |u| u.has(&made_by));
    assert!(ui.has("Empty the database first"), "the default: exactly as backed up");
    ui.button("Restore");
    ui.done("restore");
    ui.until("the report", 10, |u| u.has("Restored — shop-pg"));
    assert!(ui.has("Identical to the backup"), "status: {}", ui.h.state().status_for_test());
    ui.button("OK");
    let after = (rows(d.as_mut(), "SELECT * FROM kw_ui_customer ORDER BY id"), rows(d.as_mut(), "SELECT * FROM kw_ui_order ORDER BY id"));
    assert_eq!(after.0, before.0, "customers back");
    assert_eq!(after.1.len(), 12000, "every order back");
    assert_eq!(after, before);
    let _ = d.query("DROP TABLE kw_ui_order", 1);
    let _ = d.query("DROP TABLE kw_ui_customer", 1);
}
