//! Colour themes and fonts.
//!
//! Two themes ship: "IntelliJ Light", which mirrors the default light scheme
//! of IntelliJ IDEA (new UI), and "Dracula", the official Dracula palette.
//!
//! ## Design
//! A [`Palette`] is a plain `static` table of colours: editor surfaces (gutter,
//! selection, execution line…), one colour per syntax [`Tok`], and a few
//! semantic UI colours (ok / attention / danger). The active theme is a single
//! global flag read through [`palette()`], so any drawing code can fetch colours
//! without threading a theme reference through every function. That is safe
//! because only the UI thread switches themes, and only between frames.
//!
//! [`apply`] additionally restyles egui's built-in widgets (buttons, menus,
//! windows) so they match the editor instead of egui's defaults.
//! [`install_fonts`] embeds JetBrains Mono (SIL Open Font License, see
//! `assets/fonts/OFL.txt`) into the binary as the monospace font.

use crate::highlight::Tok;
use eframe::egui::{self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, Stroke};
use std::sync::atomic::{AtomicBool, Ordering};

const fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

// ---- Palette ----

/// All colours of one theme.
pub struct Palette {
    pub dark: bool,
    pub editor_bg: Color32,
    pub gutter_border: Color32,
    pub line_num: Color32,
    pub line_num_current: Color32,
    pub current_line: Color32,
    pub selection: Color32,
    pub caret: Color32,
    pub find_match: Color32,
    /// Background of the line where the debugger is suspended.
    pub exec_line: Color32,
    /// Gutter arrow marking the suspended line.
    pub exec_arrow: Color32,
    pub breakpoint: Color32,
    pub scroll_track: Color32,
    pub scroll_thumb: Color32,
    pub scroll_thumb_hover: Color32,
    // syntax
    text: Color32,
    keyword: Color32,
    type_: Color32,
    string: Color32,
    number: Color32,
    comment: Color32,
    annotation: Color32,
    tag: Color32,
    attr: Color32,
    key: Color32,
    error: Color32,
    warn: Color32,
    info: Color32,
    debug: Color32,
    time: Color32,
    // chrome
    pub ok: Color32,
    pub attention: Color32,
    pub danger: Color32,
    pub muted: Color32,
    pub panel: Color32,
    pub border: Color32,
    pub accent: Color32,
}

impl Palette {
    /// Colour for a syntax token kind.
    pub fn tok(&self, t: Tok) -> Color32 {
        match t {
            Tok::Text => self.text,
            Tok::Keyword => self.keyword,
            Tok::Type => self.type_,
            Tok::String => self.string,
            Tok::Number => self.number,
            Tok::Comment => self.comment,
            Tok::Annotation => self.annotation,
            Tok::Tag => self.tag,
            Tok::Attr => self.attr,
            Tok::Key => self.key,
            Tok::Error => self.error,
            Tok::Warn => self.warn,
            Tok::Info => self.info,
            Tok::Debug => self.debug,
            Tok::Time => self.time,
        }
    }

    /// IntelliJ renders comments in italics.
    pub fn italic(&self, t: Tok) -> bool {
        t == Tok::Comment
    }
}

// ---- Themes ----

/// IntelliJ IDEA's default light scheme (new UI).
pub static INTELLIJ_LIGHT: Palette = Palette {
    dark: false,
    editor_bg: rgb(0xFFFFFF),
    gutter_border: rgb(0xEBECF0),
    line_num: rgb(0xAEB3C2),
    line_num_current: rgb(0x767A8A),
    current_line: rgb(0xF5F8FE),
    selection: rgb(0xA6D2FF),
    caret: rgb(0x000000),
    find_match: Color32::from_rgba_premultiplied(0xF2, 0xC5, 0x5C, 0xC0),
    exec_line: rgb(0xDCE6FA),
    exec_arrow: rgb(0x3574F0),
    breakpoint: rgb(0xE55765),
    scroll_track: rgb(0xFFFFFF),
    scroll_thumb: rgb(0xD3D5DB),
    scroll_thumb_hover: rgb(0xB4B8BF),
    text: rgb(0x080808),
    keyword: rgb(0x0033B3),
    type_: rgb(0x000000),
    string: rgb(0x067D17),
    number: rgb(0x1750EB),
    comment: rgb(0x8C8C8C),
    annotation: rgb(0x9E880D),
    tag: rgb(0x0033B3),
    attr: rgb(0x174AD4),
    key: rgb(0x083080),
    error: rgb(0xD12F1B),
    warn: rgb(0xA46A00),
    info: rgb(0x2F65CA),
    debug: rgb(0x8C8C8C),
    time: rgb(0x7A7E85),
    ok: rgb(0x208A3C),
    attention: rgb(0xA46A00),
    danger: rgb(0xD12F1B),
    muted: rgb(0x818594),
    panel: rgb(0xF7F8FA),
    border: rgb(0xEBECF0),
    accent: rgb(0x3574F0),
};

/// Dracula (<https://draculatheme.com>) — official palette.
pub static DRACULA: Palette = Palette {
    dark: true,
    editor_bg: rgb(0x282A36),
    gutter_border: rgb(0x21222C),
    line_num: rgb(0x6272A4),
    line_num_current: rgb(0xF8F8F2),
    current_line: rgb(0x343746),
    selection: rgb(0x44475A),
    caret: rgb(0xF8F8F2),
    find_match: Color32::from_rgba_premultiplied(0x7F, 0x5C, 0x36, 0xC0),
    exec_line: rgb(0x44475A),
    exec_arrow: rgb(0xFFB86C),
    breakpoint: rgb(0xFF5555),
    scroll_track: rgb(0x282A36),
    scroll_thumb: rgb(0x44475A),
    scroll_thumb_hover: rgb(0x6272A4),
    text: rgb(0xF8F8F2),
    keyword: rgb(0xFF79C6),
    type_: rgb(0x8BE9FD),
    string: rgb(0xF1FA8C),
    number: rgb(0xBD93F9),
    comment: rgb(0x6272A4),
    annotation: rgb(0x50FA7B),
    tag: rgb(0xFF79C6),
    attr: rgb(0x50FA7B),
    key: rgb(0x8BE9FD),
    error: rgb(0xFF5555),
    warn: rgb(0xFFB86C),
    info: rgb(0x8BE9FD),
    debug: rgb(0x6272A4),
    time: rgb(0x6272A4),
    ok: rgb(0x50FA7B),
    attention: rgb(0xFFB86C),
    danger: rgb(0xFF5555),
    muted: rgb(0x6272A4),
    panel: rgb(0x21222C),
    border: rgb(0x191A21),
    accent: rgb(0xBD93F9),
};

// ---- Active theme ----

/// Which palette is active; written by [`apply`], read by [`palette()`].
static IS_DARK: AtomicBool = AtomicBool::new(false);

/// The active palette.
pub fn palette() -> &'static Palette {
    if IS_DARK.load(Ordering::Relaxed) { &DRACULA } else { &INTELLIJ_LIGHT }
}

/// Switch theme and restyle egui's own widgets to match.
/// A resizable panel whose splitter stays the faint border line even when
/// hovered or dragged (egui draws it in the hovered text colour: a black
/// bar on the light theme); the resize cursor shows it can be dragged. The
/// panel's content keeps the normal look.
/// The height every bottom tool window opens at (Debug, Run, Terminal, an
/// HTTP response…): one size for all of them, as in IntelliJ.
pub const BOTTOM_H: f32 = 340.0;

pub fn splitter_panel<R>(ui: &mut egui::Ui, panel: egui::Panel, add: impl FnOnce(&mut egui::Ui) -> R) -> egui::InnerResponse<R> {
    // On the parent `ui` itself, only while the panel is shown: a panel must
    // be added to its parent directly (inside a scope it took the whole area
    // and left the editor none).
    let normal = ui.visuals().clone();
    let inner = normal.clone();
    // The same faint line as at rest (the person's choice): the resize
    // cursor says it can be dragged.
    let line = normal.widgets.noninteractive.bg_stroke;
    let w = &mut ui.visuals_mut().widgets;
    w.hovered.fg_stroke = line;
    w.active.fg_stroke = line;
    let r = panel.show(ui, |ui| {
        *ui.visuals_mut() = inner;
        // The panel keeps its size whatever its content: egui remembers the
        // size a panel's content used, so a terminal with one prompt line
        // would shrink its panel to that line (and stay so).
        ui.set_min_size(ui.available_size());
        add(ui)
    });
    *ui.visuals_mut() = normal;
    r
}

/// Height of every text field, combo box and dialog button (IntelliJ's 28 px).
pub const FIELD_H: f32 = 28.0;

/// One type scale for the whole app (IntelliJ's proportions): body and
/// buttons 13, secondary text 12 and never less, code 12.5. egui's defaults
/// put `.small()` text at 9 pt, too small to read.
fn type_scale(style: &mut egui::Style) {
    use egui::{FontId, TextStyle};
    let ts = &mut style.text_styles;
    ts.insert(TextStyle::Body, FontId::proportional(13.0));
    ts.insert(TextStyle::Button, FontId::proportional(13.0));
    ts.insert(TextStyle::Small, FontId::proportional(12.0));
    ts.insert(TextStyle::Monospace, FontId::monospace(12.5));
    ts.insert(TextStyle::Heading, FontId::proportional(15.0));
    // Scroll bars: one look everywhere, the editor's (src/editor.rs draws its
    // own): always shown, an 8 px rounded handle in a light grey that darkens
    // under the pointer. egui paints the handle in the text colour; at 17 % /
    // 29 % that is the editor's #D3D5DB / #B4B8BF on the light theme, and the
    // matching greys on the dark one (egui's default was a thick black bar).
    // Floating over the content, as macOS draws them (a solid bar is painted
    // at full strength, and reserving room for it left content 12 px wider
    // than what egui reports as the scrolled area).
    let sc = &mut style.spacing.scroll;
    sc.floating = true;
    sc.floating_width = 8.0;
    sc.floating_allocated_width = 0.0;
    sc.bar_width = 8.0;
    sc.bar_inner_margin = 2.0;
    sc.bar_outer_margin = 2.0;
    sc.handle_min_length = 24.0;
    sc.foreground_color = true;
    sc.dormant_background_opacity = 0.0;
    sc.active_background_opacity = 0.0;
    sc.interact_background_opacity = 0.0;
    sc.dormant_handle_opacity = 0.17;
    sc.active_handle_opacity = 0.29;
    sc.interact_handle_opacity = 0.29;
}

/// Every text field in kernway (main window, popups, dialogs), as IntelliJ
/// draws them: [`FIELD_H`] tall with the text centred in it, 8 px beside the
/// text. egui's default puts the text at the top of an 18 px field, so a
/// taller field had its text stuck to the top edge. The padding above and
/// below is what centres a line of text in the height; a multi-line field
/// simply gets the same padding.
struct TextFields;

impl egui::theme::StyleProvider<egui::widget_style::TextEditStyle> for TextFields {
    fn style(&mut self, args: &egui::widget_style::StyleArgs<'_>) -> egui::widget_style::TextEditStyle {
        let mut s = <egui::theme::DefaultStyle as egui::theme::StyleProvider<egui::widget_style::TextEditStyle>>::style(&mut egui::theme::DefaultStyle, args);
        // 8 px beside the text; above and below, the text is centred in the
        // field's height (extra padding there took room from fields drawn at
        // a fixed size and broke them).
        let m = s.atom_layout.frame.inner_margin;
        s.atom_layout.frame.inner_margin = egui::Margin { left: 8, right: 8, top: m.top, bottom: m.bottom };
        s.atom_layout.align2 = Some(egui::Align2::LEFT_CENTER);
        // Focused, as IntelliJ and macOS draw it: a 1 px accent border and a
        // soft 1 px ring of the accent at a third of its strength outside it
        // (egui outlines the field in the text-selection colour — black on
        // the light theme — and a solid 2 px border looked heavy). Same 1 px
        // width as unfocused, so the text does not move.
        let read_only = egui::class::HasClasses::has_class(args.classes, &egui::TextEdit::CLASS_READ_ONLY);
        if args.state == egui::widget_style::WidgetState::Active && !read_only {
            let accent = palette().accent;
            s.atom_layout.frame.stroke = Stroke::new(1.0, accent);
            s.atom_layout.frame.shadow = egui::Shadow { offset: [0, 0], blur: 0, spread: 1, color: accent.gamma_multiply(0.33) };
        }
        s.atom_layout.min_size.y = FIELD_H;
        s
    }
}

/// Rows of lists and dropdowns (egui's selectable buttons), as IntelliJ
/// draws them: at least 24 px tall, the hovered and the selected row only
/// filled — no outline around the row under the pointer.
struct ListRows;

impl egui::theme::StyleProvider<egui::widget_style::ButtonStyle> for ListRows {
    fn style(&mut self, args: &egui::widget_style::StyleArgs<'_>) -> egui::widget_style::ButtonStyle {
        let mut s = <egui::theme::DefaultStyle as egui::theme::StyleProvider<egui::widget_style::ButtonStyle>>::style(&mut egui::theme::DefaultStyle, args);
        if egui::class::HasClasses::has_class(args.classes, &egui::Button::CLASS_HIDE_FRAME_WHEN_INACTIVE) {
            s.atom_layout.frame.stroke = Stroke::NONE;
            s.atom_layout.min_size.y = s.atom_layout.min_size.y.max(24.0);
        }
        s
    }
}

pub fn apply(ctx: &egui::Context, dark: bool) {
    ctx.all_styles_mut(type_scale);
    ctx.replace_widget_theme::<egui::widget_style::TextEditStyle>(TextFields);
    ctx.replace_widget_theme::<egui::widget_style::ButtonStyle>(ListRows);
    IS_DARK.store(dark, Ordering::Relaxed);
    let p = palette();
    let theme = if dark { egui::Theme::Dark } else { egui::Theme::Light };
    let mut v = if dark { egui::Visuals::dark() } else { egui::Visuals::light() };
    v.panel_fill = p.panel;
    v.window_fill = if dark { rgb(0x282A36) } else { rgb(0xFFFFFF) };
    v.window_stroke = Stroke::new(1.0, if dark { rgb(0x44475A) } else { rgb(0xDFE1E5) });
    v.extreme_bg_color = p.editor_bg;
    v.faint_bg_color = if dark { rgb(0x282A36) } else { rgb(0xF2F3F5) };
    v.hyperlink_color = p.accent;
    v.selection.bg_fill = if dark { rgb(0x44475A) } else { rgb(0xD5E1FF) };
    v.selection.stroke = Stroke::new(1.0, if dark { rgb(0xF8F8F2) } else { rgb(0x000000) });
    let r = CornerRadius::same(4);
    for w in [&mut v.widgets.noninteractive, &mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.open] {
        w.corner_radius = r;
    }
    if dark {
        v.override_text_color = Some(rgb(0xF8F8F2));
        v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, rgb(0x191A21));
        v.widgets.inactive.bg_fill = rgb(0x343746);
        v.widgets.inactive.weak_bg_fill = rgb(0x343746);
        v.widgets.hovered.bg_fill = rgb(0x44475A);
        v.widgets.hovered.weak_bg_fill = rgb(0x44475A);
        v.widgets.active.bg_fill = rgb(0x6272A4);
        v.widgets.active.weak_bg_fill = rgb(0x6272A4);
        v.widgets.open.weak_bg_fill = rgb(0x44475A);
    } else {
        v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, p.border);
        v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, rgb(0x000000));
        v.widgets.inactive.bg_fill = rgb(0xFFFFFF);
        v.widgets.inactive.weak_bg_fill = rgb(0xFFFFFF);
        v.widgets.inactive.bg_stroke = Stroke::new(1.0, rgb(0xDFE1E5));
        v.widgets.inactive.fg_stroke = Stroke::new(1.0, rgb(0x1E1F22));
        v.widgets.hovered.bg_fill = rgb(0xDFE1E5);
        v.widgets.hovered.weak_bg_fill = rgb(0xEBECF0);
        v.widgets.hovered.bg_stroke = Stroke::new(1.0, rgb(0xC9CCD6));
        v.widgets.active.bg_fill = rgb(0xD5E1FF);
        v.widgets.active.weak_bg_fill = rgb(0xD5E1FF);
        v.widgets.open.weak_bg_fill = rgb(0xEBECF0);
    }
    ctx.set_visuals_of(theme, v);
    ctx.set_theme(if dark { egui::ThemePreference::Dark } else { egui::ThemePreference::Light });
}

// ---- Fonts ----

/// The fonts kernway ships (assets/fonts, SIL Open Font License; fetched by
/// scripts/fetch-fonts.sh). Only these are used — never the system's — so the
/// UI looks the same on macOS, Windows and Linux.
const FONTS: &[(&str, &[u8])] = &[
    // UI text: Inter (IntelliJ's New UI font) — Latin incl. Vietnamese, Greek, Cyrillic, arrows.
    ("inter", include_bytes!("../assets/fonts/Inter-Regular.ttf")),
    // Code: JetBrains Mono — also the keys ⌘ ⌥ ⇧ ⌃ ⏎ ⌫ and box drawing.
    ("jetbrains-mono", include_bytes!("../assets/fonts/JetBrainsMono-Regular.ttf")),
    // Symbols and arrows neither has (⇄ ↳ ⟳ ☐ ✕ ⬇ …).
    ("noto-symbols2", include_bytes!("../assets/fonts/NotoSansSymbols2-Regular.ttf")),
    ("noto-math", include_bytes!("../assets/fonts/NotoSansMath-Regular.ttf")),
    // Emoji in people's text (monochrome: egui draws one colour).
    ("noto-emoji", include_bytes!("../assets/fonts/NotoEmoji-Regular.ttf")),
];

/// A font an edition embeds ([`add_fonts`]).
pub struct AddedFont {
    pub name: &'static str,
    /// Its bytes, shared with whatever else the edition draws with them.
    pub file: std::sync::Arc<dyn AsRef<[u8]> + Send + Sync>,
    /// Tried before Noto Sans Math, not after every built-in font: it has the
    /// Arabic letters too, as signs that do not join into words.
    pub before_math: bool,
}

static ADDED: std::sync::OnceLock<Vec<AddedFont>> = std::sync::OnceLock::new();

/// For a program built on kernway: fonts with the letters [`FONTS`] lacks
/// (Chinese, Thai…), tried after them in this order, for the UI and for code.
/// The free edition adds none (Ultimate's are 18 MB). Call it before
/// `cli::main`; later calls are ignored.
pub fn add_fonts(fonts: Vec<AddedFont>) {
    let _ = ADDED.set(fonts);
}

/// Inter for the UI and JetBrains Mono for code, each falling back to the
/// other, then to the symbol / emoji fonts and the edition's ([`add_fonts`]):
/// nothing drawn as a box. And text with Arabic in it is shown in its order.
pub fn install_fonts(ctx: &egui::Context) {
    install(ctx, ADDED.get().map_or(&[], Vec::as_slice));
    crate::bidi::install(ctx);
}

fn install(ctx: &egui::Context, added: &[AddedFont]) {
    let mut fonts = FontDefinitions::empty();
    for (name, bytes) in FONTS {
        fonts.font_data.insert((*name).into(), FontData::from_static(bytes).into());
    }
    for f in added {
        fonts.font_data.insert(f.name.into(), FontData::from_blob(f.file.clone(), 0).into());
    }
    let of = |before_math: bool| added.iter().filter(move |f| f.before_math == before_math).map(|f| f.name);
    let rest: Vec<String> = ["noto-symbols2"].into_iter().chain(of(true)).chain(["noto-math", "noto-emoji"]).chain(of(false)).map(String::from).collect();
    let prop = fonts.families.entry(FontFamily::Proportional).or_default();
    prop.extend(["inter".into(), "jetbrains-mono".into()]);
    prop.extend(rest.clone());
    let mono = fonts.families.entry(FontFamily::Monospace).or_default();
    mono.extend(["jetbrains-mono".into(), "inter".into()]);
    mono.extend(rest);
    ctx.set_fonts(fonts);
}

#[cfg(test)]
mod font_tests {
    use super::*;

    /// Every non-ASCII character kernway's UI uses, Vietnamese text and
    /// emoji: drawn from the bundled fonts alone, not a box.
    #[test]
    fn ui_symbols_and_vietnamese_have_glyphs() {
        let ctx = egui::Context::default();
        install_fonts(&ctx);
        let mut out = ctx.run_ui(Default::default(), |_| {});
        out.textures_delta.clear();
        let needed = "🙂🎉💡🔒⇄↳↵⟳⏱☐☑✕⬇·Á×àáãäéêìíòöúüăĐơầặếễệịộ–—“”•…›←↑→↓↩⇧−∞≈≡⌃⌘⌥⌫⏎│▪▲▶▸▾◌●◦⚠✓✕✗⟨⟩ Tiếng Việt: Đã lưu, Hoàn tác thay đổi";
        for fam in [FontFamily::Proportional, FontFamily::Monospace] {
            let id = egui::FontId::new(14.0, fam.clone());
            let missing: String = needed.chars().filter(|c| !ctx.fonts_mut(|f| f.has_glyph(&id, *c))).collect();
            assert!(missing.is_empty(), "{fam:?} lacks {missing:?}");
            assert!(!ctx.fonts_mut(|f| f.has_glyph(&id, '中')), "no built-in font has Chinese: the edition's are what draws it");
        }
        // An edition's fonts: for the UI and for code, after the built-in ones
        // (or just before the math signs).
        let ctx = egui::Context::default();
        let file = std::sync::Arc::new(include_bytes!("../tests/fixtures/fonts/one-han-letter.otf"));
        install(&ctx, &[AddedFont { name: "han", file: file.clone(), before_math: false }, AddedFont { name: "early", file, before_math: true }]);
        ctx.run_ui(Default::default(), |_| {}).textures_delta.clear();
        for fam in [FontFamily::Proportional, FontFamily::Monospace] {
            let id = egui::FontId::new(14.0, fam.clone());
            assert!(ctx.fonts_mut(|f| f.has_glyph(&id, '中') && f.has_glyph(&id, 'ệ')), "{fam:?}");
            let order = ctx.fonts_mut(|f| f.definitions().families[&fam].clone());
            assert_eq!(order[2..], ["noto-symbols2", "early", "noto-math", "noto-emoji", "han"], "{fam:?}");
        }
    }
}
