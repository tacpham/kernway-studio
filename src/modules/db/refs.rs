//! Navigating database code, like IntelliJ:
//!
//! * **Find Usages** (⌥F7 / Alt+F7, right-click): who uses an object (the
//!   database's dependency catalog), what it uses, every line of stored code
//!   that mentions it, and the project's SQL files that do;
//! * **Call Hierarchy** (⌃⌥H / Ctrl+Alt+H): callers (or callees) as a tree,
//!   expanded level by level;
//! * **Go to Declaration** (⌘B / Ctrl+B, ⌘/Ctrl+click): a subprogram of the
//!   same file → its line; a package / procedure / function → its source; a
//!   table / view → its relations diagram.
//!
//! Results live in the Database window's **Usages** tab; double-click opens a
//! hit at its line.

use super::Cx;
use super::panel::ResultTab;
use crate::db::{Deps, ObjRef, Req, RoutineInfo, SourceHit};
use crate::icons::{self, Glyph};
use crate::theme::palette;
use eframe::egui::{self, RichText};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// Where to put the caret once a source opens.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Goto {
    None,
    Line(u32),
    /// The first line declaring this subprogram (`PROCEDURE name` / `FUNCTION name`).
    Decl(String),
}

#[derive(Default)]
pub(super) struct Refs {
    pub conn: String,
    pub target: String,
    pub hierarchy: bool,
    /// Call hierarchy direction: callers (true) or callees.
    pub callers: bool,
    pub deps: HashMap<String, Result<Deps, String>>,
    pub asked: HashSet<String>,
    pub hits: Option<Result<Vec<SourceHit>, String>>,
    pub files: Vec<(PathBuf, u32, String)>,
    pub open: HashSet<String>,
}

const SQL_EXT: &[&str] = &["sql", "pks", "pkb", "pck", "prc", "fnc", "trg", "plsql", "pls", "ddl"];

fn routine_kind(kind: &str) -> &str {
    match kind {
        "package" | "package body" => "package body",
        "package spec" => "package spec",
        k => k,
    }
}

impl Cx<'_> {
    /// Find Usages of `name` on connection `conn`.
    pub(super) fn refs_find(&mut self, conn: &str, name: &str) {
        self.db_open(conn);
        let name = name.trim().trim_matches('"').to_string();
        if name.is_empty() {
            return;
        }
        let mut r = Refs { conn: conn.into(), target: name.clone(), callers: true, ..Default::default() };
        // Project SQL files mentioning it (whole word).
        if let Some(root) = self.host.project_root() {
            let up = name.to_ascii_uppercase();
            let mut n = 0;
            walk(&root, &mut |p| {
                n += 1;
                if n > 5000 {
                    return;
                }
                if let Ok(t) = std::fs::read_to_string(p) {
                    for (i, l) in t.lines().enumerate() {
                        if crate::db::oracle::contains_word(&l.to_ascii_uppercase(), &up) {
                            r.files.push((p.to_path_buf(), i as u32 + 1, l.trim().to_string()));
                        }
                    }
                }
            });
        }
        self.db.refs = Some(r);
        self.refs_ask(conn, &name);
        let id = self.db.take_id();
        if let Some(rt) = self.db.rt.get(conn) {
            rt.session.send(Req::FindInSource { id, word: name.clone() });
        }
        self.db.tab = ResultTab::Usages;
        self.show_db_results();
        self.host.set_status(&format!("Finding usages of {name} …"));
    }

    /// Call Hierarchy of `name`.
    pub(super) fn refs_hierarchy(&mut self, conn: &str, name: &str) {
        self.refs_find(conn, name);
        if let Some(r) = self.db.refs.as_mut() {
            r.hierarchy = true;
            r.open.insert(name.to_ascii_uppercase());
        }
    }

    fn refs_ask(&mut self, conn: &str, name: &str) {
        let key = name.to_ascii_uppercase();
        let Some(r) = self.db.refs.as_mut() else { return };
        if !r.asked.insert(key) {
            return;
        }
        let id = self.db.take_id();
        if let Some(rt) = self.db.rt.get(conn) {
            rt.session.send(Req::Dependencies { id, name: name.to_string(), kind: String::new() });
        }
    }

    pub(super) fn refs_deps(&mut self, conn: &str, name: &str, result: Result<Deps, String>) {
        if let Some(r) = self.db.refs.as_mut()
            && r.conn == conn
        {
            r.deps.insert(name.to_ascii_uppercase(), result);
        }
    }

    pub(super) fn refs_found(&mut self, conn: &str, word: &str, result: Result<Vec<SourceHit>, String>) {
        if let Some(r) = self.db.refs.as_mut()
            && r.conn == conn
            && r.target.eq_ignore_ascii_case(word)
        {
            r.hits = Some(result);
            self.host.set_status(&String::new());
        }
    }

    /// Open an object's source (at a line / its declaration).
    pub(super) fn refs_open(&mut self, conn: &str, name: &str, kind: &str, goto: Goto) {
        let kind = routine_kind(kind).to_string();
        if matches!(kind.as_str(), "table" | "view" | "materialized view") {
            self.er_open_table(conn, name);
            return;
        }
        let id = self.db_request_source(conn, RoutineInfo { name: name.to_string(), kind, valid: true }, true);
        self.db.open_source.insert(id, goto);
    }

    /// Put the caret where a [`Goto`] says, in the active tab.
    pub(super) fn refs_goto(&mut self, g: &Goto) {
        let Some((tab, _, text, _)) = self.active_doc() else { return };
        let line = match g {
            Goto::None => return,
            Goto::Line(l) => l.saturating_sub(1) as usize,
            Goto::Decl(name) => {
                let up = name.to_ascii_uppercase();
                match text.lines().position(|l| {
                    let l = l.to_ascii_uppercase();
                    let l = l.trim_start();
                    (l.starts_with("PROCEDURE ") || l.starts_with("FUNCTION ")) && crate::db::oracle::contains_word(l, &up)
                }) {
                    Some(i) => i,
                    None => return,
                }
            }
        };
        self.host.set_caret(tab, (line, 0), None);
    }

    /// The identifier under the caret of the active SQL tab: (qualifier, name).
    pub(super) fn refs_word_at_caret(&self) -> Option<(Option<String>, String)> {
        let (_, _, text, caret) = self.active_doc()?;
        word_at(&text, caret)
    }

    /// The active SQL tab's connection name.
    fn refs_conn(&self) -> Option<String> {
        let p = self.active_path()?;
        let i = self.sql_conn_index(&p)?;
        self.db.conns.get(i).map(|c| c.name.clone())
    }

    /// ⌥F7 in the editor.
    pub(super) fn refs_find_at_caret(&mut self) {
        let (Some(conn), Some((q, name))) = (self.refs_conn(), self.refs_word_at_caret()) else {
            self.host.set_status("Put the caret on a name (and pick a connection for this file).".into());
            return;
        };
        // `pkg.proc`: usages of the package (the database tracks packages).
        let target = if self.refs_is_object(&conn, &name) { name } else { q.filter(|q| self.refs_is_object(&conn, q)).unwrap_or(name) };
        self.refs_find(&conn, &target);
    }

    /// ⌃⌥H in the editor.
    pub(super) fn refs_hierarchy_at_caret(&mut self) {
        let (Some(conn), Some((q, name))) = (self.refs_conn(), self.refs_word_at_caret()) else { return };
        let target = if self.refs_is_object(&conn, &name) { name } else { q.unwrap_or(name) };
        self.refs_hierarchy(&conn, &target);
    }

    fn refs_is_object(&self, conn: &str, name: &str) -> bool {
        self.db.rt.get(conn).and_then(|r| r.objects.as_ref()).and_then(|o| o.as_ref().ok()).is_some_and(|o| o.iter().any(|x| x.name.eq_ignore_ascii_case(name)))
    }

    fn refs_kind(&self, conn: &str, name: &str) -> Option<String> {
        self.db.rt.get(conn).and_then(|r| r.objects.as_ref()).and_then(|o| o.as_ref().ok()).and_then(|o| o.iter().find(|x| x.name.eq_ignore_ascii_case(name)).map(|x| x.kind.clone()))
    }

    /// ⌘B / ⌘-click: go to the declaration of the name under the caret.
    pub(super) fn refs_goto_declaration(&mut self) {
        let Some((q, name)) = self.refs_word_at_caret() else { return };
        // A subprogram of this file.
        if let Some((_, _, a, caret)) = self.active_doc() {
            let up = name.to_ascii_uppercase();
            let decl = a.lines().position(|l| {
                let l = l.trim_start().to_ascii_uppercase();
                (l.starts_with("PROCEDURE ") || l.starts_with("FUNCTION ")) && l.split(|c: char| !(c.is_alphanumeric() || c == '_')).nth(1) == Some(up.as_str())
            });
            let here = Some(caret.0);
            if let Some(l) = decl
                && Some(l) != here
                && q.as_deref().is_none_or(|q| a.to_ascii_uppercase().contains(&format!("PACKAGE BODY {}", q.to_ascii_uppercase())) || a.to_ascii_uppercase().contains(&format!("PACKAGE BODY \"{}\"", q.to_ascii_uppercase())))
            {
                self.refs_goto(&Goto::Line(l as u32 + 1));
                return;
            }
        }
        let Some(conn) = self.refs_conn() else { return };
        // pkg.proc → the package body at proc; else the object itself.
        if let Some(q) = &q
            && self.refs_kind(&conn, q).as_deref() == Some("package")
        {
            self.refs_open(&conn, q, "package body", Goto::Decl(name));
            return;
        }
        match self.refs_kind(&conn, &name) {
            Some(k) => self.refs_open(&conn, &name, &k, Goto::None),
            None => self.host.set_status(&format!("{name}: not a table, view or stored program of {conn}")),
        }
    }

    /// The Usages tab.
    pub(super) fn refs_view(&mut self, ui: &mut egui::Ui) {
        let pal = palette();
        let Some(r) = self.db.refs.as_ref() else {
            ui.weak("Right-click a name (editor or navigator) ▸ Find Usages (⌥F7) or Call Hierarchy (⌃⌥H).");
            return;
        };
        let mut act: Option<Act> = None;
        let target = r.target.clone();
        let conn = r.conn.clone();
        ui.horizontal(|ui| {
            ui.add(icons::image(if r.hierarchy { Glyph::Hierarchy } else { Glyph::Usages }, pal.accent, 15.0));
            ui.label(RichText::new(&target).strong().monospace());
            ui.label(RichText::new(format!("on {conn}")).color(pal.muted));
            ui.separator();
            if ui.selectable_label(!r.hierarchy, "Usages").clicked() {
                act = Some(Act::Mode(false));
            }
            if ui.selectable_label(r.hierarchy, "Call Hierarchy").clicked() {
                act = Some(Act::Mode(true));
            }
            if r.hierarchy {
                ui.separator();
                if ui.add(egui::Button::image_and_text(icons::image(Glyph::Callers, ui.visuals().text_color(), 13.0), "Callers").selected(r.callers)).clicked() {
                    act = Some(Act::Direction(true));
                }
                if ui.add(egui::Button::image_and_text(icons::image(Glyph::Callees, ui.visuals().text_color(), 13.0), "Callees").selected(!r.callers)).clicked() {
                    act = Some(Act::Direction(false));
                }
            }
        });
        ui.separator();
        egui::ScrollArea::vertical().id_salt("refs").auto_shrink([false, false]).show(ui, |ui| {
            if r.hierarchy {
                hierarchy(ui, r, &target, 0, &mut act, &mut HashSet::new());
                return;
            }
            match r.deps.get(&target.to_ascii_uppercase()) {
                None => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.weak("dependencies…");
                    });
                }
                Some(Err(e)) => {
                    ui.label(RichText::new(e).small().color(pal.muted));
                }
                Some(Ok(d)) => {
                    section(ui, &format!("Used by ({})", d.used_by.len()), Glyph::Callers);
                    for o in &d.used_by {
                        obj_row(ui, o, &mut act);
                    }
                    section(ui, &format!("Uses ({})", d.uses.len()), Glyph::Callees);
                    for o in &d.uses {
                        obj_row(ui, o, &mut act);
                    }
                }
            }
            match &r.hits {
                None => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.weak("searching stored code…");
                    });
                }
                Some(Err(e)) => {
                    ui.label(RichText::new(e).color(pal.danger));
                }
                Some(Ok(h)) => {
                    section(ui, &format!("In stored code ({} lines)", h.len()), Glyph::Code);
                    for hit in h {
                        let resp = ui
                            .horizontal(|ui| {
                                ui.add_space(18.0);
                                ui.add(icons::image(icons::glyph_for_object(&hit.kind), icons::object_color(&hit.kind, pal.dark), 13.0));
                                let r = ui.selectable_label(false, RichText::new(format!("{}:{}", hit.name, hit.line)).strong());
                                ui.label(RichText::new(hit.text.trim()).monospace().small());
                                r
                            })
                            .inner;
                        if resp.double_clicked() {
                            act = Some(Act::OpenLine(hit.name.clone(), hit.kind.clone(), hit.line));
                        }
                    }
                }
            }
            if !r.files.is_empty() {
                section(ui, &format!("In project files ({})", r.files.len()), Glyph::Script);
                for (p, l, text) in &r.files {
                    let resp = ui
                        .horizontal(|ui| {
                            ui.add_space(18.0);
                            let name = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                            let r = ui.selectable_label(false, RichText::new(format!("{name}:{l}")).strong());
                            ui.label(RichText::new(text).monospace().small());
                            r
                        })
                        .inner;
                    if resp.double_clicked() {
                        act = Some(Act::OpenFile(p.clone(), *l));
                    }
                }
            }
        });
        let Some(a) = act else { return };
        match a {
            Act::Mode(h) => {
                if let Some(r) = self.db.refs.as_mut() {
                    r.hierarchy = h;
                    r.open.insert(target.to_ascii_uppercase());
                }
            }
            Act::Direction(c) => {
                if let Some(r) = self.db.refs.as_mut() {
                    r.callers = c;
                }
            }
            Act::Toggle(n) => {
                let key = n.to_ascii_uppercase();
                let opened = self.db.refs.as_mut().map(|r| if r.open.remove(&key) { false } else { r.open.insert(key) }).unwrap_or(false);
                if opened {
                    self.refs_ask(&conn, &n);
                }
            }
            Act::Open(n, k) => self.refs_open(&conn, &n, &k, Goto::None),
            Act::OpenLine(n, k, l) => {
                // ALL_SOURCE lines = file lines of the fetched source.
                let kind = if k == "package" { "package spec".to_string() } else { k };
                self.refs_open(&conn, &n, &kind, Goto::Line(l));
            }
            Act::OpenFile(p, l) => {
                if self.host.open_file(&p).is_some() {
                    self.refs_goto(&Goto::Line(l));
                }
            }
        }
    }
}

enum Act {
    Mode(bool),
    Direction(bool),
    Toggle(String),
    Open(String, String),
    OpenLine(String, String, u32),
    OpenFile(PathBuf, u32),
}

fn section(ui: &mut egui::Ui, title: &str, g: Glyph) {
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        ui.add(icons::image(g, palette().muted, 13.0));
        ui.label(RichText::new(title).strong());
    });
}

fn obj_row(ui: &mut egui::Ui, o: &ObjRef, act: &mut Option<Act>) {
    let pal = palette();
    let resp = ui
        .horizontal(|ui| {
            ui.add_space(18.0);
            ui.add(icons::image(icons::glyph_for_object(&o.kind), icons::object_color(&o.kind, pal.dark), 13.0));
            let r = ui.selectable_label(false, RichText::new(&o.name).monospace());
            ui.label(RichText::new(&o.kind).small().color(pal.muted));
            r
        })
        .inner;
    if resp.double_clicked() {
        *act = Some(Act::Open(o.name.clone(), o.kind.clone()));
    }
}

/// One level of the call hierarchy (recursion stops on cycles).
fn hierarchy(ui: &mut egui::Ui, r: &Refs, name: &str, depth: usize, act: &mut Option<Act>, seen: &mut HashSet<String>) {
    let pal = palette();
    let key = name.to_ascii_uppercase();
    let open = r.open.contains(&key);
    let deps = r.deps.get(&key);
    let resp = ui
        .horizontal(|ui| {
            ui.add_space(depth as f32 * 16.0);
            crate::chrome::icon(ui, if open { crate::chrome::Icon::ChevronDown } else { crate::chrome::Icon::ChevronRight }, pal.muted, 10.0, "");
            ui.selectable_label(false, RichText::new(name).monospace())
        })
        .inner;
    if resp.clicked() {
        *act = Some(Act::Toggle(name.to_string()));
    }
    if !open || !seen.insert(key.clone()) {
        return;
    }
    match deps {
        None => {
            ui.horizontal(|ui| {
                ui.add_space((depth + 1) as f32 * 16.0);
                ui.spinner();
            });
        }
        Some(Err(e)) => {
            ui.horizontal(|ui| {
                ui.add_space((depth + 1) as f32 * 16.0);
                ui.label(RichText::new(e).small().color(pal.muted));
            });
        }
        Some(Ok(d)) => {
            let list = if r.callers { &d.used_by } else { &d.uses };
            // Callees: code only (tables are leaves, shown but not expanded).
            for o in list {
                if matches!(o.kind.as_str(), "table" | "view" | "sequence" | "synonym" | "type") {
                    ui.horizontal(|ui| {
                        ui.add_space((depth + 1) as f32 * 16.0 + 14.0);
                        ui.add(icons::image(icons::glyph_for_object(&o.kind), icons::object_color(&o.kind, pal.dark), 12.0));
                        ui.label(RichText::new(&o.name).monospace().color(pal.muted));
                    });
                    continue;
                }
                hierarchy(ui, r, &o.name, depth + 1, act, seen);
            }
            if list.is_empty() {
                ui.horizontal(|ui| {
                    ui.add_space((depth + 1) as f32 * 16.0);
                    ui.weak(if r.callers { "no callers" } else { "calls nothing stored" });
                });
            }
        }
    }
    seen.remove(&key);
}

/// SQL files under `root` (skipping build output and caches).
fn walk(root: &Path, f: &mut dyn FnMut(&Path)) {
    let Ok(rd) = std::fs::read_dir(root) else { return };
    for e in rd.flatten() {
        let p = e.path();
        let name = e.file_name().to_string_lossy().to_string();
        if p.is_dir() {
            if matches!(name.as_str(), "target" | "node_modules" | ".git" | "bin" | "obj" | "build" | "dist" | ".kernway") {
                continue;
            }
            walk(&p, f);
        } else if p.extension().is_some_and(|e| SQL_EXT.contains(&e.to_string_lossy().to_ascii_lowercase().as_str())) {
            f(&p);
        }
    }
}

/// The identifier at `caret` ((line, column)) of `text`: (qualifier, name).
pub(super) fn word_at(text: &str, (line, col): (usize, usize)) -> Option<(Option<String>, String)> {
    let text: Vec<char> = text.lines().nth(line).unwrap_or("").chars().collect();
    let id = |c: char| c.is_alphanumeric() || matches!(c, '_' | '$' | '#');
    let col = col.min(text.len());
    let (mut a, mut b) = (col, col);
    while a > 0 && id(text[a - 1]) {
        a -= 1;
    }
    while b < text.len() && id(text[b]) {
        b += 1;
    }
    if a == b {
        return None;
    }
    let name: String = text[a..b].iter().collect();
    let qual = (a > 1 && text[a - 1] == '.').then(|| {
        let mut q = a - 1;
        while q > 0 && id(text[q - 1]) {
            q -= 1;
        }
        text[q..a - 1].iter().collect::<String>()
    });
    Some((qual.filter(|q| !q.is_empty()), name))
}
