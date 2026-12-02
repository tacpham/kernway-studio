//! Database Navigator (left tool window), like DBeaver / DataGrip:
//!
//! ```text
//! ▾ 📁 ABC                       ← folders group connections (a customer…)
//!    ▾ ● ABC-dev  Oracle · dev   ← environment colour, connected dot, uncommitted count
//!       ▾ Tables (12)            ← categories depend on the database type
//!          ▸ ORDERS              ← columns on demand
//!       ▾ Packages (2)
//!          ORDER_PKG             ← Open Spec / Open Body / Compile / Simulate…
//!    ▸ ● ABC-prod  Oracle · prod
//! ▸ 📁 DEF
//! ```
//!
//! Names come from one query per connection (`objects`), cached on disk, so
//! the tree (and completion) is there at once and refreshed in the
//! background; columns load when a table is opened. Right-click anything for
//! its actions.

use super::Cx;
use super::panel::{ConnState, TxPrompt, TxThen};
use crate::db::{self, ConnConfig, Kind, ObjectInfo, Req, RoutineInfo, TableInfo};
use crate::chrome;
use crate::icons::{self, Glyph};
use crate::theme::palette;
use crate::module::nav_tree::{self as nav, Pic, Row};
use eframe::egui::{self, Color32, RichText};

const FOLDER_PROMPT: &str = "Folder name (a customer, a project, an environment…):";

/// Category order and titles per database type.
fn categories(kind: Kind) -> &'static [(&'static str, &'static str)] {
    match kind {
        Kind::Oracle => &[
            ("table", "Tables"),
            ("view", "Views"),
            ("materialized view", "Materialized Views"),
            ("package", "Packages"),
            ("procedure", "Procedures"),
            ("function", "Functions"),
            ("trigger", "Triggers"),
            ("type", "Types"),
            ("sequence", "Sequences"),
            ("synonym", "Synonyms"),
        ],
        Kind::MySql => &[("table", "Tables"), ("view", "Views"), ("procedure", "Procedures"), ("function", "Functions"), ("trigger", "Triggers")],
        Kind::Sqlite => &[("table", "Tables"), ("view", "Views")],
        Kind::MongoDb => &[("collection", "Collections"), ("view", "Views")],
        Kind::Redis => &[("string", "Strings"), ("hash", "Hashes"), ("list", "Lists"), ("set", "Sets"), ("zset", "Sorted Sets"), ("stream", "Streams"), ("ReJSON-RL", "JSON")],
        _ => &[("table", "Tables"), ("view", "Views"), ("procedure", "Procedures"), ("function", "Functions")],
    }
}

/// An action chosen in the tree, applied after drawing.
enum Act {
    Toggle(String),
    Select(String),
    Connect(String),
    Disconnect(String),
    Refresh(String),
    NewConn(String),
    Edit(String),
    Duplicate(String),
    Delete(String),
    NewScript(String),
    Tx(String, bool),
    QueryTable(String, String),
    Open(String, RoutineInfo),
    Compile(String, String, String),
    Simulate(String, String),
    Copy(String),
    Details(String, String),
    Diagram(String, String),
    SchemaDiagram(String),
    Usages(String, String),
    Hierarchy(String, String),
    /// Show a table in the tree (expand it with its relations).
    Reveal(String, String),
    /// Export Data… (no tables = the whole schema).
    Export(String, Vec<String>),
    Import(String, String),
    /// Generate Entity Code… (no tables = every table).
    Codegen(String, Vec<String>),
    Console(String),
    Backup(String),
    Restore(String),
    /// A connection into a folder ("" = none).
    Move(String, String),
    RenameFolder(String),
    NewFolderFor(String),
}

/// A menu item with the debug icon (the same one Java / C# debugging uses).
fn debug_item(ui: &mut egui::Ui, text: &str) -> egui::Response {
    let resp = ui.add(egui::Button::new(format!("     {text}")).frame(false));
    let r = egui::Rect::from_min_size(resp.rect.min + egui::vec2(2.0, (resp.rect.height() - 14.0) / 2.0), egui::vec2(14.0, 14.0));
    chrome::paint(ui.painter(), r, chrome::Icon::Debug, Color32::from_rgb(0x59, 0xA8, 0x69));
    resp
}

/// A tree row: indent, chevron (when it opens), an icon, a label. The label is
/// a selectable label (its text is the accessible name).
enum RowIcon {
    Glyph(Glyph, Color32),
    None,
}

fn row(ui: &mut egui::Ui, depth: usize, open: Option<bool>, icon: RowIcon, text: RichText, selected: bool) -> egui::Response {
    let mut r = Row::new(depth, text).selected(selected).pic(match icon {
        RowIcon::Glyph(g, c) => Pic::Glyph(g, c),
        RowIcon::None => Pic::None,
    });
    if let Some(o) = open {
        r = r.open(o);
    }
    r.show(ui).resp
}

/// A connection dragged onto a folder.
#[derive(Clone)]
struct ConnDrag(String);

/// The folder question: rename this folder, or put this connection in a new one.
pub(super) enum FolderFor {
    Rename(String),
    Conn(String),
}

impl Cx<'_> {
    pub(super) fn db_nav_window(&mut self, ui: &mut egui::Ui) {
        self.db_reload(false);
        let pal = palette();
        let mut acts: Vec<Act> = vec![];
        nav::header(ui, Pic::Glyph(Glyph::Database, pal.accent), "Database", |ui| {
            {
                if chrome::icon_button(ui, chrome::Icon::Plus, "New connection", self.host.project_root().is_some()).clicked() {
                    acts.push(Act::NewConn(String::new()));
                }
                if ui.add_enabled(self.host.project_root().is_some() && self.vault_blocked().is_none(), egui::Button::new(RichText::new("{ }").monospace()).frame(false))
                    .on_hover_text("Edit the connections as JSON (decrypted here; saved encrypted in .kernway/secrets.json)")
                    .clicked()
                {
                    self.db_edit_json();
                }
            }
        });
        if self.host.project_root().is_none() {
            ui.weak("Open a project folder (or click the Database icon for a quick session) to add connections.");
            return;
        }
        if let Some(why) = self.vault_blocked() {
            chrome::icon_label(ui, chrome::Icon::Lock, pal.muted, RichText::new(why).color(pal.muted));
            if ui.button("Unlock…").clicked() {
                let _ = crate::module::services::vault::ask_unlock(self.host);
            }
            return;
        }
        ui.add(egui::TextEdit::singleline(&mut self.db.filter).hint_text("Filter objects…").desired_width(f32::INFINITY));
        ui.add_space(4.0);
        if self.db.conns.is_empty() {
            ui.weak("No connections yet — + creates one (put it in a folder per customer).");
        }
        let needle = self.db.filter.trim().to_ascii_lowercase();
        // Folders (sorted), then connections without a folder.
        let mut folders: Vec<String> = self.db.conns.iter().map(|c| c.folder.clone()).filter(|f| !f.is_empty()).collect();
        folders.sort_by_key(|f| f.to_ascii_lowercase());
        folders.dedup();
        // Dropped on empty space (not on a folder, they take it first): out of its folder.
        let zone = ui.interact(ui.available_rect_before_wrap(), ui.scope_id().with("db-nav-drop"), egui::Sense::hover());
        egui::ScrollArea::vertical().id_salt("db-nav").auto_shrink([false, false]).show(ui, |ui| {
            for f in &folders {
                let open = !self.db.expanded.contains(&format!("fc:{f}"));
                let count = self.db.conns.iter().filter(|c| &c.folder == f).count();
                let line = Row::folder(0, f, count, open).show(ui);
                if line.resp.clicked() {
                    acts.push(Act::Toggle(format!("fc:{f}")));
                }
                if let Some(d) = nav::drop_target::<ConnDrag>(ui, &line, f) {
                    acts.push(Act::Move(d.0.clone(), f.clone()));
                }
                line.resp.context_menu(|ui| {
                    if nav::plain(ui, "Rename Folder…") {
                        acts.push(Act::RenameFolder(f.clone()));
                    }
                    if nav::plain(ui, "Ungroup (connections to the top level)") {
                        for c in self.db.conns.iter().filter(|c| &c.folder == f) {
                            acts.push(Act::Move(c.name.clone(), String::new()));
                        }
                    }
                    ui.separator();
                    if icons::menu_item(ui, Glyph::Plus, "New Connection in This Folder…", true).clicked() {
                        acts.push(Act::NewConn(f.clone()));
                        ui.close();
                    }
                    if icons::menu_item(ui, Glyph::Connection, "Connect All", true).clicked() {
                        for c in self.db.conns.iter().filter(|c| &c.folder == f) {
                            acts.push(Act::Connect(c.name.clone()));
                        }
                        ui.close();
                    }
                });
                if open {
                    let conns: Vec<ConnConfig> = self.db.conns.iter().filter(|c| &c.folder == f).cloned().collect();
                    for c in conns {
                        self.nav_conn(ui, &c, 1, &needle, &mut acts);
                    }
                }
            }
            let loose: Vec<ConnConfig> = self.db.conns.iter().filter(|c| c.folder.is_empty()).cloned().collect();
            for c in loose {
                self.nav_conn(ui, &c, 0, &needle, &mut acts);
            }
        });
        if let Some(d) = zone.dnd_release_payload::<ConnDrag>() {
            acts.push(Act::Move(d.0.clone(), String::new()));
        }
        for a in acts {
            self.nav_apply(ui.ctx(), a);
        }
    }

    fn nav_conn(&mut self, ui: &mut egui::Ui, c: &ConnConfig, depth: usize, needle: &str, acts: &mut Vec<Act>) {
        let pal = palette();
        let folders = nav::folders(self.db.conns.iter().map(|c| c.folder.as_str()));
        let key = format!("c:{}", c.name);
        let open = self.db.expanded.contains(&key);
        let state = self.db.state_of(&c.name);
        let selected = self.db.active() == Some(c.name.as_str());
        let uncommitted = self.db.rt.get(&c.name).map(|r| r.uncommitted).unwrap_or(0);
        let [r, g, b] = db::env_rgb(&c.env);
        let env_col = Color32::from_rgb(r, g, b);
        let (dot, dot_tip) = match &state {
            ConnState::Connected { .. } => (pal.ok, "Connected"),
            ConnState::Connecting => (pal.attention, "Connecting"),
            ConnState::Failed(_) => (pal.danger, "Connection failed"),
            ConnState::Disconnected => (pal.muted.gamma_multiply(0.5), "Disconnected"),
        };
        let mut sub = c.kind.label().to_string();
        if !c.env.is_empty() {
            sub = format!("{sub} · {}", c.env);
        }
        // The database glyph in the product's colour (logos are wordmarks, unreadable at 14 px).
        let mut row = Row::new(depth, RichText::new(&c.name).strong())
            .open(open)
            .pic(Pic::Glyph(Glyph::Database, icons::db_color(c.kind)))
            .selected(selected)
            .draggable();
        // Marks are drawn dots, not "●" from a font.
        if uncommitted > 0 {
            row = row.tag_icon(chrome::Icon::Dot, pal.attention, "Uncommitted changes").tag(RichText::new(uncommitted.to_string()).color(pal.attention));
        }
        let line = row
            .tag_icon(chrome::Icon::Dot, dot, dot_tip)
            .tag(RichText::new(sub).color(if c.env.is_empty() { pal.muted } else { env_col }))
            .show(ui);
        nav::drag_source(&line, || ConnDrag(c.name.clone()));
        let connected = matches!(state, ConnState::Connected { .. } | ConnState::Connecting);
        let fg = ui.visuals().text_color();
        let plug = if connected { (Pic::Glyph(Glyph::Disconnected, fg), "Disconnect") } else { (Pic::Glyph(Glyph::Connection, fg), "Connect") };
        match nav::actions(ui, &line, selected, &[(Pic::Glyph(Glyph::Code, fg), "Open Console"), plug]) {
            Some(0) => acts.push(Act::Console(c.name.clone())),
            Some(_) if connected => acts.push(Act::Disconnect(c.name.clone())),
            Some(_) => acts.push(Act::Connect(c.name.clone())),
            None => {}
        }
        let state_tip = match &state {
            ConnState::Connected { .. } => "connected".to_string(),
            ConnState::Connecting => "connecting…".to_string(),
            ConnState::Failed(e) => e.clone(),
            ConnState::Disconnected => "not connected".to_string(),
        };
        let resp = line.resp.on_hover_text(format!(
            "{state_tip}\n{}@{}:{}/{}\n{}{}",
            c.user,
            c.host,
            c.port,
            c.database,
            if c.auto_commit { "auto-commit" } else { "manual commit" },
            if c.read_only { " · read-only" } else { "" }
        ));
        if resp.clicked() {
            acts.push(Act::Select(c.name.clone()));
            acts.push(Act::Toggle(key.clone()));
        }
        resp.context_menu(|ui| {
            let connected = matches!(state, ConnState::Connected { .. } | ConnState::Connecting);
            if !connected && icons::menu_item(ui, Glyph::Connection, "Connect", true).clicked() {
                acts.push(Act::Connect(c.name.clone()));
                ui.close();
            }
            if connected && icons::menu_item(ui, Glyph::Disconnected, "Disconnect", true).clicked() {
                acts.push(Act::Disconnect(c.name.clone()));
                ui.close();
            }
            if icons::menu_item(ui, Glyph::Code, "Open Console", true).on_hover_text("This connection's query console, in the editor (results under it)").clicked() {
                acts.push(Act::Console(c.name.clone()));
                ui.close();
            }
            if c.kind.is_sql() && icons::menu_item(ui, Glyph::Script, "New SQL Script", true).clicked() {
                acts.push(Act::NewScript(c.name.clone()));
                ui.close();
            }
            if icons::menu_item(ui, Glyph::Diagram, "Schema Diagram", connected && c.kind.is_sql()).on_hover_text("Every table of the schema and its foreign keys").clicked() {
                acts.push(Act::SchemaDiagram(c.name.clone()));
                ui.close();
            }
            if icons::menu_item(ui, Glyph::Code, "Generate Entity Code…", connected && c.kind.is_sql()).on_hover_text("Java (JPA), C# (EF Core), Python (SQLAlchemy), Go, Rust (sqlx)").clicked() {
                acts.push(Act::Codegen(c.name.clone(), vec![]));
                ui.close();
            }
            if icons::menu_item(ui, Glyph::Export, "Export Schema…", connected && c.kind.is_sql()).on_hover_text("Every table: DDL and data as a SQL script, or one CSV / JSON / XML file per table").clicked() {
                acts.push(Act::Export(c.name.clone(), vec![]));
                ui.close();
            }
            if icons::menu_item(ui, Glyph::Export, "Backup…", connected && c.kind.is_sql()).on_hover_text("Every table — CREATE TABLE and the data — in one SQL script, parents before children").clicked() {
                acts.push(Act::Backup(c.name.clone()));
                ui.close();
            }
            if icons::menu_item(ui, Glyph::Import, "Restore…", connected && c.kind.is_sql() && !c.read_only).on_hover_text("Run a backup script: its tables are dropped and created again with their data").clicked() {
                acts.push(Act::Restore(c.name.clone()));
                ui.close();
            }
            if icons::menu_item(ui, Glyph::Refresh, "Refresh", connected).clicked() {
                acts.push(Act::Refresh(c.name.clone()));
                ui.close();
            }
            if uncommitted > 0 {
                ui.separator();
                if icons::menu_item(ui, Glyph::Commit, &format!("Commit ({uncommitted})"), true).clicked() {
                    acts.push(Act::Tx(c.name.clone(), true));
                    ui.close();
                }
                if icons::menu_item(ui, Glyph::Rollback, "Rollback", true).clicked() {
                    acts.push(Act::Tx(c.name.clone(), false));
                    ui.close();
                }
            }
            ui.separator();
            if crate::menu_items::text_row(ui, "Edit Connection…", true).clicked() {
                acts.push(Act::Edit(c.name.clone()));
                ui.close();
            }
            if crate::menu_items::text_row(ui, "Duplicate…", true).on_hover_text("Same settings, e.g. for the next environment").clicked() {
                acts.push(Act::Duplicate(c.name.clone()));
                ui.close();
            }
            if icons::menu_item(ui, Glyph::Copy, "Copy Name", true).clicked() {
                acts.push(Act::Copy(c.name.clone()));
                ui.close();
            }
            nav::move_menu(ui, &folders, &c.folder, |to| {
                acts.push(match to {
                    Some(f) => Act::Move(c.name.clone(), f),
                    None => Act::NewFolderFor(c.name.clone()),
                })
            });
            ui.separator();
            if crate::menu_items::text_row(ui, "Delete", true).clicked() {
                acts.push(Act::Delete(c.name.clone()));
                ui.close();
            }
        });
        if !open {
            return;
        }
        let Some(rt) = self.db.rt.get(&c.name) else {
            acts.push(Act::Connect(c.name.clone()));
            return;
        };
        let objects: Vec<ObjectInfo> = match &rt.objects {
            Some(Ok(o)) => o.clone(),
            Some(Err(e)) => {
                ui.horizontal(|ui| {
                    ui.add_space((depth + 1) as f32 * 14.0 + 16.0);
                    ui.label(RichText::new(e).small().color(pal.danger));
                });
                return;
            }
            None => {
                ui.horizontal(|ui| {
                    ui.add_space((depth + 1) as f32 * 14.0 + 16.0);
                    match &rt.state {
                        ConnState::Failed(e) => {
                            ui.label(RichText::new(e).small().color(pal.danger));
                        }
                        _ => {
                            ui.spinner();
                            ui.weak("loading…");
                        }
                    }
                });
                return;
            }
        };
        for (kind, title) in categories(c.kind) {
            let items: Vec<&ObjectInfo> = objects.iter().filter(|o| o.kind == *kind && (needle.is_empty() || o.name.to_ascii_lowercase().contains(needle))).collect();
            if items.is_empty() {
                continue;
            }
            let ck = format!("k:{}:{kind}", c.name);
            // Categories open by default when filtering.
            let open = self.db.expanded.contains(&ck) || !needle.is_empty();
            let invalid = items.iter().filter(|o| !o.valid).count();
            let mut r = Row::new(depth + 1, RichText::new(format!("{title} ({})", items.len()))).open(open).pic(Pic::Glyph(icons::glyph_for_object(kind), icons::object_color(kind, pal.dark)));
            if invalid > 0 {
                r = r.tag_icon(chrome::Icon::Warning, pal.attention, "Invalid objects").tag(RichText::new(format!("{invalid} invalid")).color(pal.attention));
            }
            if r.show(ui).resp.clicked() {
                acts.push(Act::Toggle(ck.clone()));
            }
            if !open {
                continue;
            }
            for o in items.iter().take(5000) {
                self.nav_object(ui, c, o, depth + 2, acts);
            }
        }
    }

    fn nav_object(&mut self, ui: &mut egui::Ui, c: &ConnConfig, o: &ObjectInfo, depth: usize, acts: &mut Vec<Act>) {
        let pal = palette();
        let table = matches!(o.kind.as_str(), "table" | "view" | "materialized view");
        let tk = format!("t:{}:{}", c.name, o.name);
        let open = table && self.db.expanded.contains(&tk);
        let col = if o.valid { ui.visuals().text_color() } else { pal.danger };
        let resp = row(ui, depth, table.then_some(open), RowIcon::Glyph(icons::glyph_for_object(&o.kind), icons::object_color(&o.kind, pal.dark)), RichText::new(&o.name).color(col), false);
        let tip = match o.kind.as_str() {
            "table" | "view" => "click: columns and relations · double-click: SELECT * · right-click: diagram, usages…",
            "package" => "double-click: open the body · right-click: spec, compile, usages, simulate",
            "sequence" | "synonym" => "right-click: usages, copy the name",
            _ => "double-click: open the source · right-click: compile, usages, simulate",
        };
        let resp = resp.on_hover_text(format!("{}{}\n{tip}", o.kind, if o.valid { "" } else { " — INVALID (compile errors)" }));
        if resp.clicked() && table {
            acts.push(Act::Toggle(tk.clone()));
            if !open {
                acts.push(Act::Details(c.name.clone(), o.name.clone()));
            }
        }
        if resp.double_clicked() {
            match o.kind.as_str() {
                // Redis: any key (string, hash, list…) shows its value.
                _ if c.kind == Kind::Redis => acts.push(Act::QueryTable(c.name.clone(), o.name.clone())),
                "table" | "view" | "materialized view" | "collection" => acts.push(Act::QueryTable(c.name.clone(), o.name.clone())),
                "package" => acts.push(Act::Open(c.name.clone(), RoutineInfo { name: o.name.clone(), kind: "package body".into(), valid: o.valid })),
                "procedure" | "function" | "trigger" => acts.push(Act::Open(c.name.clone(), RoutineInfo { name: o.name.clone(), kind: o.kind.clone(), valid: o.valid })),
                _ => {}
            }
        }
        let oracle = c.kind == Kind::Oracle;
        resp.context_menu(|ui| {
            match o.kind.as_str() {
                "collection" | "view" if c.kind == Kind::MongoDb => {
                    if icons::menu_item(ui, Glyph::Run, "Find (first 100)", true).clicked() {
                        acts.push(Act::QueryTable(c.name.clone(), o.name.clone()));
                        ui.close();
                    }
                }
                "table" | "view" | "materialized view" if c.kind.is_sql() => {
                    if icons::menu_item(ui, Glyph::Run, "SELECT * (first rows)", true).clicked() {
                        acts.push(Act::QueryTable(c.name.clone(), o.name.clone()));
                        ui.close();
                    }
                    if icons::menu_item(ui, Glyph::Diagram, "Relations Diagram", true).on_hover_text("This table, the tables it references and the tables referencing it").clicked() {
                        acts.push(Act::Diagram(c.name.clone(), o.name.clone()));
                        ui.close();
                    }
                    if icons::menu_item(ui, Glyph::Export, "Export Data…", true).on_hover_text("CSV, TSV, JSON, XML, SQL (with DDL), Markdown").clicked() {
                        acts.push(Act::Export(c.name.clone(), vec![o.name.clone()]));
                        ui.close();
                    }
                    if o.kind == "table" && icons::menu_item(ui, Glyph::Code, "Generate Entity Code…", true).on_hover_text("Java (JPA), C# (EF Core), Python (SQLAlchemy), Go, Rust (sqlx)").clicked() {
                        acts.push(Act::Codegen(c.name.clone(), vec![o.name.clone()]));
                        ui.close();
                    }
                    if o.kind == "table" && icons::menu_item(ui, Glyph::Import, "Import Data…", !c.read_only).on_hover_text("From CSV, TSV, JSON, XML or a SQL script").clicked() {
                        acts.push(Act::Import(c.name.clone(), o.name.clone()));
                        ui.close();
                    }
                    if o.kind == "view" && icons::menu_item(ui, Glyph::Code, "Open Source", true).clicked() {
                        acts.push(Act::Open(c.name.clone(), RoutineInfo { name: o.name.clone(), kind: "view".into(), valid: o.valid }));
                        ui.close();
                    }
                    if o.kind == "view" && oracle && icons::menu_item(ui, Glyph::Compile, "Compile", true).clicked() {
                        acts.push(Act::Compile(c.name.clone(), o.name.clone(), "view".into()));
                        ui.close();
                    }
                }
                "package" => {
                    if icons::menu_item(ui, Glyph::Code, "Open Spec (header)", true).clicked() {
                        acts.push(Act::Open(c.name.clone(), RoutineInfo { name: o.name.clone(), kind: "package spec".into(), valid: o.valid }));
                        ui.close();
                    }
                    if icons::menu_item(ui, Glyph::Code, "Open Body", true).clicked() {
                        acts.push(Act::Open(c.name.clone(), RoutineInfo { name: o.name.clone(), kind: "package body".into(), valid: o.valid }));
                        ui.close();
                    }
                    if icons::menu_item(ui, Glyph::Compile, "Compile", true).on_hover_text("ALTER PACKAGE … COMPILE (spec and body); errors in Problems").clicked() {
                        acts.push(Act::Compile(c.name.clone(), o.name.clone(), "package".into()));
                        ui.close();
                    }
                    if debug_item(ui, "Simulate…").clicked() {
                        acts.push(Act::Simulate(c.name.clone(), o.name.clone()));
                        ui.close();
                    }
                }
                "procedure" | "function" | "trigger" => {
                    if icons::menu_item(ui, Glyph::Code, "Open Source", true).clicked() {
                        acts.push(Act::Open(c.name.clone(), RoutineInfo { name: o.name.clone(), kind: o.kind.clone(), valid: o.valid }));
                        ui.close();
                    }
                    if oracle && icons::menu_item(ui, Glyph::Compile, "Compile", true).clicked() {
                        acts.push(Act::Compile(c.name.clone(), o.name.clone(), o.kind.clone()));
                        ui.close();
                    }
                    if o.kind != "trigger" && debug_item(ui, "Simulate…").clicked() {
                        acts.push(Act::Simulate(c.name.clone(), o.name.clone()));
                        ui.close();
                    }
                }
                _ => {}
            }
            ui.separator();
            if icons::menu_item(ui, Glyph::Usages, "Find Usages            ⌥F7", true).clicked() {
                acts.push(Act::Usages(c.name.clone(), o.name.clone()));
                ui.close();
            }
            if !table && icons::menu_item(ui, Glyph::Hierarchy, "Call Hierarchy         ⌃⌥H", true).clicked() {
                acts.push(Act::Hierarchy(c.name.clone(), o.name.clone()));
                ui.close();
            }
            if icons::menu_item(ui, Glyph::Copy, "Copy Name", true).clicked() {
                acts.push(Act::Copy(o.name.clone()));
                ui.close();
            }
        });
        if open {
            self.nav_table_children(ui, c, o, depth + 1, acts);
        }
    }

    /// Under an open table: columns (key markers), foreign keys out / in, indexes.
    fn nav_table_children(&mut self, ui: &mut egui::Ui, c: &ConnConfig, o: &ObjectInfo, depth: usize, acts: &mut Vec<Act>) {
        let pal = palette();
        let key = o.name.to_ascii_uppercase();
        let rt = self.db.rt.get(&c.name);
        let Some(d) = rt.and_then(|r| r.details.get(&key)).cloned() else {
            // Columns only (older cache) while the details load.
            match rt.and_then(|r| r.columns.get(&key)).cloned() {
                Some(cols) => {
                    for col in cols {
                        row(ui, depth + 1, None, RowIcon::Glyph(Glyph::Column, icons::object_color("column", pal.dark)), RichText::new(format!("{}  {}", col.name, col.type_name)).monospace().size(12.0), false);
                    }
                }
                None => {
                    ui.horizontal(|ui| {
                        ui.add_space((depth + 1) as f32 * 14.0 + 16.0);
                        ui.spinner();
                    });
                }
            }
            return;
        };
        let fk_cols: std::collections::HashSet<String> = d.fks.iter().flat_map(|f| f.columns.iter().map(|c| c.to_ascii_uppercase())).collect();
        for col in &d.columns {
            let pk = d.pk.iter().any(|p| p.eq_ignore_ascii_case(&col.name));
            let fk = fk_cols.contains(&col.name.to_ascii_uppercase());
            let (g, color) = if pk {
                (Glyph::PrimaryKey, Color32::from_rgb(0xD4, 0xA0, 0x17))
            } else if fk {
                (Glyph::ForeignKey, pal.accent)
            } else {
                (Glyph::Column, icons::object_color("column", pal.dark))
            };
            let resp = row(ui, depth + 1, None, RowIcon::Glyph(g, color), RichText::new(&col.name).monospace().size(12.0), false);
            resp.on_hover_text(format!("{}{}{}{}", col.type_name, if col.nullable { "" } else { " NOT NULL" }, if pk { " · primary key" } else { "" }, if fk { " · foreign key" } else { "" }));
        }
        let rel = |ui: &mut egui::Ui, g: Glyph, other: &str, cols: &str, acts: &mut Vec<Act>| {
            // The glyph (Callees / Callers) shows the direction; no arrow character.
            let resp = row(ui, depth + 2, None, RowIcon::Glyph(g, pal.accent), RichText::new(other).monospace().size(12.0), false);
            let resp = resp.on_hover_text(format!("{cols}\ndouble-click: show {other}"));
            if resp.double_clicked() {
                acts.push(Act::Reveal(c.name.clone(), other.to_string()));
            }
        };
        if !d.fks.is_empty() {
            row(ui, depth + 1, None, RowIcon::Glyph(Glyph::ForeignKey, pal.muted), RichText::new(format!("Foreign keys ({})", d.fks.len())).small(), false);
            for f in &d.fks {
                rel(ui, Glyph::Callees, &f.ref_table, &format!("{} ({}) → {} ({})", f.name, f.columns.join(", "), f.ref_table, f.ref_columns.join(", ")), acts);
            }
        }
        if !d.referenced_by.is_empty() {
            row(ui, depth + 1, None, RowIcon::Glyph(Glyph::ForeignKey, pal.muted), RichText::new(format!("Referenced by ({})", d.referenced_by.len())).small(), false);
            for f in &d.referenced_by {
                rel(ui, Glyph::Callers, &f.table, &format!("{}.{} ({}) → {}", f.table, f.name, f.columns.join(", "), f.ref_columns.join(", ")), acts);
            }
        }
        if !d.indexes.is_empty() {
            row(ui, depth + 1, None, RowIcon::Glyph(Glyph::Index, pal.muted), RichText::new(format!("Indexes ({})", d.indexes.len())).small(), false);
            for x in &d.indexes {
                row(ui, depth + 2, None, RowIcon::None, RichText::new(format!("{}{} ({})", x.name, if x.unique { " UNIQUE" } else { "" }, x.columns.join(", "))).monospace().size(11.5).color(pal.muted), false);
            }
        }
        if (!d.fks.is_empty() || !d.referenced_by.is_empty())
            && ui
                .horizontal(|ui| {
                    ui.add_space((depth + 1) as f32 * 14.0 + 16.0);
                    icons::button(ui, Glyph::Diagram, "Diagram")
                })
                .inner
                .clicked()
        {
            acts.push(Act::Diagram(c.name.clone(), o.name.clone()));
        }
    }

    /// Ask for a table's keys and relations (once; cached).
    pub(super) fn db_want_details(&mut self, conn: &str, table: &str) {
        let key = table.to_ascii_uppercase();
        let Some(rt) = self.db.rt.get_mut(conn) else { return };
        if rt.details.contains_key(&key) {
            return;
        }
        rt.loading.insert(key);
        let id = self.db.next_id;
        self.db.next_id += 1;
        if let Some(rt) = self.db.rt.get(conn) {
            rt.session.send(Req::TableDetails { id, table: table.to_string() });
        }
    }

    /// Ask for a table's columns (once; cached).
    pub(super) fn db_want_columns(&mut self, conn: &str, table: &str) {
        let key = table.to_ascii_uppercase();
        let schema = self.db.rt.get(conn).and_then(|r| r.tables.as_ref()).and_then(|t| t.as_ref().ok()).and_then(|ts| ts.iter().find(|t| t.name.eq_ignore_ascii_case(table))).map(|t| t.schema.clone());
        let Some(rt) = self.db.rt.get_mut(conn) else { return };
        if rt.columns.contains_key(&key) || !rt.loading.insert(key) {
            return;
        }
        let id = self.db.next_id;
        self.db.next_id += 1;
        let schema = schema.unwrap_or_else(|| self.db.config(conn).map(|c| if c.kind == Kind::Oracle { c.user.to_ascii_uppercase() } else { c.database.clone() }).unwrap_or_default());
        if let Some(rt) = self.db.rt.get(conn) {
            rt.session.columns(id, TableInfo { schema, name: table.to_string(), kind: "table".into() });
        }
    }

    fn nav_apply(&mut self, ctx: &egui::Context, a: Act) {
        match a {
            Act::Toggle(k) => {
                if !self.db.expanded.remove(&k) {
                    self.db.expanded.insert(k);
                }
            }
            Act::Select(n) => {
                if let Some(i) = self.db.conns.iter().position(|c| c.name == n) {
                    self.db.selected = i;
                }
                self.db_open(&n);
            }
            Act::Connect(n) => self.db_open(&n),
            Act::Disconnect(n) => self.db_disconnect(&n),
            Act::Refresh(n) => {
                let id = self.db.take_id();
                if let Some(rt) = self.db.rt.get_mut(&n) {
                    rt.columns.clear();
                    rt.session.send(Req::Objects { id });
                }
            }
            Act::NewConn(folder) => {
                let mut cfg = ConnConfig::new(Kind::Oracle);
                cfg.folder = folder;
                self.db_open_form(cfg, None);
            }
            Act::Edit(n) => {
                if let Some(c) = self.db.config(&n).cloned() {
                    self.db_open_form(c, Some(n));
                }
            }
            Act::Duplicate(n) => {
                if let Some(mut c) = self.db.config(&n).cloned() {
                    c.name = format!("{n} (copy)");
                    self.db_open_form(c, None);
                }
            }
            Act::Delete(n) => {
                if self.db.rt.get(&n).is_some_and(|r| r.uncommitted > 0) {
                    self.host.set_status(&format!("{n} has uncommitted changes — commit or roll back first"));
                    return;
                }
                self.db.rt.remove(&n);
                self.db.conns.retain(|c| c.name != n);
                self.db.selected = self.db.selected.min(self.db.conns.len().saturating_sub(1));
                if let Err(e) = self.db_save() {
                    self.host.set_status(&e);
                }
            }
            Act::NewScript(n) => self.db_new_script(&n),
            Act::Tx(n, commit) => {
                self.db_tx_end(&n, commit);
            }
            // In the connection's console tab, results under it (DataGrip / DBeaver).
            Act::QueryTable(n, t) if self.db.config(&n).is_some_and(|c| c.kind == Kind::MongoDb) => {
                let simple = t.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') && !t.starts_with(|c: char| c.is_ascii_digit());
                let coll = if simple { format!("db.{t}") } else { format!("db.getCollection(\"{}\")", t.replace('"', "\\\"")) };
                self.sql_console_run(&n, &format!("{coll}.find({{}}).limit(100)"));
            }
            Act::QueryTable(n, t) if self.db.config(&n).is_some_and(|c| c.kind == Kind::Redis) => {
                let kind = self.db.rt.get(&n).and_then(|r| r.objects.as_ref()).and_then(|o| o.as_ref().ok()).and_then(|o| o.iter().find(|x| x.name == t)).map(|x| x.kind.clone()).unwrap_or_default();
                self.sql_console_run(&n, &crate::db::redis::view_command(&t, &kind));
            }
            Act::QueryTable(n, t) => {
                let d = crate::db::dialect(self.db.config(&n).map(|c| c.kind).unwrap_or_default());
                self.sql_console_run(&n, &format!("SELECT * FROM {}", crate::db::transfer::ident(&t, d)));
            }
            Act::Details(n, t) => self.db_want_details(&n, &t),
            Act::Diagram(n, t) => self.er_open_table(&n, &t),
            Act::SchemaDiagram(n) => self.er_open_schema(&n),
            Act::Export(n, t) => self.transfer_export_form(&n, &t),
            Act::Import(n, t) => self.transfer_import_form(&n, &t),
            Act::Codegen(n, t) => self.codegen_form(&n, &t),
            Act::Console(n) => {
                self.sql_open_console(&n);
            }
            Act::Usages(n, o) => self.refs_find(&n, &o),
            Act::Hierarchy(n, o) => self.refs_hierarchy(&n, &o),
            Act::Reveal(n, t) => {
                // Open the category and the table, scroll is left to the user.
                let kind = self.db.rt.get(&n).and_then(|r| r.objects.as_ref()).and_then(|o| o.as_ref().ok()).and_then(|o| o.iter().find(|x| x.name.eq_ignore_ascii_case(&t))).map(|x| x.kind.clone()).unwrap_or_else(|| "table".into());
                self.db.expanded.insert(format!("c:{n}"));
                self.db.expanded.insert(format!("k:{n}:{kind}"));
                self.db.expanded.insert(format!("t:{n}:{t}"));
                self.db_want_details(&n, &t);
                self.db.filter = t;
            }
            Act::Open(n, r) => {
                self.db_request_source(&n, r, true);
            }
            Act::Compile(n, name, kind) => {
                let file = self
                    .host
                    .tabs()
                    .into_iter()
                    .filter_map(|t| self.host.tab_path(t))
                    .find(|p| p.file_stem().is_some_and(|s| s.to_string_lossy().eq_ignore_ascii_case(&name)) && self.sql_conn_index(p).and_then(|i| self.db.conns.get(i)).is_some_and(|c| c.name == n));
                self.db_compile(&n, &name, &kind, file);
            }
            Act::Simulate(n, name) => {
                // Open the source; the Simulate dialog opens when it arrives.
                let kind = self.db.rt.get(&n).and_then(|r| r.objects.as_ref()).and_then(|o| o.as_ref().ok()).and_then(|o| o.iter().find(|x| x.name == name)).map(|x| x.kind.clone()).unwrap_or_else(|| "procedure".into());
                let kind = if kind == "package" { "package body".to_string() } else { kind };
                let id = self.db_request_source(&n, RoutineInfo { name, kind, valid: true }, true);
                self.sql.simulate_after = Some(id);
            }
            Act::Copy(s) => ctx.copy_text(s),
            Act::Backup(n) => self.transfer_backup_form(&n),
            Act::Restore(n) => self.transfer_restore_form(&n),
            Act::Move(n, folder) => {
                if let Some(c) = self.db.conns.iter_mut().find(|c| c.name == n)
                    && c.folder != folder
                {
                    c.folder = folder;
                    if let Err(e) = self.db_save() {
                        self.host.set_status(&e);
                    }
                }
            }
            Act::RenameFolder(f) => self.db.folder_ask = Some(nav::Ask::new(FolderFor::Rename(f.clone()), "Rename Folder", FOLDER_PROMPT, &f)),
            Act::NewFolderFor(n) => self.db.folder_ask = Some(nav::Ask::new(FolderFor::Conn(n), "New Folder", FOLDER_PROMPT, "")),
        }
    }

    /// Rename a folder / a new folder for a connection.
    pub(super) fn db_folder_dialog(&mut self, ctx: &egui::Context) {
        let Some((what, new)) = nav::ask_dialog(ctx, "db-folder", &mut self.db.folder_ask) else { return };
        match what {
            FolderFor::Rename(old) => {
                for c in self.db.conns.iter_mut().filter(|c| c.folder == old) {
                    c.folder = new.clone();
                }
                if self.db.expanded.remove(&format!("fc:{old}")) {
                    self.db.expanded.insert(format!("fc:{new}"));
                }
            }
            FolderFor::Conn(n) => {
                if let Some(c) = self.db.conns.iter_mut().find(|c| c.name == n) {
                    c.folder = new;
                }
            }
        }
        if let Err(e) = self.db_save() {
            self.host.set_status(&e);
        }
    }

    /// A new SQL file bound to a connection (`.kernway/db/<conn>/scripts/`).
    pub(super) fn db_new_script(&mut self, conn: &str) {
        let Some(root) = self.host.project_root() else { return };
        let safe: String = conn.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') { c } else { '_' }).collect();
        let dir = root.join(".kernway").join("db").join(&safe).join("scripts");
        let _ = std::fs::create_dir_all(&dir);
        let mut n = 1;
        let path = loop {
            let p = dir.join(format!("script-{n}.sql"));
            if !p.exists() {
                break p;
            }
            n += 1;
        };
        if std::fs::write(&path, format!("-- {conn}\n\n")).is_err() {
            return;
        }
        let path = path.canonicalize().unwrap_or(path);
        self.sql_conn.insert(path.clone(), conn.to_string());
        if let Some(i) = self.host.open_file(&path) {
            self.host.set_caret(i, (2, 0), None);
        }
        self.db_open(conn);
    }

    /// The transaction dialog: after a change on a manual-commit connection,
    /// and when leaving with uncommitted changes.
    pub(super) fn db_tx_window(&mut self, ctx: &egui::Context) {
        let Some(p) = self.db.tx_prompt.take() else { return };
        let pal = palette();
        let pending = self.db.uncommitted();
        let n = self.db.rt.get(&p.conn).map(|r| r.uncommitted).unwrap_or(0);
        let leaving = p.then.is_some();
        let env = self.db.config(&p.conn).map(|c| c.env.clone()).unwrap_or_default();
        let (title, buttons): (&str, Vec<(&str, crate::dialog::Role)>) = if leaving {
            ("Uncommitted Changes", vec![("Cancel", crate::dialog::Role::Normal), ("Roll Back", crate::dialog::Role::Normal), ("Commit", crate::dialog::Role::Primary)])
        } else {
            ("Commit Changes?", vec![("Roll Back", crate::dialog::Role::Normal), ("Later", crate::dialog::Role::Normal), ("Commit", crate::dialog::Role::Primary)])
        };
        let enabled = vec![true; buttons.len()];
        let out = crate::dialog::show(ctx, "db-tx", title, crate::dialog::Size::Small, &buttons, &enabled, |_| {}, |ui| {
            if !p.what.is_empty() {
                chrome::icon_label(ui, chrome::Icon::Check, pal.ok, RichText::new(&p.what).color(pal.ok));
                ui.add_space(6.0);
            }
            let [r, g, b] = db::env_rgb(&env);
            ui.horizontal(|ui| {
                ui.label(RichText::new(&p.conn).strong());
                if !env.is_empty() {
                    ui.label(RichText::new(&env).color(Color32::from_rgb(r, g, b)).strong());
                }
            });
            ui.label(format!("{n} change{} not committed to the database yet.", if n == 1 { " is" } else { "s are" }));
            if leaving {
                let others: Vec<String> = pending.iter().filter(|(c, _)| *c != p.conn).map(|(c, n)| format!("{c} ({n})")).collect();
                if !others.is_empty() {
                    ui.label(RichText::new(format!("Also uncommitted: {}", others.join(", "))).color(pal.muted));
                }
                ui.label(RichText::new("Commit them, roll them back, or cancel to stay.").color(pal.muted));
            } else {
                ui.label(RichText::new("Later keeps the transaction open (Commit / Rollback in the Database window, or right-click the connection).").color(pal.muted));
            }
        });
        use crate::dialog::Outcome;
        match (leaving, out) {
            (_, Outcome::None) => self.db.tx_prompt = Some(p),
            // Leaving: Cancel / Close button = stay.
            (true, Outcome::Clicked(0) | Outcome::Closed) => {
                #[cfg(target_os = "macos")]
                crate::macos_quit::reset();
            }
            (true, Outcome::Clicked(i)) => {
                let commit = i == 2;
                for (c, _) in pending {
                    self.db_tx_end(&c, commit);
                    if let Some(rt) = self.db.rt.get_mut(&c) {
                        // The reply confirms; leaving proceeds now (the session ends it either way).
                        rt.uncommitted = 0;
                    }
                }
                match p.then {
                    Some(TxThen::Disconnect(n)) => {
                        self.db.rt.remove(&n);
                    }
                    Some(TxThen::Close) => {
                        // Give the sessions a moment to send COMMIT / ROLLBACK, then go on leaving.
                        std::thread::sleep(std::time::Duration::from_millis(300));
                        self.host.continue_leaving(crate::module::Leave::Quit);
                    }
                    Some(TxThen::Open(path)) => {
                        std::thread::sleep(std::time::Duration::from_millis(300));
                        self.host.continue_leaving(crate::module::Leave::Open(path));
                    }
                    None => {}
                }
            }
            (false, Outcome::Clicked(0)) => {
                self.db_tx_end(&p.conn, false);
            }
            (false, Outcome::Clicked(2)) => {
                self.db_tx_end(&p.conn, true);
            }
            (false, _) => {}
        }
    }

    /// Production: "this statement writes — run it?"
    pub(super) fn db_confirm_window(&mut self, ctx: &egui::Context) {
        let Some((sql, conn, rest)) = self.db.confirm_write.take() else { return };
        let pal = palette();
        let env = self.db.config(&conn).map(|c| c.env.clone()).unwrap_or_default();
        let out = crate::dialog::show(
            ctx,
            "db-confirm",
            "Run on Production?",
            crate::dialog::Size::Small,
            &[("Cancel", crate::dialog::Role::Normal), ("Run", crate::dialog::Role::Primary)],
            &[true, true],
            |_| {},
            |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(&conn).strong());
                    ui.label(RichText::new(&env).color(pal.danger).strong());
                });
                ui.label("This statement changes data or schema:");
                egui::ScrollArea::vertical().max_height(120.0).show(ui, |ui| {
                    ui.label(RichText::new(&sql).monospace());
                });
                if !rest.is_empty() {
                    ui.label(RichText::new(format!("…and {} more statement(s) of the script.", rest.len())).color(pal.muted));
                }
            },
        );
        match out {
            crate::dialog::Outcome::None => self.db.confirm_write = Some((sql, conn, rest)),
            crate::dialog::Outcome::Clicked(1) => {
                // Confirmed: run (the marker skips asking again for this one).
                self.db.confirm_write = Some((String::new(), String::new(), vec![]));
                self.db_run_user(&sql, rest);
                self.db.confirm_write = None;
            }
            _ => {}
        }
    }

    /// Before leaving (closing, opening another folder): uncommitted changes
    /// are asked about first. Returns true when nothing needs asking.
    pub(super) fn db_leave(&mut self, then: TxThen) -> bool {
        let pending = self.db.uncommitted();
        let Some((conn, _)) = pending.first() else { return true };
        if self.db.tx_prompt.as_ref().is_none_or(|p| p.then.is_none()) {
            self.db.tx_prompt = Some(TxPrompt { conn: conn.clone(), what: String::new(), then: Some(then) });
        }
        false
    }
}
