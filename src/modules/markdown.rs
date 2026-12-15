//! The Markdown editor, as in IntelliJ: the source and its preview side by
//! side (the default), or either alone — chosen at the top right of the
//! editor and remembered per file. The preview follows the text as it is
//! typed and scrolls to the block the caret is in; links open in the
//! browser, code blocks are coloured like the editor colours that language.
//!
//! A module ([`crate::module::Module`]): it takes Markdown tabs through the
//! `editor_chrome` hook and remembers each file's view in the workspace.

use crate::module::{Command, ContextAt, EditorChrome, Host, McpReply, McpTool, Menu, Module, Risk, TabId};
use serde_json::{Value as J, json};
use crate::chrome::{self, Icon};
use crate::highlight::{self, Lang};
use crate::markdown::{self, Block, Inline, Kind};
use crate::theme::palette;
use eframe::egui::{self, Color32, RichText};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, serde::Serialize, serde::Deserialize)]
pub enum MdMode {
    Editor,
    #[default]
    Split,
    Preview,
}

/// The Markdown module.
#[derive(Default)]
pub struct Markdown {
    modes: HashMap<PathBuf, MdMode>,
    /// The parsed text, per file, with its text version.
    cache: HashMap<PathBuf, (u64, Arc<Vec<Block>>)>,
    /// The caret line the preview last followed (per file).
    followed: HashMap<PathBuf, usize>,
    /// The active tab is a Markdown file (seen every frame): the View menu's
    /// three views are greyed out otherwise (they used to do nothing).
    md_active: bool,
}

/// A fence's language (`rust`, `sh`, `js`…) as a highlighter.
fn fence_lang(l: &str) -> Lang {
    let ext = match l.to_ascii_lowercase().as_str() {
        "rust" | "rs" => "rs",
        "java" => "java",
        "kotlin" | "kt" => "kt",
        "csharp" | "cs" | "c#" => "cs",
        "go" | "golang" => "go",
        "swift" => "swift",
        "c" | "cpp" | "c++" | "h" | "objc" => "c",
        "js" | "javascript" | "jsx" => "js",
        "ts" | "typescript" | "tsx" => "ts",
        "py" | "python" => "py",
        "sh" | "bash" | "shell" | "zsh" | "console" | "powershell" | "ps1" => "sh",
        "json" => "json",
        "toml" => "toml",
        "yaml" | "yml" => "yaml",
        "xml" | "html" => "xml",
        "sql" => "sql",
        "dockerfile" | "docker" => "dockerfile",
        "css" | "scss" => "css",
        "http" => "http",
        "md" | "markdown" => "md",
        _ => "",
    };
    if ext == "dockerfile" {
        return Lang::Dockerfile;
    }
    Lang::from_path(std::path::Path::new(&format!("x.{ext}")))
}

impl Markdown {
    fn mode(&self, path: &Path) -> MdMode {
        self.modes.get(path).copied().unwrap_or_default()
    }

    /// The parsed text of a tab (parsed again only when the text changed).
    fn blocks(&mut self, tab: TabId, host: &dyn Host) -> Arc<Vec<Block>> {
        let (Some(path), Some(version)) = (host.tab_path(tab), host.tab_version(tab)) else { return Arc::default() };
        if let Some((v, b)) = self.cache.get(&path)
            && *v == version
        {
            return b.clone();
        }
        let b = Arc::new(markdown::parse(&host.tab_text(tab).unwrap_or_default()));
        self.cache.insert(path, (version, b.clone()));
        b
    }

    /// The three views at the top right (IntelliJ's Editor / Editor and Preview / Preview).
    fn toolbar(&mut self, ui: &mut egui::Ui, path: &Path) {
        let now = self.mode(path);
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                for (m, label, tip) in [(MdMode::Preview, "Preview", "Show the preview only"), (MdMode::Split, "Editor and Preview", "The text and its preview side by side"), (MdMode::Editor, "Editor", "Show the text only")] {
                    if ui.add(egui::Button::selectable(now == m, RichText::new(label).small())).on_hover_text(tip).clicked() {
                        self.modes.insert(path.to_path_buf(), m);
                    }
                }
            });
        });
    }

    /// The preview of a tab, filling `ui`.
    fn preview(&mut self, ui: &mut egui::Ui, tab: TabId, host: &dyn Host) {
        let blocks = self.blocks(tab, host);
        let path = host.tab_path(tab).unwrap_or_default();
        let caret = host.tab_caret(tab).map(|c| c.0).unwrap_or(0);
        // Follow the caret: when it moved to another line, show its block.
        let follow = self.followed.get(&path) != Some(&caret);
        self.followed.insert(path.clone(), caret);
        let target = blocks.iter().rposition(|b| b.line <= caret);
        let pal = palette();
        egui::Frame::new().fill(pal.editor_bg).inner_margin(egui::Margin::symmetric(18, 12)).show(ui, |ui| {
            egui::ScrollArea::vertical().id_salt(("md-preview", &path)).auto_shrink([false, false]).show(ui, |ui| {
                for (k, b) in blocks.iter().enumerate() {
                    let r = ui.scope(|ui| block(ui, b, 0)).response;
                    if follow && Some(k) == target {
                        ui.scroll_to_rect(r.rect, Some(egui::Align::TOP));
                    }
                    ui.add_space(8.0);
                }
                if blocks.is_empty() {
                    ui.label(RichText::new("Nothing to preview yet").color(pal.muted));
                }
            });
        });
    }
}

impl Module for Markdown {
    fn id(&self) -> &'static str {
        "markdown"
    }

    fn description(&self) -> &'static str {
        "Markdown editor: the text and its live preview side by side, or either alone, per file"
    }

    fn mcp_tools(&self) -> Vec<McpTool> {
        let obj = |props: J, req: &[&str]| json!({ "type": "object", "properties": props, "required": req });
        vec![
            McpTool {
                name: "markdown_state",
                group: "markdown",
                risk: Risk::Read,
                screen: false,
                description: "The Markdown editor: each .md file's view (Editor / Split = text and preview / Preview) and, for the active .md tab, its preview as text blocks (headings with #, lists as \"- (n items)\", code as ```lang).",
                params: obj(json!({}), &[]),
            },
            McpTool {
                name: "markdown_set_view",
                group: "markdown",
                risk: Risk::Edit,
                screen: true,
                description: "Show a .md file as text only (Editor), text and preview side by side (Split) or the preview only (Preview). path: the file (default: the active tab).",
                params: obj(json!({ "view": { "type": "string", "enum": ["Editor", "Split", "Preview"] }, "path": { "type": "string" } }), &["view"]),
            },
        ]
    }

    fn mcp_call(&mut self, tool: &str, a: &J, host: &mut dyn Host) -> Option<McpReply> {
        match tool {
            "markdown_state" => {
                let views: serde_json::Map<String, J> = self.modes.iter().map(|(p, m)| (p.display().to_string(), json!(format!("{m:?}")))).collect();
                let active = host.active_tab().filter(|t| host.tab_lang(*t) == Some(Lang::Markdown)).and_then(|_| self.probe("preview", &J::Null, host));
                Some(McpReply::Done(Ok(json!({ "views": views, "default_view": format!("{:?}", MdMode::default()), "active": active }))))
            }
            "markdown_set_view" => {
                let m = match serde_json::from_value::<MdMode>(a["view"].clone()) {
                    Ok(m) => m,
                    Err(_) => return Some(McpReply::Done(Err("view must be Editor, Split or Preview".into()))),
                };
                let path = match a["path"].as_str() {
                    Some(p) => {
                        let p = Path::new(p);
                        if p.is_absolute() { p.to_path_buf() } else { host.project_root().unwrap_or_default().join(p) }
                    }
                    None => match host.active_tab().filter(|t| host.tab_lang(*t) == Some(Lang::Markdown)).and_then(|t| host.tab_path(t)) {
                        Some(p) => p,
                        None => return Some(McpReply::Done(Err("the active tab is not a Markdown file — pass path".into()))),
                    },
                };
                let path = path.canonicalize().unwrap_or(path);
                if !path.is_file() {
                    return Some(McpReply::Done(Err(format!("no such file: {}", path.display()))));
                }
                // Shown in its tab (opened when it is not), as csv_view does.
                host.open_file(&path);
                self.modes.insert(path.clone(), m);
                Some(McpReply::Done(Ok(json!({ "path": path, "view": format!("{m:?}"), "status": format!("Markdown: {}", view_label(m)) }))))
            }
            _ => None,
        }
    }

    /// The three views, in the View menu and Find Action (for the active .md tab).
    fn commands(&self) -> Vec<Command> {
        [MdMode::Editor, MdMode::Split, MdMode::Preview]
            .into_iter()
            .map(|m| Command::new("markdown_set_view", json!({ "view": format!("{m:?}") }), format!("Markdown: {}", view_label(m))).menu(Menu::View).enabled(self.md_active))
            .collect()
    }

    fn poll(&mut self, host: &mut dyn Host) {
        self.md_active = host.active_tab().is_some_and(|t| host.tab_lang(t) == Some(Lang::Markdown));
    }

    /// Right-click in a .md file: the other two views.
    fn context_menu(&self, at: &ContextAt, host: &dyn Host) -> Vec<Command> {
        let ContextAt::Editor { tab, .. } = at else { return vec![] };
        let Some(path) = host.tab_path(*tab).filter(|_| host.tab_lang(*tab) == Some(Lang::Markdown)) else { return vec![] };
        let now = self.mode(&path);
        [MdMode::Editor, MdMode::Split, MdMode::Preview]
            .into_iter()
            .filter(|m| *m != now)
            .map(|m| Command::new("markdown_set_view", json!({ "view": format!("{m:?}"), "path": path }), view_label(m)))
            .collect()
    }

    fn editor_chrome(&mut self, tab: TabId, ui: &mut egui::Ui, host: &mut dyn Host) -> Option<EditorChrome> {
        if host.tab_lang(tab) != Some(Lang::Markdown) {
            return None;
        }
        let path = host.tab_path(tab)?;
        self.toolbar(ui, &path);
        Some(match self.mode(&path) {
            MdMode::Preview => {
                self.preview(ui, tab, host);
                EditorChrome::Instead
            }
            MdMode::Split => {
                let half = (ui.available_width() / 2.0).max(240.0);
                crate::theme::splitter_panel(ui, egui::Panel::right("md-preview").default_size(half).resizable(true).frame(egui::Frame::new().fill(palette().editor_bg)), |ui| {
                    ui.set_min_width(ui.available_width());
                    self.preview(ui, tab, host);
                });
                EditorChrome::WithEditor
            }
            MdMode::Editor => EditorChrome::WithEditor,
        })
    }

    /// Each file's view, by its path in the project.
    fn save_state(&self, root: &Path) -> Option<J> {
        let modes: serde_json::Map<String, J> = self
            .modes
            .iter()
            .filter(|(_, m)| **m != MdMode::default())
            .filter_map(|(p, m)| Some((p.strip_prefix(root).ok()?.to_string_lossy().replace('\\', "/"), serde_json::to_value(m).ok()?)))
            .collect();
        (!modes.is_empty()).then(|| json!({ "views": modes }))
    }

    fn restore_state(&mut self, state: &J, root: &Path, _host: &mut dyn Host) {
        for (rel, m) in state["views"].as_object().into_iter().flatten() {
            if let Ok(m) = serde_json::from_value::<MdMode>(m.clone()) {
                self.modes.insert(root.join(rel), m);
            }
        }
    }

    /// "preview": the active tab's view and its blocks as text (headings with #, lists as "- (n items)");
    /// "set_view" {view: "Editor" | "Split" | "Preview"}.
    fn probe(&mut self, query: &str, args: &J, host: &mut dyn Host) -> Option<J> {
        let tab = host.active_tab()?;
        let path = host.tab_path(tab)?;
        match query {
            "preview" => {
                let mode = format!("{:?}", self.mode(&path));
                let b = self.blocks(tab, host);
                let lines: Vec<String> = b
                    .iter()
                    .map(|b| match &b.kind {
                        Kind::Heading(n, inl) => format!("{} {}", "#".repeat(*n as usize), markdown::plain(inl)),
                        Kind::Para(inl) => markdown::plain(inl),
                        Kind::Code { lang, .. } => format!("```{lang}"),
                        Kind::List { items, .. } => format!("- ({} items)", items.len()),
                        Kind::Quote(_) => "> …".into(),
                        Kind::Table { head, rows, .. } => format!("| table {}x{} |", head.len(), rows.len()),
                        Kind::Rule => "---".into(),
                        Kind::Html(h) => h.clone(),
                    })
                    .collect();
                Some(json!({ "view": mode, "blocks": lines }))
            }
            "set_view" => {
                let m = serde_json::from_value::<MdMode>(args["view"].clone()).ok()?;
                self.modes.insert(path, m);
                Some(json!(true))
            }
            _ => None,
        }
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

/// Inline runs as wrapped text: bold, italic, code, strikethrough, links.
fn inline(ui: &mut egui::Ui, inl: &Inline, size: f32, strong: bool) {
    inline_in(ui, inl, size, strong, true);
}

/// `wrap`: a paragraph wraps at the preview's width, a table cell at its
/// column's (columns are measured first, never narrower than their longest
/// word: wrapping while egui measured them broke words in two, "Modu/le").
fn inline_in(ui: &mut egui::Ui, inl: &Inline, size: f32, strong: bool, wrap: bool) {
    let pal = palette();
    let body = |ui: &mut egui::Ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        if !wrap {
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
        }
        for r in inl {
            let mut t = RichText::new(&r.text).size(size);
            if r.code {
                t = t.code().size(size - 1.0).background_color(if pal.dark { Color32::from_rgb(0x34, 0x37, 0x46) } else { Color32::from_rgb(0xEE, 0xEF, 0xF2) });
            }
            if r.bold || strong {
                t = t.strong();
            }
            if r.italic || r.image {
                t = t.italics();
            }
            if r.strike {
                t = t.strikethrough();
            }
            match &r.link {
                Some(url) => {
                    let resp = ui.add(egui::Link::new(t.color(pal.accent))).on_hover_text(url);
                    if resp.clicked() {
                        ui.ctx().open_url(egui::OpenUrl::new_tab(url));
                    }
                }
                None => {
                    ui.label(t);
                }
            }
        }
    };
    if wrap {
        ui.horizontal_wrapped(body);
    } else {
        ui.horizontal(body);
    }
}

fn block(ui: &mut egui::Ui, b: &Block, depth: usize) {
    let pal = palette();
    match &b.kind {
        Kind::Heading(n, inl) => {
            let size = match n {
                1 => 26.0,
                2 => 21.0,
                3 => 18.0,
                4 => 16.0,
                _ => 14.5,
            };
            ui.add_space(if *n <= 2 { 6.0 } else { 2.0 });
            inline(ui, inl, size, true);
            if *n <= 2 {
                ui.separator();
            }
        }
        Kind::Para(inl) => inline(ui, inl, 14.5, false),
        Kind::Code { lang, text } => {
            let l = fence_lang(lang);
            egui::Frame::new().fill(if pal.dark { Color32::from_rgb(0x21, 0x22, 0x2C) } else { Color32::from_rgb(0xF5, 0xF6, 0xF8) }).corner_radius(6.0).inner_margin(egui::Margin::same(10)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                let font = egui::FontId::monospace(13.0);
                let mut job = egui::text::LayoutJob::default();
                let mut state = highlight::ST_NONE;
                let mut spans = vec![];
                for (k, line) in text.split('\n').enumerate() {
                    if k > 0 {
                        job.append("\n", 0.0, egui::TextFormat::simple(font.clone(), pal.tok(highlight::Tok::Text)));
                    }
                    spans.clear();
                    state = highlight::highlight_line(l, line, state, &mut spans);
                    let mut at = 0;
                    for &(a, z, tk) in &spans {
                        if a > at {
                            job.append(&line[at..a], 0.0, egui::TextFormat::simple(font.clone(), pal.tok(highlight::Tok::Text)));
                        }
                        job.append(&line[a..z], 0.0, egui::TextFormat { font_id: font.clone(), color: pal.tok(tk), italics: pal.italic(tk), ..Default::default() });
                        at = z;
                    }
                    if at < line.len() {
                        job.append(&line[at..], 0.0, egui::TextFormat::simple(font.clone(), pal.tok(highlight::Tok::Text)));
                    }
                }
                egui::ScrollArea::horizontal().id_salt(("md-code", b.line)).show(ui, |ui| {
                    ui.add(egui::Label::new(job).extend());
                });
            });
        }
        Kind::Quote(v) => {
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(egui::vec2(4.0, 18.0), egui::Sense::hover());
                let top = r.min;
                ui.vertical(|ui| {
                    for x in v {
                        block(ui, x, depth);
                    }
                    let bottom = ui.min_rect().max.y;
                    ui.painter().rect_filled(egui::Rect::from_min_max(top, egui::pos2(top.x + 3.0, bottom)), 1.0, pal.muted.gamma_multiply(0.5));
                });
            });
        }
        Kind::List { start, items } => {
            for (k, it) in items.iter().enumerate() {
                ui.horizontal_top(|ui| {
                    ui.add_space(6.0);
                    // Bullets and task boxes are drawn (font bullets differ per OS);
                    // ordered lists keep their numbers as text.
                    let mark = match (it.task, start) {
                        (Some(true), _) => Some(Icon::CheckboxOn),
                        (Some(false), _) => Some(Icon::CheckboxOff),
                        (None, Some(_)) => None,
                        (None, None) => Some([Icon::Bullet, Icon::BulletHollow, Icon::BulletSquare][depth % 3]),
                    };
                    match mark {
                        Some(icon) => {
                            let (r, resp) = ui.allocate_exact_size(egui::vec2(18.0, 18.0), egui::Sense::hover());
                            chrome::paint(ui.painter(), egui::Rect::from_center_size(r.center(), egui::vec2(14.0, 14.0)), icon, pal.muted);
                            if let Some(done) = it.task {
                                // A read-only box: still a checkbox to screen readers.
                                resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, false, done, "task"));
                            }
                        }
                        None => {
                            let n = format!("{}.", start.unwrap_or(1) + k as u64);
                            ui.add_sized(egui::vec2(18.0, 18.0), egui::Label::new(RichText::new(n).size(14.5).color(pal.muted)));
                        }
                    }
                    ui.vertical(|ui| {
                        for x in &it.blocks {
                            block(ui, x, depth + 1);
                        }
                    });
                });
            }
        }
        Kind::Table { aligns, head, rows } => {
            // Like GitHub: as wide as its cells when they fit the preview;
            // otherwise each column gets room in proportion to its text and
            // the cells wrap (between words). Only a table whose longest
            // words alone do not fit scrolls sideways.
            const GAP: f32 = 18.0;
            let n = head.len().max(rows.iter().map(|r| r.len()).max().unwrap_or(0));
            let mut natural = vec![0.0f32; n];
            let mut min = vec![0.0f32; n];
            for (k, c) in head.iter().enumerate() {
                let (w, m) = inline_width(ui, c, 14.0);
                natural[k] = natural[k].max(w);
                min[k] = min[k].max(m);
            }
            for r in rows {
                for (k, c) in r.iter().enumerate() {
                    let (w, m) = inline_width(ui, c, 14.0);
                    natural[k] = natural[k].max(w);
                    min[k] = min[k].max(m);
                }
            }
            // The frame's inner margin (6 each side) and its stroke.
            let room = ui.available_width() - 14.0 - GAP * n.saturating_sub(1) as f32;
            let widths = column_widths(&natural, &min, room);
            egui::ScrollArea::horizontal().id_salt(("md-table-scroll", b.line)).auto_shrink([true, true]).show(ui, |ui| {
                egui::Frame::new().stroke(egui::Stroke::new(1.0, pal.gutter_border)).corner_radius(4.0).inner_margin(egui::Margin::same(6)).show(ui, |ui| {
                    egui::Grid::new(("md-table", b.line)).striped(true).spacing([GAP, 6.0]).show(ui, |ui| {
                        let cell = |ui: &mut egui::Ui, k: usize, c: &Inline, strong: bool| {
                            let w = widths.get(k).copied().unwrap_or(0.0);
                            // `:-:` centres a column, `-:` puts it on the right: a cell
                            // narrower than its column moves over by the room left.
                            let (own, _) = inline_width(ui, c, 14.0);
                            let pad = match aligns.get(k) {
                                Some(pulldown_cmark::Alignment::Center) => (w - own).max(0.0) / 2.0,
                                Some(pulldown_cmark::Alignment::Right) => (w - own).max(0.0),
                                _ => 0.0,
                            };
                            // Grows with its wrapped lines, so the grid's row is as tall as its tallest cell.
                            ui.vertical(|ui| {
                                ui.set_width(w);
                                ui.set_max_width(w);
                                if pad > 0.5 {
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 0.0;
                                        ui.add_space(pad);
                                        ui.vertical(|ui| {
                                            ui.set_max_width(w - pad);
                                            inline_in(ui, c, 14.0, strong, true);
                                        });
                                    });
                                } else {
                                    inline_in(ui, c, 14.0, strong, true);
                                }
                            });
                        };
                        for (k, c) in head.iter().enumerate() {
                            cell(ui, k, c, true);
                        }
                        ui.end_row();
                        for r in rows {
                            for (k, c) in r.iter().enumerate() {
                                cell(ui, k, c, false);
                            }
                            ui.end_row();
                        }
                    });
                });
            });
        }
        Kind::Rule => {
            ui.separator();
        }
        Kind::Html(h) => {
            ui.label(RichText::new(h).monospace().color(pal.muted));
        }
    }
}

/// A cell's width on one line, and its longest word's (the narrowest it can
/// wrap to without breaking a word).
fn inline_width(ui: &egui::Ui, inl: &Inline, size: f32) -> (f32, f32) {
    let mut total = 0.0;
    let mut longest: f32 = 0.0;
    for r in inl {
        let font = if r.code { egui::FontId::monospace(size - 1.0) } else { egui::FontId::proportional(size) };
        let w = |t: &str| ui.fonts_mut(|f| f.layout_no_wrap(t.to_string(), font.clone(), Color32::WHITE).size().x);
        total += w(&r.text);
        for word in r.text.split_whitespace() {
            longest = longest.max(w(word));
        }
    }
    // A little slack: bold headers and code backgrounds are a touch wider.
    (total + 4.0, longest + 4.0)
}

/// Column widths for a table with `room` for its cells: each column's own
/// width when all fit; else every column at least its longest word, the rest
/// of the room shared in proportion to how much more each would like.
fn column_widths(natural: &[f32], min: &[f32], room: f32) -> Vec<f32> {
    let want: f32 = natural.iter().sum();
    if want <= room {
        return natural.to_vec();
    }
    let floor: Vec<f32> = natural.iter().zip(min).map(|(n, m)| m.min(*n)).collect();
    let base: f32 = floor.iter().sum();
    let extra = room - base;
    if extra <= 0.0 {
        return floor;
    }
    let more: f32 = natural.iter().zip(&floor).map(|(n, f)| n - f).sum();
    natural.iter().zip(&floor).map(|(n, f)| f + if more > 0.0 { extra * (n - f) / more } else { 0.0 }).collect()
}

/// A view's name in menus.
fn view_label(m: MdMode) -> &'static str {
    match m {
        MdMode::Editor => "Editor Only",
        MdMode::Split => "Editor and Preview",
        MdMode::Preview => "Preview Only",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fences_name_their_language() {
        assert_eq!(fence_lang("rust"), Lang::Rust);
        assert_eq!(fence_lang("sh"), Lang::Shell);
        assert_eq!(fence_lang("TypeScript"), Lang::TypeScript);
        assert_eq!(fence_lang("Dockerfile"), Lang::Dockerfile);
        assert_eq!(fence_lang(""), Lang::Plain);
    }
}

