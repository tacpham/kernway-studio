//! The navigator tree shared by the left tool windows (Database, Remote Hosts,
//! HTTP…), so they all look and behave the same:
//!
//! ```text
//! [icon] Title                         Import  { }  +     ← header
//! [ Filter…                                         ]     ← filter
//! ▾ 📁 ABC  (2)                                           ← folder: click opens / closes,
//!      ● web-1  prod  deploy@10.0.0.5      [▢] [📁]          drop an item on it to move it
//!      ● db-1   prod  …                                   ← item: hover shows its buttons,
//! ▸ 📁 DEF  (3)                                              right-click its menu, drag it
//! ```
//!
//! Each window keeps its own model; these are only the drawing pieces and
//! the "name?" dialog (new folder, rename…). Modules outside this crate use
//! them too (their own tool windows), so every navigator looks the same.

use crate::chrome::{self, Icon};
use crate::dialog::{self, Outcome, Role, Size};
use crate::icons::{self, Glyph};
use crate::theme::palette;
use eframe::egui::{self, Color32, RichText};
use std::any::Any;
use std::sync::Arc;

/// The folder colour (as in the Project and Database trees).
pub(crate) const FOLDER: Color32 = Color32::from_rgb(0xC9, 0xA2, 0x27);

/// A picture: one of kernway's painted icons, a glyph, a file's logo, or a dot.
#[derive(Clone)]
pub enum Pic {
    Icon(Icon, Color32),
    Glyph(Glyph, Color32),
    /// A file's logo / badge, by its name.
    File(String),
    /// A status dot.
    Dot(Color32),
    None,
}

impl Pic {
    fn paint(&self, ui: &egui::Ui, r: egui::Rect) {
        match self {
            Pic::Icon(i, c) => chrome::paint(ui.painter(), r, *i, *c),
            Pic::Glyph(g, c) => icons::image(*g, *c, r.width()).paint_at(ui, r),
            Pic::File(name) => chrome::file_badge(ui.painter(), r, name),
            Pic::Dot(c) => {
                ui.painter().circle_filled(r.center(), 3.5, *c);
            }
            Pic::None => {}
        }
    }
}

/// What a navigator's Hide / Collapse / Expand asked this frame. The shell
/// owns the layout (modules cannot), so the header leaves the click here and
/// the shell applies it once the window is drawn.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HeaderClick {
    Hide,
    Expand,
    Collapse,
}

fn click_id() -> egui::Id {
    egui::Id::unique("nav-header-click")
}

fn maximized_id() -> egui::Id {
    egui::Id::unique("nav-header-maximized")
}

/// The shell: is the navigator about to be drawn expanded (Expand disabled)?
pub fn set_maximized(ctx: &egui::Context, on: bool) {
    ctx.data_mut(|d| d.insert_temp(maximized_id(), on));
}

/// The shell: what the navigator's header asked (taken: once).
pub fn take_click(ctx: &egui::Context) -> Option<HeaderClick> {
    ctx.data_mut(|d| {
        let c = d.get_temp::<HeaderClick>(click_id());
        d.remove::<HeaderClick>(click_id());
        c
    })
}

/// The header: icon, title, and the buttons at the right (added right to
/// left) — after Hide, Collapse and Expand, the same as in every tool window.
pub fn header(ui: &mut egui::Ui, pic: Pic, title: &str, buttons: impl FnOnce(&mut egui::Ui)) {
    let maximized = ui.ctx().data(|d| d.get_temp::<bool>(maximized_id())).unwrap_or(false);
    ui.horizontal(|ui| {
        let (r, _) = ui.allocate_exact_size(egui::vec2(16.0, 16.0), egui::Sense::hover());
        pic.paint(ui, r);
        ui.label(RichText::new(title).strong());
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let mut click = None;
            if crate::chrome::icon_button(ui, Icon::Hide, "Hide", true).clicked() {
                click = Some(HeaderClick::Hide);
            }
            let tip = if maximized { "Collapse: back to its place, at its default size" } else { "Collapse: back to its default size" };
            if crate::chrome::icon_button(ui, Icon::Restore, tip, true).clicked() {
                click = Some(HeaderClick::Collapse);
            }
            if crate::chrome::icon_button(ui, Icon::Maximize, "Expand: fill the whole window (Collapse puts it back)", !maximized).clicked() {
                click = Some(HeaderClick::Expand);
            }
            if let Some(c) = click {
                ui.ctx().data_mut(|d| d.insert_temp(click_id(), c));
            }
            buttons(ui);
        });
    });
}

/// The filter field; returns the lower-case needle.
pub fn filter(ui: &mut egui::Ui, text: &mut String, hint: &str) -> String {
    ui.add(egui::TextEdit::singleline(text).hint_text(hint).desired_width(f32::INFINITY));
    ui.add_space(4.0);
    text.trim().to_lowercase()
}

/// One tree line.
pub struct Row {
    depth: usize,
    open: Option<bool>,
    pic: Pic,
    text: egui::WidgetText,
    tags: Vec<Tag>,
    selected: bool,
    drag: bool,
}

/// Something after a line's name: small text, or a drawn mark (status dot,
/// warning) — marks are icons, never font characters.
enum Tag {
    Text(RichText),
    Icon(Icon, Color32, String),
}

/// What a line answered: the label's response (click, double-click, drag,
/// context menu; its text is the accessible name) and the whole line.
pub struct Line {
    pub resp: egui::Response,
    /// The line across the navigator's width (for hover buttons and drops).
    pub band: egui::Rect,
}

impl Row {
    pub fn new(depth: usize, text: impl Into<egui::WidgetText>) -> Row {
        Row { depth, open: None, pic: Pic::None, text: text.into(), tags: vec![], selected: false, drag: false }
    }

    /// A folder line: chevron, folder icon (open / closed), bold name and count.
    pub fn folder(depth: usize, name: &str, count: usize, open: bool) -> Row {
        Row::new(depth, RichText::new(format!("{name}  ({count})")).strong()).open(open).pic(Pic::Glyph(if open { Glyph::FolderOpen } else { Glyph::Folder }, FOLDER))
    }

    /// It opens (a chevron): open or closed.
    pub fn open(mut self, open: bool) -> Row {
        self.open = Some(open);
        self
    }

    pub fn pic(mut self, pic: Pic) -> Row {
        self.pic = pic;
        self
    }

    /// Small text after the name (environment, address, type…).
    pub fn tag(mut self, t: impl Into<RichText>) -> Row {
        self.tags.push(Tag::Text(t.into()));
        self
    }

    /// A small drawn mark after the name; `tip` shows on hover (and names it).
    pub fn tag_icon(mut self, icon: Icon, color: Color32, tip: &str) -> Row {
        self.tags.push(Tag::Icon(icon, color, tip.to_string()));
        self
    }

    pub fn selected(mut self, s: bool) -> Row {
        self.selected = s;
        self
    }

    /// It can be dragged (onto a folder).
    pub fn draggable(mut self) -> Row {
        self.drag = true;
        self
    }

    pub fn show(self, ui: &mut egui::Ui) -> Line {
        let row = ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            ui.add_space(self.depth as f32 * 14.0);
            let (r, _) = ui.allocate_exact_size(egui::vec2(12.0, 16.0), egui::Sense::hover());
            if let Some(o) = self.open {
                chrome::paint(ui.painter(), egui::Rect::from_center_size(r.center(), egui::vec2(10.0, 10.0)), if o { Icon::ChevronDown } else { Icon::ChevronRight }, palette().muted);
            }
            if !matches!(self.pic, Pic::None) {
                let (r, _) = ui.allocate_exact_size(egui::vec2(14.0, 16.0), egui::Sense::hover());
                self.pic.paint(ui, egui::Rect::from_center_size(r.center(), egui::vec2(14.0, 14.0)));
            }
            let sense = if self.drag { egui::Sense::click_and_drag() } else { egui::Sense::click() };
            let resp = ui.add(egui::Button::selectable(self.selected, self.text).sense(sense));
            for t in self.tags {
                match t {
                    Tag::Text(t) => {
                        ui.label(t.small());
                    }
                    Tag::Icon(i, c, tip) => {
                        let r = chrome::icon(ui, i, c, 11.0, &tip);
                        if !tip.is_empty() {
                            r.on_hover_text(tip);
                        }
                    }
                }
            }
            resp
        });
        let line = row.response.rect;
        let clip = ui.clip_rect();
        Line { resp: row.inner, band: egui::Rect::from_min_max(egui::pos2(clip.min.x, line.min.y), egui::pos2(clip.max.x, line.max.y)) }
    }
}

/// The buttons at the right end of a line, shown while the pointer is on the
/// line (or it is selected). Returns the one clicked.
pub fn actions(ui: &mut egui::Ui, line: &Line, selected: bool, buttons: &[(Pic, &str)]) -> Option<usize> {
    // By the pointer's position: a tooltip over the line must not hide them.
    let hovered = ui.input(|i| i.pointer.hover_pos()).is_some_and(|p| line.band.contains(p));
    if !(hovered || selected) || buttons.is_empty() {
        return None;
    }
    let pal = palette();
    // Clear of the scrollbar and of the panel's resize handle.
    let right = line.band.max.x - 18.0;
    let w = 22.0;
    let all = egui::Rect::from_min_max(egui::pos2(right - w * buttons.len() as f32 - 2.0 * (buttons.len() - 1) as f32, line.band.min.y), egui::pos2(right, line.band.max.y));
    ui.painter().rect_filled(all.expand(2.0), 3.0, if selected { pal.selection } else { pal.panel });
    let mut hit = None;
    for (n, (pic, tip)) in buttons.iter().enumerate() {
        let r = egui::Rect::from_min_size(egui::pos2(all.min.x + n as f32 * (w + 2.0), all.min.y), egui::vec2(w, all.height()));
        let resp = ui.interact(r, ui.scope_id().with(("nav-action", line.band.min.y as i32, n)), egui::Sense::click());
        if resp.hovered() {
            ui.painter().rect_filled(r, 4.0, if pal.dark { pal.current_line } else { Color32::from_rgb(0xEB, 0xEC, 0xF0) });
        }
        pic.paint(ui, egui::Rect::from_center_size(r.center(), egui::vec2(14.0, 14.0)));
        let resp = resp.on_hover_text(*tip);
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, *tip));
        if resp.clicked() {
            hit = Some(n);
        }
    }
    hit
}

/// Start dragging `payload` when the line's label is dragged.
pub(crate) fn drag_source<T: Any + Send + Sync>(line: &Line, payload: impl FnOnce() -> T) {
    if line.resp.drag_started() {
        line.resp.dnd_set_drag_payload(payload());
    }
}

/// The line as a drop target: outlined while something of type `T` is over
/// it; the payload when it is released on it.
pub(crate) fn drop_target<T: Any + Send + Sync>(ui: &mut egui::Ui, line: &Line, salt: impl std::hash::Hash + std::fmt::Debug) -> Option<Arc<T>> {
    let zone = ui.interact(line.band, ui.scope_id().with(("nav-drop", salt)), egui::Sense::hover());
    if zone.dnd_hover_payload::<T>().is_some() {
        ui.painter().rect_stroke(line.band, 3.0, egui::Stroke::new(1.5, palette().accent), egui::StrokeKind::Inside);
    }
    zone.dnd_release_payload::<T>()
}

/// A menu item with a picture (icons, glyphs).
pub(crate) fn item(ui: &mut egui::Ui, pic: Pic, text: &str) -> bool {
    item_enabled(ui, pic, text, true)
}

pub(crate) fn item_enabled(ui: &mut egui::Ui, pic: Pic, text: &str, enabled: bool) -> bool {
    let resp = ui.add_enabled(enabled, egui::Button::new(format!("      {text}")).frame(false));
    let r = egui::Rect::from_min_size(resp.rect.min + egui::vec2(2.0, (resp.rect.height() - 14.0) / 2.0), egui::vec2(14.0, 14.0));
    pic.paint(ui, r);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::MenuItem, enabled, text));
    resp.clicked()
}

/// [`plain`] in a colour (a red "Delete").
pub(crate) fn plain_colored(ui: &mut egui::Ui, text: &str, color: egui::Color32) -> bool {
    let r = ui.add(egui::Button::new(egui::RichText::new(format!("      {text}")).color(color)).frame(false));
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::MenuItem, true, text));
    let c = r.clicked();
    if c {
        ui.close();
    }
    c
}

/// A menu item with no icon, its text in line with the icon items' text;
/// closes the menu when clicked.
pub(crate) fn plain(ui: &mut egui::Ui, text: impl AsRef<str>) -> bool {
    let text = text.as_ref();
    let r = ui.add(egui::Button::new(format!("      {text}")).frame(false));
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::MenuItem, true, text));
    let c = r.clicked();
    if c {
        ui.close();
    }
    c
}

/// "Move to Folder ▸": the other folders, "(no folder)", and "New Folder…".
/// `to(Some(folder))` moves (an empty name: out of its folder),
/// `to(None)` asks for a new folder.
pub(crate) fn move_menu(ui: &mut egui::Ui, folders: &[String], current: &str, mut to: impl FnMut(Option<String>)) {
    crate::chrome::submenu_row(ui, crate::chrome::Lead::Gap, "Move to Folder", |ui| {
        for f in folders.iter().filter(|f| *f != current) {
            if plain(ui, f.as_str()) {
                to(Some(f.clone()));
            }
        }
        if !current.is_empty() && plain(ui, "(no folder)") {
            to(Some(String::new()));
        }
        ui.separator();
        if plain(ui, "New Folder…") {
            to(None);
        }
    });
}

/// A "name?" question (new folder, rename…) about `K`.
pub(crate) struct Ask<K> {
    pub what: K,
    pub title: String,
    pub prompt: String,
    pub text: String,
    /// Not shown yet: the text starts selected (typing replaces it).
    fresh: bool,
}

impl<K> Ask<K> {
    pub fn new(what: K, title: &str, prompt: &str, text: &str) -> Ask<K> {
        Ask { what, title: title.into(), prompt: prompt.into(), text: text.into(), fresh: true }
    }
}

/// Show `ask`; the answer (trimmed, not empty) once OK / Enter is pressed.
pub(crate) fn ask_dialog<K>(ctx: &egui::Context, id: &str, ask: &mut Option<Ask<K>>) -> Option<(K, String)> {
    let q = ask.as_mut()?;
    let ok = !q.text.trim().is_empty();
    let out = dialog::show(ctx, id, &q.title.clone(), Size::Small, &[("Cancel", Role::Normal), ("OK", Role::Primary)], &[true, ok], |_| {}, |ui| {
        ui.label(q.prompt.as_str());
        let mut out = egui::TextEdit::singleline(&mut q.text).desired_width(f32::INFINITY).show(ui);
        out.response.request_focus();
        if q.fresh {
            q.fresh = false;
            let all = egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(q.text.chars().count()));
            out.state.cursor.set_char_range(Some(all));
            out.state.store(ui.ctx(), out.response.id);
        }
    });
    let enter = ok && ctx.input(|i| i.key_pressed(egui::Key::Enter));
    match out {
        Outcome::Clicked(1) => {}
        Outcome::None if enter => {}
        Outcome::None => return None,
        _ => {
            *ask = None;
            return None;
        }
    }
    let q = ask.take()?;
    Some((q.what, q.text.trim().to_string()))
}

/// The sorted, distinct non-empty folder names.
pub(crate) fn folders<'a>(names: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut v: Vec<String> = names.filter(|f| !f.is_empty()).map(str::to_string).collect();
    v.sort_by_key(|f| f.to_lowercase());
    v.dedup();
    v
}

/// A yes / no question (delete…) about `K`.
pub(crate) struct Confirm<K> {
    pub what: K,
    pub title: String,
    pub message: String,
    pub detail: String,
    pub button: String,
}

impl<K> Confirm<K> {
    pub fn new(what: K, title: &str, message: impl Into<String>, detail: impl Into<String>, button: &str) -> Confirm<K> {
        Confirm { what, title: title.into(), message: message.into(), detail: detail.into(), button: button.into() }
    }
}

/// Show `c`; its subject once confirmed.
pub(crate) fn confirm_dialog<K>(ctx: &egui::Context, id: &str, c: &mut Option<Confirm<K>>) -> Option<K> {
    let q = c.as_ref()?;
    let pal = palette();
    let out = dialog::show(ctx, id, &q.title.clone(), Size::Small, &[("Cancel", Role::Normal), (q.button.as_str(), Role::Primary)], &[true, true], |_| {}, |ui| {
        ui.label(q.message.as_str());
        if !q.detail.is_empty() {
            ui.label(RichText::new(q.detail.as_str()).monospace().color(pal.muted));
        }
    });
    match out {
        Outcome::Clicked(1) => c.take().map(|q| q.what),
        Outcome::None => None,
        _ => {
            *c = None;
            None
        }
    }
}
