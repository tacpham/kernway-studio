//! Search Everywhere (⇧⇧) and its tabs, as in IntelliJ: All · Classes ·
//! Files · Symbols · Actions · Text, opened on their tab by Go to Class (⌘O),
//! Go to File (⇧⌘O), Go to Symbol (⌥⌘O), Find Action (⇧⌘A); Recent Files
//! (⌘E) is the same popup on its own. A popup at the top of the window,
//! fuzzy matching (`crate::fuzzy`: `OrdCtl` finds `OrderController`); All
//! shows each kind in its group, under its title, with "more" to open its
//! tab. ↑ ↓ Enter, Tab for the next tab, Esc to close; `Order.java:12`
//! opens line 12. Keys: `search_keys.rs`.
//!
//! Files come from an index of the project built on a worker thread (like
//! Find in Files: `.gitignore` respected, build folders skipped), kept for a
//! few seconds; classes and symbols from the language servers already
//! running (`workspace/symbol`) and the one of the open file; Text is Find
//! in Files' engine.

use super::App;
use super::search_keys::Nav;
use crate::search::{Hit, Progress, Query};
use crate::theme::palette;
use eframe::egui::{self, Key, Modifiers, RichText};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Hash)]
pub(super) enum Tab {
    #[default]
    All,
    Classes,
    Files,
    Symbols,
    Actions,
    /// The text in the project's files (Find in Files, in the popup).
    Text,
    /// ⌘E: the files opened lately, most recent first.
    Recent,
}

/// The tabs in IntelliJ's order (Recent Files is a popup of its own).
const TABS: [Tab; 6] = [Tab::All, Tab::Classes, Tab::Files, Tab::Symbols, Tab::Actions, Tab::Text];

impl Tab {
    fn label(self) -> &'static str {
        match self {
            Tab::All => "All",
            Tab::Classes => "Classes",
            Tab::Files => "Files",
            Tab::Symbols => "Symbols",
            Tab::Actions => "Actions",
            Tab::Text => "Text",
            Tab::Recent => "Recent Files",
        }
    }
}

/// Something kernway can do, by name (the Actions tab).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Action {
    Nav(Nav),
    Refactor(super::refactor_keys::Refactor),
    Edit(crate::editor::EditAct),
    SurroundWith,
    InsertLiveTemplate,
    Reformat,
    OpenFile,
    OpenFolder,
    Save,
    CloseTab,
    /// A module's command (its index in `App::module_commands`).
    Module(usize),
}

const MAC: bool = cfg!(target_os = "macos");

/// (name, shortcut, action), from the debugger's and the navigation tables.
fn actions() -> Vec<(String, String, Action)> {
    let k = |mac: &str, other: &str| if MAC { mac.to_string() } else { other.to_string() };
    let mut v: Vec<(String, String, Action)> = Nav::ALL.iter().map(|n| (n.label().to_string(), n.keys_text(), Action::Nav(*n))).collect();
    v.extend(super::refactor_keys::Refactor::ALL.iter().map(|r| {
        let (m, key) = r.key();
        (r.label().to_string(), crate::chrome::shortcut_text(m, key), Action::Refactor(*r))
    }));
    v.extend(crate::editor::EditAct::ALL.iter().map(|a| {
        let (m, key) = a.key();
        (a.label().to_string(), crate::chrome::shortcut_text(m, key), Action::Edit(*a))
    }));
    let (sm, sk) = super::templates_ui::surround_key();
    let (im, ik) = super::templates_ui::insert_key();
    v.push(("Surround With…".into(), crate::chrome::shortcut_text(sm, sk), Action::SurroundWith));
    v.push(("Insert Live Template…".into(), crate::chrome::shortcut_text(im, ik), Action::InsertLiveTemplate));
    v.extend([
        ("Reformat Code".into(), k("⌥⌘L", "Ctrl+Alt+L"), Action::Reformat),
        ("Open File…".into(), String::new(), Action::OpenFile),
        ("Open Folder…".into(), String::new(), Action::OpenFolder),
        ("Save".into(), k("⌘S", "Ctrl+S"), Action::Save),
        ("Close Tab".into(), k("⌘W", "Ctrl+F4"), Action::CloseTab),
    ]);
    v
}

impl App {
    /// Find Action's list: the core's actions, then the modules' commands.
    fn all_actions(&self) -> Vec<(String, String, Action)> {
        let mut v = actions();
        for (i, (_, c)) in self.module_commands().into_iter().enumerate() {
            let keys = c.keys.map(|(m, k)| crate::chrome::shortcut_text(m, k)).unwrap_or_default();
            v.push((c.label, keys, Action::Module(i)));
        }
        v
    }
}

/// A symbol from a language server.
#[derive(Clone, Debug)]
pub(super) struct Sym {
    pub name: String,
    pub kind: &'static str,
    pub container: String,
    pub path: PathBuf,
    pub line: usize,
    pub col: usize,
}

impl Sym {
    /// A type: what Go to Class lists.
    fn is_class(&self) -> bool {
        matches!(self.kind, "class" | "interface" | "enum" | "struct")
    }
}

#[derive(Clone, Debug)]
enum Item {
    /// A group's title in All (not selectable).
    Header(Tab),
    /// "… more" at the end of a group in All: opens its tab.
    More(Tab, usize),
    /// A file (relative path), its matched character indexes.
    File(String, Vec<usize>),
    Symbol(usize, Vec<usize>),
    Action(usize, Vec<usize>),
    /// A line of text (Text tab).
    Text(usize),
}

impl Item {
    fn selectable(&self) -> bool {
        !matches!(self, Item::Header(_))
    }
}

struct TextJob {
    cancel: Arc<AtomicBool>,
    rx: Receiver<Vec<Hit>>,
    progress: Arc<Progress>,
}

#[derive(Default)]
pub(super) struct Goto {
    pub open: bool,
    pub tab: Tab,
    pub text: String,
    sel: usize,
    focus: bool,
    /// The project's files (relative paths), and when they were listed.
    files: Arc<Vec<String>>,
    files_root: Option<PathBuf>,
    files_at: Option<Instant>,
    indexing: Option<Receiver<Vec<String>>>,
    /// The last `workspace/symbol` answers, and for which text.
    pub symbols: Vec<Sym>,
    pub symbols_for: String,
    pub symbols_asked: Option<(String, Instant)>,
    /// The Text tab: lines found, for which text, the search running.
    text_hits: Vec<Hit>,
    text_for: Option<String>,
    text_job: Option<TextJob>,
    items: Vec<Item>,
    items_for: Option<(Tab, String, usize, usize, usize)>,
    scroll_to_sel: bool,
    /// Shift taps for ⇧⇧.
    shift_taps: ShiftTaps,
}

/// ⇧⇧ as IntelliJ reads it: Shift pressed again soon after it was let go
/// (the gap between the taps counts, not how long each is held), nothing
/// else pressed meanwhile. Fed every input event in order, so two quick
/// taps in one frame count too.
#[derive(Default)]
pub(super) struct ShiftTaps {
    down: bool,
    /// Only Shift since it went down.
    clean: bool,
    /// This press came soon after a clean tap.
    second: bool,
    /// When the last clean tap was let go.
    released: Option<f64>,
}

/// The longest gap between the two taps (seconds).
const SHIFT_GAP: f64 = 0.5;

impl ShiftTaps {
    /// One input event at `now`; true when it ends a ⇧⇧.
    pub(super) fn feed(&mut self, e: &egui::Event, now: f64) -> bool {
        match e {
            egui::Event::ModifiersChanged(m) => {
                let others = m.command || m.mac_cmd || m.alt || m.ctrl;
                if m.shift && !self.down {
                    self.down = true;
                    self.clean = !others;
                    self.second = self.clean && self.released.is_some_and(|t| now - t <= SHIFT_GAP);
                } else if m.shift && others {
                    self.clean = false;
                } else if !m.shift && self.down {
                    self.down = false;
                    if self.clean && self.second {
                        *self = Self::default();
                        return true;
                    }
                    self.released = self.clean.then_some(now);
                }
                false
            }
            egui::Event::Key { .. } | egui::Event::Text(_) | egui::Event::PointerButton { .. } => {
                self.clean = false;
                self.second = false;
                self.released = None;
                false
            }
            _ => false,
        }
    }
}

/// How many of each kind All shows before "more".
const PER_GROUP: usize = 6;

/// LSP's SymbolKind, as IntelliJ names it.
fn kind_name(k: u64) -> &'static str {
    match k {
        1 => "file",
        2 => "module",
        3 => "namespace",
        4 => "package",
        5 => "class",
        6 => "method",
        7 => "property",
        8 => "field",
        9 => "constructor",
        10 => "enum",
        11 => "interface",
        12 => "function",
        13 => "variable",
        14 => "constant",
        22 => "enum member",
        23 => "struct",
        24 => "event",
        25 => "operator",
        26 => "type parameter",
        _ => "symbol",
    }
}

/// List the project's files (relative, `/`-separated), like Find in Files walks it.
fn index(root: &Path) -> Vec<String> {
    let mut b = ignore::WalkBuilder::new(root);
    b.hidden(true).git_ignore(true).git_global(false).require_git(false);
    b.filter_entry(crate::search::walked(&[root.to_path_buf()]));
    let mut v: Vec<String> = b
        .build()
        .flatten()
        .filter(|e| e.file_type().is_some_and(|t| t.is_file()))
        .filter_map(|e| e.path().strip_prefix(root).ok().map(|p| p.to_string_lossy().replace('\\', "/")))
        .take(300_000)
        .collect();
    v.sort();
    v
}

impl App {
    /// A finding / navigating action (keys, menus, Find Action, the toolbar).
    pub(super) fn nav_do(&mut self, n: Nav) {
        match n {
            Nav::SearchEverywhere => self.goto_open(Tab::All),
            Nav::Class => self.goto_open(Tab::Classes),
            Nav::File => self.goto_open(Tab::Files),
            Nav::Symbol => self.goto_open(Tab::Symbols),
            Nav::Action => self.goto_open(Tab::Actions),
            Nav::RecentFiles => self.goto_open(Tab::Recent),
            Nav::FileStructure => self.structure_open(),
            Nav::Line => {
                self.find.goto_open = true;
                self.find.goto_text.clear();
            }
            Nav::Find => self.find_open(false),
            Nav::Replace => self.find_open(true),
            Nav::FindNext | Nav::FindPrevious => {
                // No file open: step through the project search's results
                // (opening each at its line), or ask for one.
                if self.tabs.get(self.active).is_none() {
                    self.find_files_step(n == Nav::FindNext);
                } else if self.find.q.text.is_empty() {
                    self.find_open(false);
                } else {
                    self.find_step(n == Nav::FindNext);
                }
            }
            Nav::FindInFiles => self.find_files_open(false, None),
            Nav::ReplaceInFiles => self.find_files_open(true, None),
        }
    }

    /// Open the popup on `tab`.
    pub(super) fn goto_open(&mut self, tab: Tab) {
        let recent_len = self.recent.len();
        let g = &mut self.goto;
        // The same shortcut again: the next tab, as in IntelliJ.
        if g.open && g.tab == tab && tab != Tab::Recent {
            let i = TABS.iter().position(|t| *t == tab).unwrap_or(0);
            g.tab = TABS[(i + 1) % TABS.len()];
        } else {
            g.tab = tab;
        }
        g.open = true;
        g.focus = true;
        g.sel = 0;
        g.items_for = None;
        if tab == Tab::Recent {
            g.text.clear();
            // As in IntelliJ: the previous file is selected, so ⌘E Enter switches back.
            g.sel = usize::from(recent_len > 1);
        }
        self.goto_index();
    }

    /// (Re)list the project's files if the list is older than 10 s.
    fn goto_index(&mut self) {
        let Some(root) = self.project.as_ref().map(|p| p.root.clone()) else { return };
        let g = &mut self.goto;
        let fresh = g.files_root.as_ref() == Some(&root) && g.files_at.is_some_and(|t| t.elapsed() < Duration::from_secs(10));
        if fresh || g.indexing.is_some() {
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let ctx = self.ctx.clone();
        let r = root.clone();
        std::thread::spawn(move || {
            let _ = tx.send(index(&r));
            ctx.request_repaint();
        });
        g.indexing = Some(rx);
        g.files_root = Some(root);
    }

    /// ⇧⇧: Search Everywhere (see [`ShiftTaps`]).
    pub(super) fn goto_double_shift(&mut self, ctx: &egui::Context) {
        let (events, now) = ctx.input(|i| (i.events.clone(), i.time));
        let mut open = false;
        for e in &events {
            open |= self.goto.shift_taps.feed(e, now);
        }
        if open {
            self.goto_open(Tab::All);
        }
    }

    /// The Text tab: search the project's files for the text (debounced, on a worker).
    fn goto_text_search(&mut self) {
        if let Some(j) = &self.goto.text_job {
            let mut got = false;
            while let Ok(v) = j.rx.try_recv() {
                self.goto.text_hits.extend(v);
                got = true;
            }
            if got {
                self.goto.text_hits.sort_by(|a, b| (&a.path, a.line).cmp(&(&b.path, b.line)));
                self.goto.items_for = None;
            }
            if j.progress.done.load(Ordering::Relaxed) && j.rx.try_recv().is_err() {
                self.goto.text_job = None;
            } else {
                self.ctx.request_repaint_after(Duration::from_millis(60));
            }
        }
        let text = self.goto.text.trim().to_string();
        if self.goto.tab != Tab::Text || self.goto.text_for.as_deref() == Some(text.as_str()) {
            return;
        }
        if let Some(j) = self.goto.text_job.take() {
            j.cancel.store(true, Ordering::Relaxed);
        }
        self.goto.text_hits.clear();
        self.goto.text_for = Some(text.clone());
        self.goto.items_for = None;
        let Some(root) = self.project.as_ref().map(|p| p.root.clone()) else { return };
        if text.is_empty() {
            return;
        }
        let q = Query { text, ..Default::default() };
        let (tx, rx) = std::sync::mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(Progress::default());
        let open = self.tabs.iter().filter(|t| t.doc.dirty).filter_map(|t| Some((t.path.clone()?, t.doc.rope()?.to_string()))).collect();
        let (c, p, ctx) = (cancel.clone(), progress.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let _ = crate::search::search(&[root], &q, open, 200, c, p.clone(), tx);
            p.done.store(true, Ordering::Relaxed);
            ctx.request_repaint();
        });
        self.goto.text_job = Some(TextJob { cancel, rx, progress });
    }

    /// The results for the current tab and text (recomputed when they change).
    fn goto_items(&mut self) {
        let g = &self.goto;
        let key = (g.tab, g.text.clone(), g.files.len(), g.symbols.len(), g.text_hits.len());
        if g.items_for.as_ref() == Some(&key) {
            return;
        }
        let text = g.text.trim().to_string();
        let tab = g.tab;
        // Each kind ranked on its own: (score, item), best first.
        let rank = |mut v: Vec<(i64, Item)>| -> Vec<Item> {
            v.sort_by_key(|x| std::cmp::Reverse(x.0));
            v.into_iter().map(|x| x.1).collect()
        };
        let mut files = vec![];
        let (mut classes, mut symbols, mut acts) = (vec![], vec![], vec![]);
        if matches!(tab, Tab::All | Tab::Files) && !text.is_empty() {
            for f in g.files.iter() {
                if let Some((s, idx)) = crate::fuzzy::file(&text, f) {
                    files.push((s, Item::File(f.clone(), idx)));
                }
            }
        }
        if matches!(tab, Tab::All | Tab::Classes | Tab::Symbols) && !text.is_empty() {
            for (i, s) in g.symbols.iter().enumerate() {
                if let Some((sc, idx)) = crate::fuzzy::score(&text, &s.name) {
                    if s.is_class() {
                        classes.push((sc, Item::Symbol(i, idx)));
                    } else if tab != Tab::Classes {
                        symbols.push((sc, Item::Symbol(i, idx)));
                    }
                }
            }
            // Symbols lists the classes too (IntelliJ), after the others' best.
            if tab == Tab::Symbols {
                symbols.append(&mut classes);
            }
        }
        if matches!(tab, Tab::All | Tab::Actions) && (!text.is_empty() || tab == Tab::Actions) {
            for (i, (label, _, _)) in self.all_actions().iter().enumerate() {
                if let Some((sc, idx)) = crate::fuzzy::score(&text, label) {
                    acts.push((sc, Item::Action(i, idx)));
                }
            }
        }
        let mut items: Vec<Item> = vec![];
        match tab {
            Tab::All => {
                // Each group under its title, the first few, then "more".
                for (t, group) in [(Tab::Classes, rank(classes)), (Tab::Files, rank(files)), (Tab::Symbols, rank(symbols)), (Tab::Actions, rank(acts))] {
                    if group.is_empty() {
                        continue;
                    }
                    items.push(Item::Header(t));
                    let n = group.len();
                    items.extend(group.into_iter().take(PER_GROUP));
                    if n > PER_GROUP {
                        items.push(Item::More(t, n - PER_GROUP));
                    }
                }
            }
            Tab::Classes => items = rank(classes),
            Tab::Files => items = rank(files),
            Tab::Symbols => items = rank(symbols),
            Tab::Actions => items = rank(acts),
            Tab::Text => items = (0..g.text_hits.len()).map(Item::Text).collect(),
            Tab::Recent => {
                let root = self.project.as_ref().map(|p| p.root.clone());
                for p in &self.recent {
                    let rel = root.as_ref().and_then(|r| p.strip_prefix(r).ok()).unwrap_or(p).to_string_lossy().replace('\\', "/");
                    // Most recent first; the filter keeps the order.
                    if let Some((_, idx)) = crate::fuzzy::file(&text, &rel) {
                        items.push(Item::File(rel, idx));
                    }
                }
            }
        }
        items.truncate(300);
        self.goto.items = items;
        self.goto.items_for = Some(key);
        let n = self.goto.items.len();
        self.goto.sel = self.goto.sel.min(n.saturating_sub(1));
        self.goto_fix_sel(true);
    }

    /// Keep the selection off the group titles (moving `down` past them).
    fn goto_fix_sel(&mut self, down: bool) {
        let g = &mut self.goto;
        let n = g.items.len();
        while g.sel < n && !g.items[g.sel].selectable() {
            if down && g.sel + 1 < n {
                g.sel += 1;
            } else if !down && g.sel > 0 {
                g.sel -= 1;
            } else {
                // Nothing that way: the other way.
                if let Some(i) = g.items.iter().position(Item::selectable) {
                    g.sel = i;
                }
                break;
            }
        }
    }

    /// Ask the running language servers for symbols named like the text.
    fn goto_ask_symbols(&mut self) {
        let text = self.goto.text.trim().to_string();
        if text.is_empty() || !matches!(self.goto.tab, Tab::All | Tab::Classes | Tab::Symbols) {
            return;
        }
        if self.goto.symbols_asked.as_ref().is_some_and(|(t, _)| *t == text) {
            return;
        }
        // Wait until the typing rests a moment.
        match &self.goto.symbols_asked {
            Some((_, at)) if at.elapsed() < Duration::from_millis(200) => {
                self.ctx.request_repaint_after(Duration::from_millis(220));
                return;
            }
            _ => {}
        }
        self.goto.symbols_asked = Some((text.clone(), Instant::now()));
        self.nav_workspace_symbols(&text);
    }

    fn goto_rel(&self, rel: &str) -> PathBuf {
        self.project.as_ref().map(|p| p.root.join(rel)).unwrap_or_else(|| PathBuf::from(rel))
    }

    fn goto_run(&mut self, item: Item) {
        match item {
            Item::Header(t) | Item::More(t, _) => {
                self.goto.tab = t;
                self.goto.sel = 0;
                self.goto.focus = true;
                return;
            }
            _ => self.goto.open = false,
        }
        match item {
            Item::File(rel, _) => {
                let line = self.goto.text.rsplit_once(':').and_then(|(_, l)| l.trim().parse::<usize>().ok());
                let p = self.goto_rel(&rel);
                if let Some(i) = self.open_file(&p)
                    && let Some(l) = line
                {
                    self.tabs[i].ed.goto(l.saturating_sub(1), 0);
                }
            }
            Item::Symbol(i, _) => {
                if let Some(s) = self.goto.symbols.get(i).cloned()
                    && let Some(t) = self.open_file(&s.path)
                {
                    self.tabs[t].ed.goto(s.line, s.col);
                }
            }
            Item::Text(i) => {
                if let Some(h) = self.goto.text_hits.get(i).cloned()
                    && let Some(t) = self.open_file(&h.path)
                {
                    self.tabs[t].ed.goto(h.line, h.col);
                }
            }
            Item::Action(i, _) => {
                let Some((_, _, a)) = self.all_actions().get(i).cloned() else { return };
                self.goto_action(a);
            }
            Item::Header(_) | Item::More(..) => {}
        }
    }

    pub(super) fn goto_action(&mut self, a: Action) {
        match a {
            Action::Nav(n) => self.nav_do(n),
            Action::Refactor(r) => self.refactor_do(r),
            Action::Edit(a) => self.edit_action(a),
            Action::SurroundWith => self.templates_popup(crate::templates::Kind::Surround),
            Action::InsertLiveTemplate => self.templates_popup(crate::templates::Kind::Live),
            Action::Reformat => self.reformat_active(),
            Action::OpenFile => {
                if let Some(p) = rfd::FileDialog::new().pick_file() {
                    self.open_file(&p);
                }
            }
            Action::OpenFolder => {
                if let Some(p) = rfd::FileDialog::new().pick_folder() {
                    self.open_project(p);
                }
            }
            Action::Save => self.save(false),
            Action::CloseTab => self.close_tab(self.active),
            Action::Module(i) => {
                if let Some((m, c)) = self.module_commands().into_iter().nth(i) {
                    self.run_module_command(m, &c);
                }
            }
        }
    }

    pub(super) fn goto_window(&mut self, ctx: &egui::Context) {
        if let Some(rx) = &self.goto.indexing
            && let Ok(v) = rx.try_recv()
        {
            self.goto.files = Arc::new(v);
            self.goto.files_at = Some(Instant::now());
            self.goto.indexing = None;
        }
        if !self.goto.open {
            if let Some(j) = self.goto.text_job.take() {
                j.cancel.store(true, Ordering::Relaxed);
            }
            return;
        }
        self.goto_ask_symbols();
        self.goto_text_search();
        self.goto_items();
        let pal = palette();
        let screen = ctx.content_rect();
        let w = (screen.width() * 0.6).clamp(520.0, 800.0);
        let mut run: Option<Item> = None;
        let mut close = false;
        let (up, down, enter, esc, tab_key) = ctx.input_mut(|i| {
            (i.consume_key(Modifiers::NONE, Key::ArrowUp), i.consume_key(Modifiers::NONE, Key::ArrowDown), i.consume_key(Modifiers::NONE, Key::Enter), i.consume_key(Modifiers::NONE, Key::Escape), i.consume_key(Modifiers::NONE, Key::Tab))
        });
        let n = self.goto.items.len();
        if down && self.goto.sel + 1 < n {
            self.goto.sel += 1;
            self.goto_fix_sel(true);
            self.goto.scroll_to_sel = true;
        }
        if up && self.goto.sel > 0 {
            self.goto.sel -= 1;
            self.goto_fix_sel(false);
            self.goto.scroll_to_sel = true;
        }
        if enter && let Some(it) = self.goto.items.get(self.goto.sel).cloned() {
            run = Some(it);
        }
        close |= esc;
        let root = self.project.as_ref().map(|p| p.root.clone());
        let indexing = self.goto.indexing.is_some() || self.goto.text_job.is_some();
        let mod_icons: Vec<Option<crate::chrome::Icon>> = self.module_commands().iter().map(|(_, c)| c.icon).collect();
        let acts = self.all_actions();
        let shortcut = |t: Tab| -> String {
            match t {
                Tab::All => Nav::SearchEverywhere.keys_text(),
                Tab::Classes => Nav::Class.keys_text(),
                Tab::Files => Nav::File.keys_text(),
                Tab::Symbols => Nav::Symbol.keys_text(),
                Tab::Actions => Nav::Action.keys_text(),
                Tab::Text | Tab::Recent => String::new(),
            }
        };
        let resp = egui::Area::new(egui::Id::unique("goto-popup")).order(egui::Order::Foreground).fixed_pos(egui::pos2(screen.center().x - w / 2.0, screen.top() + 70.0)).show(ctx, |ui| {
            egui::Frame::popup(ui.style()).inner_margin(egui::Margin::same(8)).show(ui, |ui| {
                ui.set_width(w);
                let g = &mut self.goto;
                ui.horizontal(|ui| {
                    if g.tab == Tab::Recent {
                        ui.label(RichText::new("Recent Files").strong());
                    } else {
                        for t in TABS {
                            let k = shortcut(t);
                            let r = ui.selectable_label(g.tab == t, t.label());
                            let r = if k.is_empty() { r } else { r.on_hover_text(format!("{}  {k}", t.label())) };
                            if r.clicked() {
                                g.tab = t;
                                g.sel = 0;
                                g.focus = true;
                            }
                        }
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if indexing {
                            ui.spinner();
                        }
                    });
                });
                let hint = match g.tab {
                    Tab::Recent => "Filter the recent files",
                    Tab::Actions => "Type an action (Debug, Reformat Code, Find in Files…)",
                    Tab::Classes => "Type a class, interface, enum or struct name",
                    Tab::Symbols => "Type a class, function or variable name",
                    Tab::Text => "Type the text to find in the project's files",
                    Tab::Files => "Type a file name — OrdCtl finds OrderController.java; Order.java:12 goes to line 12",
                    Tab::All => "Type a class, file, symbol or action",
                };
                let r = ui.add(egui::TextEdit::singleline(&mut g.text).desired_width(w).hint_text(hint).id_salt("goto-text"));
                if g.focus {
                    // The previous text, selected: typing replaces it (IntelliJ).
                    r.request_focus();
                    if let Some(mut st) = egui::TextEdit::load_state(ui.ctx(), r.id) {
                        let n = g.text.chars().count();
                        st.cursor.set_char_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(n))));
                        st.store(ui.ctx(), r.id);
                    }
                    g.focus = false;
                }
                if r.changed() {
                    g.sel = 0;
                }
                ui.add_space(4.0);
                let row_h = 22.0;
                let font = egui::FontId::proportional(13.0);
                let mut scroll = egui::ScrollArea::vertical().max_height(440.0).auto_shrink([false, true]);
                if g.scroll_to_sel {
                    g.scroll_to_sel = false;
                    scroll = scroll.vertical_scroll_offset((g.sel as f32 * (row_h + ui.spacing().item_spacing.y) - 200.0).max(0.0));
                }
                scroll.show_rows(ui, row_h, g.items.len(), |ui, range| {
                    for i in range {
                        let it = &g.items[i];
                        let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, row_h), egui::Sense::click());
                        if let Item::Header(t) = it {
                            // A group's title, with its tab's shortcut (IntelliJ).
                            ui.painter().text(egui::pos2(rect.min.x + 4.0, rect.center().y), egui::Align2::LEFT_CENTER, t.label(), egui::FontId::proportional(11.5), pal.muted);
                            let k = shortcut(*t);
                            ui.painter().text(egui::pos2(rect.max.x - 6.0, rect.center().y), egui::Align2::RIGHT_CENTER, k, egui::FontId::proportional(11.0), pal.muted);
                            ui.painter().line_segment([egui::pos2(rect.min.x, rect.min.y + 1.0), egui::pos2(rect.max.x, rect.min.y + 1.0)], egui::Stroke::new(1.0, pal.gutter_border));
                            resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Heading, true, t.label()));
                            continue;
                        }
                        if i == g.sel {
                            ui.painter().rect_filled(rect, 3.0, pal.selection);
                        } else if resp.hovered() {
                            ui.painter().rect_filled(rect, 3.0, pal.current_line);
                        }
                        // What the row shows: (name, its matched indexes, detail on the right, badge name).
                        let (name, idx, detail, badge): (String, Vec<usize>, String, String) = match it {
                            Item::File(rel, idx) => {
                                let at = rel.rfind('/').map(|k| k + 1).unwrap_or(0);
                                let off = rel[..at].chars().count();
                                (rel[at..].to_string(), idx.iter().filter(|&&k| k >= off).map(|k| k - off).collect(), rel[..at].trim_end_matches('/').to_string(), rel[at..].to_string())
                            }
                            Item::Symbol(k, idx) => {
                                let s = &g.symbols[*k];
                                let rel = root.as_ref().and_then(|r| s.path.strip_prefix(r).ok()).unwrap_or(&s.path).display().to_string();
                                let detail = if s.container.is_empty() { format!("{rel}:{}", s.line + 1) } else { format!("{} · {rel}:{}", s.container, s.line + 1) };
                                (s.name.clone(), idx.clone(), format!("{} — {detail}", s.kind), s.path.display().to_string())
                            }
                            Item::Action(k, idx) => (acts[*k].0.clone(), idx.clone(), acts[*k].1.clone(), String::new()),
                            Item::Text(k) => {
                                let h = &g.text_hits[*k];
                                let rel = root.as_ref().and_then(|r| h.path.strip_prefix(r).ok()).unwrap_or(&h.path).display().to_string();
                                let t = h.text.trim_start();
                                let shift = h.text.chars().count() - t.chars().count();
                                let idx = h.ranges.iter().flat_map(|&(a, b)| a.saturating_sub(shift)..b.saturating_sub(shift)).collect();
                                (t.to_string(), idx, format!("{rel}:{}", h.line + 1), h.path.display().to_string())
                            }
                            Item::More(_, n) => (format!("… {n} more"), vec![], String::new(), String::new()),
                            Item::Header(_) => unreachable!(),
                        };
                        let x0 = rect.min.x + 6.0;
                        let icon = egui::Rect::from_center_size(egui::pos2(x0 + 8.0, rect.center().y), egui::vec2(14.0, 14.0));
                        match it {
                            // A debugger action: its own icon; finding: the magnifier; others: none (IntelliJ).
                            Item::Action(k, _) => match acts[*k].2 {
                                Action::Nav(_) => crate::chrome::paint(ui.painter(), icon, crate::chrome::Icon::Search, pal.muted),
                                Action::Module(m) => {
                                    if let Some(ic) = mod_icons.get(m).copied().flatten() {
                                        crate::chrome::paint(ui.painter(), icon, ic, pal.muted);
                                    }
                                }
                                _ => {}
                            },
                            Item::More(..) => {}
                            _ => crate::chrome::file_badge(ui.painter(), icon, &badge),
                        }
                        let mut job = egui::text::LayoutJob::default();
                        let color = if matches!(it, Item::More(..)) { pal.accent } else { ui.visuals().text_color() };
                        let normal = egui::TextFormat { font_id: font.clone(), color, ..Default::default() };
                        let hit = egui::TextFormat { font_id: font.clone(), color: pal.accent, underline: egui::Stroke::new(1.0, pal.accent), ..Default::default() };
                        for (k, c) in name.chars().enumerate() {
                            job.append(&c.to_string(), 0.0, if idx.contains(&k) { hit.clone() } else { normal.clone() });
                        }
                        // The detail (path:line) is measured, at most 45% of the row; a
                        // longer one loses its start, keeping the file name and line
                        // (`…/gateway/GatewayController.java:18`). The name gets the rest:
                        // the two never overlap.
                        let dfont = egui::FontId::proportional(12.0);
                        let measure = |t: &str| ui.painter().layout_no_wrap(t.to_string(), dfont.clone(), pal.muted).size().x;
                        let max_d = w * 0.45;
                        let mut shown = detail.clone();
                        if measure(&shown) > max_d {
                            let cs: Vec<char> = detail.chars().collect();
                            let mut k = 0;
                            while k < cs.len() && measure(&format!("…{}", cs[k..].iter().collect::<String>())) > max_d {
                                k += 1;
                            }
                            shown = format!("…{}", cs[k..].iter().collect::<String>());
                        }
                        let detail_w = if shown.is_empty() { 0.0 } else { measure(&shown) };
                        job.wrap = egui::text::TextWrapping { max_width: (w - detail_w - 52.0).max(40.0), max_rows: 1, break_anywhere: true, overflow_character: Some('…') };
                        let code = matches!(it, Item::Symbol(..) | Item::Text(_));
                        if code {
                            crate::bidi::mark(&mut job, crate::bidi::Reads::Code);
                        }
                        let g1 = ui.painter().layout_job(job);
                        ui.painter().galley(egui::pos2(x0 + 22.0, rect.center().y - g1.size().y / 2.0), g1, ui.visuals().text_color());
                        // Clear of the list's scroll bar (it floats over the rows' right edge).
                        let mut job = egui::text::LayoutJob::simple_singleline(shown, dfont.clone(), pal.muted);
                        if code {
                            crate::bidi::mark(&mut job, crate::bidi::Reads::Code);
                        }
                        let g2 = ui.painter().layout_job(job);
                        ui.painter().galley(egui::pos2(rect.max.x - 14.0 - g2.size().x, rect.center().y - g2.size().y / 2.0), g2, pal.muted);
                        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ListItem, true, format!("{name} {detail}")));
                        if resp.clicked() {
                            run = Some(it.clone());
                        }
                    }
                });
                if g.items.is_empty() {
                    let why = if g.text.trim().is_empty() && !matches!(g.tab, Tab::Recent | Tab::Actions) {
                        "Type to search"
                    } else if matches!(g.tab, Tab::Symbols | Tab::Classes) && g.symbols.is_empty() {
                        "No symbols yet — the language server of the project's files answers once it has started"
                    } else if g.tab == Tab::Text && g.text_job.is_some() {
                        "Searching…"
                    } else {
                        "Nothing found"
                    };
                    ui.label(RichText::new(why).color(pal.muted));
                }
                ui.label(RichText::new("↑↓ select · Enter open · Tab next tab · Esc close").small().color(pal.muted));
            });
        });
        // A click outside closes it.
        if ctx.input(|i| i.pointer.any_pressed()) && !resp.response.contains_pointer() && run.is_none() {
            close = true;
        }
        if tab_key && self.goto.tab != Tab::Recent {
            let t = self.goto.tab;
            self.goto_open(t);
        }
        if let Some(it) = run {
            self.goto_run(it);
        } else if close {
            self.goto.open = false;
        }
    }

    /// A server's `workspace/symbol` answer (SymbolInformation or WorkspaceSymbol).
    pub(super) fn goto_symbols_answer(&mut self, text: &str, r: Result<serde_json::Value, String>) {
        let Ok(v) = r else { return };
        if self.goto.symbols_asked.as_ref().is_none_or(|(t, _)| t != text) {
            return; // an older question
        }
        if self.goto.symbols_for != text {
            self.goto.symbols.clear();
            self.goto.symbols_for = text.to_string();
        }
        for s in v.as_array().into_iter().flatten() {
            let Some(path) = s["location"]["uri"].as_str().and_then(crate::lsp::path_of) else { continue };
            let start = &s["location"]["range"]["start"];
            let sym = Sym {
                name: s["name"].as_str().unwrap_or("").to_string(),
                kind: kind_name(s["kind"].as_u64().unwrap_or(0)),
                container: s["containerName"].as_str().unwrap_or("").to_string(),
                path,
                line: start["line"].as_u64().unwrap_or(0) as usize,
                col: start["character"].as_u64().unwrap_or(0) as usize,
            };
            // Several servers may know the same symbol.
            if !self.goto.symbols.iter().any(|x| x.name == sym.name && x.path == sym.path && x.line == sym.line) {
                self.goto.symbols.push(sym);
            }
        }
        self.goto.items_for = None;
    }

    /// Remember the active tab's file among the recent ones (⌘E).
    pub(super) fn goto_track_recent(&mut self) {
        let Some(p) = self.tabs.get(self.active).and_then(|t| t.path.clone()) else { return };
        if self.recent.first() == Some(&p) {
            return;
        }
        self.recent.retain(|x| *x != p);
        self.recent.insert(0, p);
        self.recent.truncate(50);
    }

    /// What the popup lists (for the tests): "name detail"; group titles as "# Classes".
    pub fn goto_items_for_test(&self) -> (bool, Vec<String>) {
        let root = self.project.as_ref().map(|p| p.root.clone());
        let rel = |p: &Path| root.as_ref().and_then(|r| p.strip_prefix(r).ok()).unwrap_or(p).display().to_string();
        let acts = self.all_actions();
        let v = self
            .goto
            .items
            .iter()
            .map(|it| match it {
                Item::Header(t) => format!("# {}", t.label()),
                Item::More(t, n) => format!("… {n} more {}", t.label()),
                Item::File(r, _) => r.clone(),
                Item::Symbol(k, _) => {
                    let s = &self.goto.symbols[*k];
                    format!("{} {}", s.name, rel(&s.path))
                }
                Item::Action(k, _) => acts[*k].0.clone(),
                Item::Text(k) => {
                    let h = &self.goto.text_hits[*k];
                    format!("{}:{} {}", rel(&h.path), h.line + 1, h.text.trim())
                }
            })
            .collect();
        (self.goto.open, v)
    }

    /// The popup's tab (for the tests).
    pub fn goto_tab_for_test(&self) -> String {
        format!("{:?}", self.goto.tab)
    }
}

#[cfg(test)]
mod shift_tests {
    use super::*;

    fn m(shift: bool, cmd: bool) -> egui::Event {
        egui::Event::ModifiersChanged(egui::Modifiers { shift, command: cmd, mac_cmd: cmd, ..Default::default() })
    }

    /// Feed (event, time) in order; at which of them ⇧⇧ fired.
    fn run(seq: &[(egui::Event, f64)]) -> Vec<usize> {
        let mut t = ShiftTaps::default();
        seq.iter().enumerate().filter_map(|(i, (e, now))| t.feed(e, *now).then_some(i)).collect()
    }

    /// Purpose: ⇧⇧ opens Search Everywhere as in IntelliJ — the gap
    /// between the taps counts, not how long each is held; anything else
    /// pressed in between, or a slow second tap, does not.
    /// Input: taps held 0.4 s with a 0.2 s gap (release to release 0.6 s:
    /// what the old check refused); both taps in one frame; Shift, A,
    /// Shift; ⌘⇧ then Shift; a second tap 0.8 s after the first.
    /// Expected: fired at the second release in the first two; not in the
    /// others.
    #[test]
    fn double_shift_is_read_as_intellij_does() {
        assert_eq!(run(&[(m(true, false), 0.0), (m(false, false), 0.4), (m(true, false), 0.6), (m(false, false), 1.0)]), [3]);
        assert_eq!(run(&[(m(true, false), 5.0), (m(false, false), 5.0), (m(true, false), 5.0), (m(false, false), 5.0)]), [3]);
        let a = egui::Event::Text("A".into());
        assert!(run(&[(m(true, false), 0.0), (m(false, false), 0.1), (a, 0.15), (m(true, false), 0.2), (m(false, false), 0.3)]).is_empty());
        assert!(run(&[(m(true, true), 0.0), (m(false, false), 0.1), (m(true, false), 0.2), (m(false, false), 0.3)]).is_empty());
        assert!(run(&[(m(true, false), 0.0), (m(false, false), 0.1), (m(true, false), 0.9), (m(false, false), 1.0)]).is_empty());
    }
}
