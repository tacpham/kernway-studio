//! Find in Files (⇧⌘F / Ctrl+Shift+F) and Replace in Files (⇧⌘R /
//! Ctrl+Shift+R), laid out like IntelliJ's: the query with Match Case (⌥C),
//! Words (⌥W) and Regex (⌥X), the scope (the project, a folder) and a file
//! mask; results come as you type, the selected one previewed below. Enter
//! or a double-click opens it. Replace All asks first, then changes open
//! files in the editor (undo works) and the others on disk, recorded in
//! Local History. The engine is `crate::search`.

use super::App;
use crate::dialog::{self, Outcome, Role, Size};
use crate::search::{self, Hit, Progress, Query};
use crate::theme::palette;
use eframe::egui::{self, Key, Modifiers, RichText};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// More than this many lines: the search stops ("refine the query").
const MAX_LINES: usize = 2000;

/// The preview: the file's name, then (line, text, is the matched line).
type Preview = (String, Vec<(usize, String, bool)>);

struct Running {
    cancel: Arc<AtomicBool>,
    progress: Arc<Progress>,
    rx: Receiver<Vec<Hit>>,
    error: Receiver<String>,
}

#[derive(Default)]
pub(super) struct FindFiles {
    pub open: bool,
    pub replace: bool,
    pub q: Query,
    pub with: String,
    /// A folder to search instead of the whole project.
    pub dir: Option<PathBuf>,
    pub use_mask: bool,
    hits: Vec<Hit>,
    sel: usize,
    running: Option<Running>,
    /// What the results are for (query, folder, mask), and since when it changed.
    shown: Option<(Query, Option<PathBuf>)>,
    changed: Option<Instant>,
    error: Option<String>,
    focus: bool,
    /// "Replace N occurrences in M files?" waiting for an answer.
    confirm: Option<(usize, usize)>,
    scroll_to_sel: bool,
    /// The person chose a result (click, ↑/↓): it stays chosen as more
    /// results arrive. Until then the first one is, as the list is sorted.
    picked: bool,
}

impl FindFiles {
    fn effective(&self) -> Query {
        let mut q = self.q.clone();
        q.names = true;
        if !self.use_mask {
            q.mask.clear();
        }
        q
    }

    fn files(&self) -> usize {
        let mut n = 0;
        let mut last: Option<&Path> = None;
        for h in &self.hits {
            if last != Some(h.path.as_path()) {
                n += 1;
                last = Some(&h.path);
            }
        }
        n
    }
}

impl App {
    /// Open Find in Files (`replace`: Replace in Files), with the selected
    /// text as the query, in `dir` if given (a folder of the Project tree).
    pub(super) fn find_files_open(&mut self, replace: bool, dir: Option<PathBuf>) {
        let f = &mut self.find_files;
        f.open = true;
        f.replace = replace;
        f.focus = true;
        f.confirm = None;
        if dir.is_some() {
            f.dir = dir;
        }
        if let Some(t) = self.tabs.get(self.active)
            && let Some((a, b)) = t.ed.selection().filter(|(a, b)| a.0 == b.0 && a.1 != b.1)
        {
            self.find_files.q.text = t.doc.line(a.0).chars().skip(a.1).take(b.1 - a.1).collect();
        }
        self.find_files.changed = Some(Instant::now() - Duration::from_secs(1));
    }

    /// The text of edited open files, searched instead of the disk.
    fn open_texts(&self) -> std::collections::HashMap<PathBuf, String> {
        self.tabs.iter().filter(|t| t.doc.dirty).filter_map(|t| Some((t.path.clone()?, t.doc.rope()?.to_string()))).collect()
    }

    fn find_files_start(&mut self) {
        let q = self.find_files.effective();
        let dir = self.find_files.dir.clone();
        if let Some(r) = self.find_files.running.take() {
            r.cancel.store(true, Ordering::Relaxed);
        }
        self.find_files.hits.clear();
        self.find_files.sel = 0;
        self.find_files.picked = false;
        self.find_files.error = None;
        self.find_files.shown = Some((q.clone(), dir.clone()));
        let Some(root) = dir.or_else(|| self.project.as_ref().map(|p| p.root.clone())) else { return };
        if q.text.is_empty() {
            return;
        }
        if let Err(e) = q.compile() {
            self.find_files.error = Some(e);
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let (etx, erx) = std::sync::mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(Progress::default());
        let open = self.open_texts();
        let (c, p, ctx) = (cancel.clone(), progress.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            if let Err(e) = search::search(&[root], &q, open, MAX_LINES, c, p, tx) {
                let _ = etx.send(e);
            }
            ctx.request_repaint();
        });
        self.find_files.running = Some(Running { cancel, progress, rx, error: erx });
    }

    /// New results from the worker, kept sorted by file then line.
    fn find_files_poll(&mut self) {
        let Some(r) = &self.find_files.running else { return };
        let mut got = false;
        while let Ok(v) = r.rx.try_recv() {
            self.find_files.hits.extend(v);
            got = true;
        }
        if let Ok(e) = r.error.try_recv() {
            self.find_files.error = Some(e);
        }
        if got {
            self.find_files.sel = sort_hits(&mut self.find_files.hits, self.find_files.sel, self.find_files.picked);
        }
        if r.progress.done.load(Ordering::Relaxed) && !got {
            // Drained after the end: nothing more will come.
            if r.rx.try_recv().is_err() {
                self.find_files.running = None;
            }
        } else {
            self.ctx.request_repaint_after(Duration::from_millis(50));
        }
    }

    fn rel(&self, p: &Path) -> String {
        self.project.as_ref().and_then(|pr| p.strip_prefix(&pr.root).ok()).unwrap_or(p).display().to_string()
    }

    /// Find Next / Previous with no file open: the next / previous result of
    /// the project search, opened at its match. No results yet: Find in Files.
    pub(super) fn find_files_step(&mut self, forward: bool) {
        let n = self.find_files.hits.len();
        if n == 0 {
            self.find_files_open(false, None);
            return;
        }
        let s = self.find_files.sel;
        self.find_files.sel = if forward { (s + 1) % n } else { (s + n - 1) % n };
        self.find_files_go();
    }

    /// Open the selected result at its match.
    fn find_files_go(&mut self) {
        let Some(h) = self.find_files.hits.get(self.find_files.sel).cloned() else { return };
        if let Some(i) = self.open_file(&h.path) {
            self.tabs[i].ed.goto(h.line, h.col);
            self.tabs[i].ed.request_focus = true;
            self.active = i;
        }
        self.find_files.open = false;
        if let Some(r) = self.find_files.running.take() {
            r.cancel.store(true, Ordering::Relaxed);
        }
    }

    /// Replace every match in every file with results.
    fn find_files_replace_all(&mut self) -> (usize, usize) {
        let q = self.find_files.effective();
        let with = self.find_files.with.clone();
        let mut files: Vec<PathBuf> = self.find_files.hits.iter().map(|h| h.path.clone()).collect();
        files.dedup();
        self.replace_in_files(&q, &with, &files, false)
    }

    /// Search `root` now (MCP): the hits, sorted.
    pub(super) fn find_in_files_now(&self, root: &Path, q: &Query, max: usize) -> Result<Vec<Hit>, String> {
        let (tx, rx) = std::sync::mpsc::channel();
        search::search(&[root.to_path_buf()], q, self.open_texts(), max, Arc::new(AtomicBool::new(false)), Arc::new(Progress::default()), tx)?;
        let mut v: Vec<Hit> = rx.iter().flatten().collect();
        v.sort_by(|a, b| (&a.path, a.line).cmp(&(&b.path, b.line)));
        v.truncate(max);
        Ok(v)
    }

    /// Replace `q` with `with` in `files`: open files in the editor (undo
    /// works), the others on disk (Local History). (occurrences, files changed).
    /// `agent`: an agent asked (MCP): its decision in Local History, and open
    /// files are saved too (what the user had typed is saved first, as theirs).
    pub(super) fn replace_in_files(&mut self, q: &Query, with: &str, files: &[PathBuf], agent: bool) -> (usize, usize) {
        let (mut count, mut changed) = (0, 0);
        let what = format!("\u{201c}{}\u{201d} → \u{201c}{with}\u{201d}", q.text);
        let label = if agent { format!("Agent (MCP): replace_in_files {what}") } else { format!("Replace in Files: {what}") };
        if agent {
            self.history_mcp_edit();
        }
        for path in files {
            let tab = self.tabs.iter().position(|t| t.path.as_deref() == Some(path.as_path()) && t.doc.rope().is_some());
            match tab {
                Some(i) => {
                    if agent {
                        self.save_tabs("before an agent's edit", |k| k == i);
                    }
                    let t = &mut self.tabs[i];
                    let old = t.doc.rope().map(|r| r.to_string()).unwrap_or_default();
                    let Ok((new, n)) = search::replace_all(&old, q, with) else { continue };
                    if n == 0 || new == old {
                        continue;
                    }
                    // Only the part that changed, so undo and the caret behave.
                    let (oc, nc): (Vec<char>, Vec<char>) = (old.chars().collect(), new.chars().collect());
                    let pre = oc.iter().zip(&nc).take_while(|(a, b)| a == b).count();
                    let suf = oc[pre..].iter().rev().zip(nc[pre..].iter().rev()).take_while(|(a, b)| a == b).count();
                    let mid: String = nc[pre..nc.len() - suf].iter().collect();
                    t.doc.remove(pre, oc.len() - suf);
                    t.doc.insert(pre, &mid);
                    count += n;
                    changed += 1;
                    if agent {
                        self.history_label(path, label.clone());
                        self.save_tabs("agent", |k| k == i);
                    }
                }
                None => {
                    let Ok(old) = std::fs::read_to_string(path) else { continue };
                    let Ok((new, n)) = search::replace_all(&old, q, with) else { continue };
                    if n == 0 || new == old {
                        continue;
                    }
                    self.history_before(path);
                    if std::fs::write(path, &new).is_ok() {
                        self.history_after(path, &label);
                        count += n;
                        changed += 1;
                    }
                }
            }
        }
        self.status = format!("Replaced {count} occurrence{} in {changed} file{}", if count == 1 { "" } else { "s" }, if changed == 1 { "" } else { "s" });
        (count, changed)
    }

    pub(super) fn find_files_window(&mut self, ctx: &egui::Context) {
        if !self.find_files.open {
            return;
        }
        self.find_files_poll();
        // Search again once the query has rested 150 ms.
        let now = (self.find_files.effective(), self.find_files.dir.clone());
        if self.find_files.shown.as_ref() != Some(&now) {
            match self.find_files.changed {
                Some(t) if t.elapsed() >= Duration::from_millis(150) => {
                    self.find_files.changed = None;
                    self.find_files_start();
                }
                Some(_) => ctx.request_repaint_after(Duration::from_millis(60)),
                None => self.find_files.changed = Some(Instant::now()),
            }
        }
        if let Some((n, files)) = self.find_files.confirm {
            let out = dialog::show(ctx, "replace-in-files-confirm", "Replace All", Size::Small, &[("Cancel", Role::Normal), ("Replace", Role::Primary)], &[true, true], |_| {}, |ui| {
                ui.label(format!("Replace {n} occurrence{} in {files} file{} with \u{201c}{}\u{201d}?", if n == 1 { "" } else { "s" }, if files == 1 { "" } else { "s" }, self.find_files.with));
                ui.add_space(4.0);
                ui.label(RichText::new("Open files change in the editor (Undo works); the others are written now and kept in Local History.").color(palette().muted));
            });
            match out {
                Outcome::Clicked(1) => {
                    self.find_files.confirm = None;
                    self.find_files_replace_all();
                    self.find_files.shown = None; // search again: what is left
                }
                Outcome::Clicked(_) | Outcome::Closed => self.find_files.confirm = None,
                Outcome::None => {}
            }
            return;
        }
        let title = if self.find_files.replace { "Replace in Files" } else { "Find in Files" };
        let buttons: &[(&str, Role)] = if self.find_files.replace { &[("Open", Role::Normal), ("Replace All", Role::Primary)] } else { &[("Open in Editor", Role::Primary)] };
        let any = !self.find_files.hits.is_empty();
        let enabled = [any, any && self.find_files.running.is_none()];
        let mut go = false;
        let mut pick_dir = false;
        let root = self.project.as_ref().map(|p| p.root.clone());
        let preview = self.find_files_preview();
        let rels: Vec<String> = self.find_files.hits.iter().map(|h| if h.name { self.rel(&h.path) } else { format!("{}:{}", self.rel(&h.path), h.line + 1) }).collect();
        let f = &mut self.find_files;
        let out = dialog::show(ctx, "find-in-files", title, Size::Tall, buttons, &enabled[..buttons.len()], |_| {}, |ui| {
            let pal = palette();
            // Keys of the options and the list (IntelliJ's).
            let (cc, ww, xx, up, down, enter) = ui.input_mut(|i| {
                (i.consume_key(Modifiers::ALT, Key::C), i.consume_key(Modifiers::ALT, Key::W), i.consume_key(Modifiers::ALT, Key::X), i.consume_key(Modifiers::NONE, Key::ArrowUp), i.consume_key(Modifiers::NONE, Key::ArrowDown), i.consume_key(Modifiers::NONE, Key::Enter))
            });
            f.q.case ^= cc;
            f.q.words ^= ww;
            f.q.regex ^= xx;
            if down && f.sel + 1 < f.hits.len() {
                f.sel += 1;
                f.scroll_to_sel = true;
                f.picked = true;
            }
            if up && f.sel > 0 {
                f.sel -= 1;
                f.scroll_to_sel = true;
                f.picked = true;
            }
            go |= enter && !f.hits.is_empty();
            // The toggles from the right, the query filling what they leave (no
            // guessed widths: a larger font must not push the row out).
            let row_h = ui.spacing().interact_size.y.max(22.0);
            ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), row_h), egui::Layout::right_to_left(egui::Align::Center), |ui| {
                for (on, label, tip) in [(&mut f.q.regex, ".*", "Regex  ⌥X"), (&mut f.q.words, "W", "Words  ⌥W"), (&mut f.q.case, "Cc", "Match Case  ⌥C")] {
                    let b = ui.add(egui::Button::selectable(*on, RichText::new(label).monospace()).min_size(egui::vec2(30.0, 22.0))).on_hover_text(tip);
                    if b.clicked() {
                        *on = !*on;
                    }
                }
                let r = ui.add_sized([ui.available_width(), row_h], egui::TextEdit::singleline(&mut f.q.text).hint_text("Text to find").font(egui::TextStyle::Monospace).id_salt("find-files-query"));
                if f.focus {
                    // As in IntelliJ: the previous query, selected, so typing replaces it.
                    r.request_focus();
                    if let Some(mut st) = egui::TextEdit::load_state(ui.ctx(), r.id) {
                        let n = f.q.text.chars().count();
                        st.cursor.set_char_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(n))));
                        st.store(ui.ctx(), r.id);
                    }
                    f.focus = false;
                }
            });
            if f.replace {
                ui.add(egui::TextEdit::singleline(&mut f.with).desired_width(ui.available_width()).hint_text(if f.q.regex { "Replace with ($1 = the first group)" } else { "Replace with" }).font(egui::TextStyle::Monospace).id_salt("find-files-with"));
            }
            ui.horizontal(|ui| {
                if ui.selectable_label(f.dir.is_none(), "In Project").clicked() {
                    f.dir = None;
                }
                let dir_label = match &f.dir {
                    Some(d) => format!("Directory: {}", root.as_ref().and_then(|r| d.strip_prefix(r).ok()).map(|p| p.display().to_string()).filter(|s| !s.is_empty()).unwrap_or_else(|| d.display().to_string())),
                    None => "Directory…".into(),
                };
                if ui.selectable_label(f.dir.is_some(), dir_label).clicked() {
                    pick_dir = true;
                }
                ui.separator();
                ui.checkbox(&mut f.use_mask, "File mask");
                ui.add_enabled(f.use_mask, egui::TextEdit::singleline(&mut f.q.mask).desired_width(160.0).hint_text("*.java, *.kt, !*Test.java").id_salt("find-files-mask"));
            });
            // Where the search is.
            let files = f.files();
            let status = if let Some(e) = &f.error {
                RichText::new(e).color(pal.danger)
            } else if f.q.text.is_empty() {
                RichText::new("Type the text to find").color(pal.muted)
            } else if let Some(r) = &f.running {
                RichText::new(format!("Searching… {} matches in {files} files ({} files read)", f.hits.len(), r.progress.files.load(Ordering::Relaxed))).color(pal.muted)
            } else if f.hits.len() >= MAX_LINES {
                RichText::new(format!("{MAX_LINES}+ lines in {files}+ files — refine the search")).color(pal.attention)
            } else {
                // Files found by their name are counted apart from lines.
                let named = f.hits.iter().filter(|h| h.name).count();
                let lines = f.hits.len() - named;
                let by_name = if named == 0 { String::new() } else { format!(" ({named} by name)") };
                RichText::new(format!("{lines} line{} in {files} file{}{by_name}", if lines == 1 { "" } else { "s" }, if files == 1 { "" } else { "s" })).color(pal.muted)
            };
            ui.label(status);
            ui.separator();
            // The results, then the preview.
            let list_h = (ui.available_height() * 0.55).max(120.0);
            let row_h = 20.0;
            let mut scroll = egui::ScrollArea::vertical().id_salt("find-files-list").max_height(list_h).auto_shrink([false, false]);
            if f.scroll_to_sel {
                f.scroll_to_sel = false;
                scroll = scroll.vertical_scroll_offset((f.sel as f32 * (row_h + ui.spacing().item_spacing.y) - list_h / 2.0).max(0.0));
            }
            let mono = egui::FontId::monospace(12.5);
            scroll.show_rows(ui, row_h, f.hits.len(), |ui, range| {
                for i in range {
                    let h = &f.hits[i];
                    let w = ui.available_width();
                    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, row_h), egui::Sense::click());
                    if i == f.sel {
                        ui.painter().rect_filled(rect, 3.0, pal.selection);
                    } else if resp.hovered() {
                        ui.painter().rect_filled(rect, 3.0, pal.current_line);
                    }
                    let where_ = &rels[i];
                    // Which file, on the right — its name and line, whole (the
                    // whole path in the tooltip and over the preview) — and the
                    // line's text in what is left: never one over the other.
                    let place = where_galley(ui, where_, (w * 0.3).max(80.0), pal.muted, ui.visuals().text_color());
                    let where_w = place.size().x;
                    let mut job = egui::text::LayoutJob::default();
                    let text = h.text.trim_start();
                    let shift = h.text.chars().count() - text.chars().count();
                    let chars: Vec<char> = text.chars().collect();
                    let mut at = 0;
                    let normal = egui::TextFormat { font_id: mono.clone(), color: ui.visuals().text_color(), ..Default::default() };
                    let hit = egui::TextFormat { font_id: mono.clone(), color: ui.visuals().text_color(), background: pal.accent.gamma_multiply(0.35), ..Default::default() };
                    for &(a, b) in &h.ranges {
                        let (a, b) = (a.saturating_sub(shift).min(chars.len()), b.saturating_sub(shift).min(chars.len()));
                        if a < at {
                            continue;
                        }
                        job.append(&chars[at..a].iter().collect::<String>(), 0.0, normal.clone());
                        job.append(&chars[a..b].iter().collect::<String>(), 0.0, hit.clone());
                        at = b;
                    }
                    job.append(&chars[at..].iter().collect::<String>(), 0.0, normal.clone());
                    job.wrap = egui::text::TextWrapping { max_width: w - where_w - 24.0, max_rows: 1, break_anywhere: true, overflow_character: Some('…') };
                    let galley = ui.painter().layout_job(job);
                    ui.painter().galley(egui::pos2(rect.min.x + 6.0, rect.center().y - galley.size().y / 2.0), galley, ui.visuals().text_color());
                    ui.painter().galley(egui::pos2(rect.max.x - 6.0 - where_w, rect.center().y - place.size().y / 2.0), place, pal.muted);
                    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ListItem, true, format!("{} {where_}", h.text.trim())));
                    let resp = resp.on_hover_text(where_);
                    if resp.clicked() {
                        f.sel = i;
                        f.picked = true;
                    }
                    if resp.double_clicked() {
                        f.sel = i;
                        f.picked = true;
                        go = true;
                    }
                }
            });
            ui.separator();
            if let Some((name, lines)) = &preview {
                ui.label(RichText::new(name).small().color(pal.muted));
                egui::ScrollArea::vertical().id_salt("find-files-preview").auto_shrink([false, false]).show(ui, |ui| {
                    for (n, text, here) in lines {
                        let t = RichText::new(format!("{:>5}  {text}", n + 1)).monospace();
                        let t = if *here { t.background_color(pal.current_line).color(ui.visuals().strong_text_color()) } else { t.color(ui.visuals().text_color()) };
                        ui.label(t);
                    }
                });
            }
        });
        if pick_dir && let Some(d) = rfd::FileDialog::new().set_directory(self.find_files.dir.clone().or(root).unwrap_or_default()).pick_folder() {
            self.find_files.dir = Some(d);
        }
        match out {
            Outcome::Clicked(0) => go = true,
            Outcome::Clicked(1) => {
                let mut files: Vec<&PathBuf> = self.find_files.hits.iter().map(|h| &h.path).collect();
                files.dedup();
                let n = self.find_files.hits.iter().filter(|h| !h.name).map(|h| h.ranges.len()).sum();
                self.find_files.confirm = Some((n, files.len()));
            }
            Outcome::Closed => {
                self.find_files.open = false;
                if let Some(r) = self.find_files.running.take() {
                    r.cancel.store(true, Ordering::Relaxed);
                }
            }
            _ => {}
        }
        if go {
            self.find_files_go();
        }
    }

    /// The selected result's file around its line: (name, [(line, text, is the line)]).
    fn find_files_preview(&self) -> Option<Preview> {
        let h = self.find_files.hits.get(self.find_files.sel)?;
        let text = match self.tabs.iter().find(|t| t.path.as_deref() == Some(h.path.as_path())).and_then(|t| t.doc.rope()) {
            Some(r) => r.to_string(),
            None => std::fs::read_to_string(&h.path).ok()?,
        };
        let from = h.line.saturating_sub(6);
        let lines = text.lines().enumerate().skip(from).take(13).map(|(n, l)| (n, l.chars().take(300).collect(), n == h.line)).collect();
        Some((self.rel(&h.path), lines))
    }

    /// Results as the tests and MCP see them: "relative/path:line text".
    pub fn find_files_results_for_test(&self) -> (bool, Vec<String>) {
        (self.find_files.running.is_some(), self.find_files.hits.iter().map(|h| format!("{}:{} {}", self.rel(&h.path), h.line + 1, h.text.trim())).collect())
    }
}

/// Sort results by file then line; return the selected one's new index:
/// the result the person `picked` where it went, else the first.
fn sort_hits(hits: &mut [Hit], sel: usize, picked: bool) -> usize {
    let was = hits.get(sel).map(|h| (h.path.clone(), h.line));
    hits.sort_by(|a, b| (&a.path, a.line).cmp(&(&b.path, b.line)));
    match was {
        Some(s) if picked => hits.iter().position(|h| (&h.path, h.line) == (&s.0, s.1)).unwrap_or(0),
        _ => 0,
    }
}

/// A result's place, short, laid out to fit `max` px: the file's name and
/// line in `strong` — always whole, it is what tells results apart — after
/// its folder's own name in `muted` when that fits too (as IntelliJ: the
/// whole path is in the tooltip and over the preview, not on every row).
fn where_galley(ui: &egui::Ui, place: &str, max: f32, muted: egui::Color32, strong: egui::Color32) -> std::sync::Arc<egui::Galley> {
    let seps = ['/', '\\'];
    let cut = place.rfind(seps).map_or(0, |i| i + 1);
    let (dir, name) = place.split_at(cut);
    let parent = dir.trim_end_matches(seps);
    let parent = &parent[parent.rfind(seps).map_or(0, |i| i + 1)..];
    let font = egui::FontId::proportional(12.0);
    let lay = |dir: &str| {
        let mut job = egui::text::LayoutJob::default();
        job.append(dir, 0.0, egui::TextFormat { font_id: font.clone(), color: muted, ..Default::default() });
        job.append(name, 0.0, egui::TextFormat { font_id: font.clone(), color: strong, ..Default::default() });
        ui.painter().layout_job(job)
    };
    if parent.is_empty() {
        return lay("");
    }
    let more = if parent.len() + 1 < dir.len() { "…/" } else { "" };
    let with = lay(&format!("{more}{parent}/"));
    if with.size().x <= max { with } else { lay("") }
}

#[cfg(test)]
mod where_tests {
    use super::where_galley;
    use eframe::egui;

    /// Purpose: each result says which file it is in, briefly: the file's
    /// name and line, whole, after its folder's name when that fits — never
    /// the whole path, which took half the row and cut the line's text.
    #[test]
    fn a_result_names_its_file_whole() {
        let ctx = egui::Context::default();
        let mut out = Vec::new();
        let mut done = ctx.run_ui(Default::default(), |ui| {
            let place = r"HAS-6330\code-change\cis-hu-network-cis\files\hub_cis-lib\src\main\java\com\hsntech\hub\managed\bean\care\WorkflowAdmin.java:437";
            for max in [400.0, 60.0] {
                let g = where_galley(ui, place, max, egui::Color32::GRAY, egui::Color32::WHITE);
                out.push(g.text().to_string());
            }
            out.push(where_galley(ui, "src/a.rs:3", 400.0, egui::Color32::GRAY, egui::Color32::WHITE).text().to_string());
            out.push(where_galley(ui, "a.rs:3", 400.0, egui::Color32::GRAY, egui::Color32::WHITE).text().to_string());
        });
        done.textures_delta.clear();
        assert_eq!(out[0], "…/care/WorkflowAdmin.java:437", "the folder's name, not the whole path");
        assert_eq!(out[1], "WorkflowAdmin.java:437", "no room: the name and line alone, whole");
        assert_eq!(out[2], "src/a.rs:3");
        assert_eq!(out[3], "a.rs:3");
    }
}

#[cfg(test)]
mod order_tests {
    use super::sort_hits;
    use crate::search::Hit;

    fn hit(p: &str, line: usize) -> Hit {
        Hit { path: p.into(), line, text: String::new(), ranges: vec![], col: 0, name: false }
    }

    /// Purpose: the preview shows the result at the top of the list until the
    /// person chooses another — results found out of order (a README before a
    /// Java file) no longer leave it on one far down the list.
    #[test]
    fn the_first_result_is_shown_until_one_is_picked() {
        let mut hits = vec![hit("u/README.md", 1)];
        hits.extend([hit("a/W.java", 3), hit("a/W.java", 1)]);
        assert_eq!(sort_hits(&mut hits, 0, false), 0, "not picked: the first");
        assert_eq!(hits[0].path.to_str(), Some("a/W.java"));
        let mut hits = vec![hit("u/README.md", 1), hit("a/W.java", 3)];
        assert_eq!(sort_hits(&mut hits, 0, true), 1, "picked: it stays chosen where it went");
    }
}
