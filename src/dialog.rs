//! One template for every dialog, so they all look and behave the same.
//!
//! * **Native window**: each dialog is its own OS window (an egui *viewport*):
//!   real title bar and traffic lights on macOS, can be moved to another
//!   screen, shows up in Mission Control / Alt+Tab. On platforms where egui
//!   cannot open extra windows it falls back to a window drawn inside the app.
//! * **Fixed anatomy** (IntelliJ's dialog layout):
//!   ```text
//!   ┌─ Title ─────────────────────────────────────┐
//!   │  body (16 px margins)                        │
//!   │                                              │
//!   ├──────────────────────────────────────────────┤
//!   │ [left actions]           [Cancel] [Apply] [OK]│  ← footer, 52 px
//!   └──────────────────────────────────────────────┘
//!   ```
//!   Buttons have one size; the primary one (OK) is filled with the accent
//!   colour and is the right-most. Esc = Cancel. Closing the window = Cancel.
//! * Sizes come from a small set ([`Size`]) instead of ad-hoc numbers.

use crate::theme::palette;
use eframe::egui::{self, Align, Layout, RichText, Ui, ViewportBuilder, ViewportClass, ViewportId};

/// Standard dialog sizes (logical pixels).
#[derive(Clone, Copy)]
pub enum Size {
    /// Simple forms and prompts.
    Small,
    /// Forms with many fields (a database connection): every field fits
    /// without scrolling.
    Medium,
    /// Settings-like dialogs with a list and a form (Run/Debug Configurations).
    Large,
    /// A list to look through (Find in Files): most of the main window's
    /// height, the body filling the window — it grows with it when the
    /// window is resized or maximized, and scrolls its own parts.
    Tall,
}

impl Size {
    fn inner(self) -> [f32; 2] {
        match self {
            Size::Small => [520.0, 300.0],
            Size::Medium => [620.0, 500.0],
            Size::Large | Size::Tall => [960.0, 640.0],
        }
    }
    fn min(self) -> [f32; 2] {
        match self {
            // Heights are only a floor: a dialog takes the height its content needs.
            Size::Small => [420.0, 160.0],
            Size::Medium => [520.0, 200.0],
            Size::Large => [760.0, 260.0],
            Size::Tall => [760.0, 420.0],
        }
    }
    /// A tall dialog's size over a main window `main` tall: 80% of it.
    fn tall(self, main: f32) -> [f32; 2] {
        [self.inner()[0], (main * 0.8).max(self.min()[1])]
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Role {
    /// Filled accent button, right-most (OK).
    Primary,
    /// The primary button of an action that destroys something (Delete):
    /// filled red, right-most.
    Danger,
    Normal,
}

/// What happened this frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Outcome {
    None,
    /// Index into the `buttons` slice.
    Clicked(usize),
    /// Window closed or Esc pressed (treat as Cancel).
    Closed,
}

pub const FOOTER_H: f32 = 52.0;
pub const MARGIN: f32 = 16.0;
pub const BUTTON: [f32; 2] = [88.0, 28.0];

/// A footer button with the standard size.
pub fn button(ui: &mut Ui, label: &str, role: Role, enabled: bool) -> egui::Response {
    let pal = palette();
    let filled = matches!(role, Role::Primary | Role::Danger);
    let text = if filled { RichText::new(label).color(egui::Color32::WHITE).strong() } else { RichText::new(label) };
    let mut b = egui::Button::new(text).min_size(egui::vec2(BUTTON[0], BUTTON[1])).corner_radius(6.0);
    match role {
        Role::Primary => b = b.fill(pal.accent),
        Role::Danger => b = b.fill(pal.danger),
        Role::Normal => {}
    }
    ui.add_enabled(enabled, b)
}

/// Show a dialog. `buttons` are laid out right-aligned in the given order
/// (put Primary last); `footer_left` can add actions on the left of the footer.
/// `enabled[i]` greys out button `i`.
#[allow(clippy::too_many_arguments)] // mirrors the dialog's anatomy: id, title, size, footer, body
pub fn show(
    ctx: &egui::Context,
    id: &str,
    title: &str,
    size: Size,
    buttons: &[(&str, Role)],
    enabled: &[bool],
    footer_left: impl FnMut(&mut Ui),
    body: impl FnMut(&mut Ui),
) -> Outcome {
    // The UI log: the dialog appearing (not shown the frame before), and how it ended.
    let seen = egui::Id::unique(("applog-dialog", id));
    let now = ctx.cumulative_pass_nr();
    if ctx.data(|d| d.get_temp::<u64>(seen)).is_none_or(|p| now > p + 1) {
        crate::applog::event("dialog", &format!("open \"{title}\""));
    }
    ctx.data_mut(|d| d.insert_temp(seen, now));
    let out = show_dialog(ctx, id, title, size, buttons, enabled, footer_left, body);
    match out {
        Outcome::Clicked(i) => crate::applog::action("dialog", &format!("\"{title}\" ▸ {}", buttons.get(i).map(|b| b.0).unwrap_or("?"))),
        Outcome::Closed => crate::applog::action("dialog", &format!("\"{title}\" closed (Esc / close button)")),
        Outcome::None => {}
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn show_dialog(
    ctx: &egui::Context,
    id: &str,
    title: &str,
    size: Size,
    buttons: &[(&str, Role)],
    enabled: &[bool],
    mut footer_left: impl FnMut(&mut Ui),
    mut body: impl FnMut(&mut Ui),
) -> Outcome {
    // Inside the main window only where there cannot be a second OS window
    // (the headless UI tests; egui's fallback without multi-window support):
    // our own window, centred and modal-looking. egui's embedded viewport
    // would ignore the position and open in the top-left corner.
    // Choose… was pressed in this dialog: it is away while the OS picker is up.
    if picker_turn(ctx, id) {
        // The main window stays dimmed and closed to clicks meanwhile, as
        // under the dialog: the picker answers for it.
        scrim(ctx, id);
        return Outcome::None;
    }
    *CURRENT.lock().unwrap() = Some(id.to_string());
    if ctx.embed_viewports() {
        return embedded(ctx, id, title, size, buttons, enabled, footer_left, body);
    }
    // Title bar is the OS's; the footer and margins are ours.
    let chrome = FOOTER_H + 2.0 * MARGIN;
    let tall = matches!(size, Size::Tall);
    let vid = ViewportId::from_hash_of(id);
    let fit = if tall { size.tall(ctx.content_rect().height()) } else { [size.inner()[0], body_height(ctx, id, title, size, chrome) + chrome] };
    // Maximized or full screen, the window keeps the OS's size: a new height
    // from the content (results arriving) would un-maximize it — on Windows
    // the window then jumped between the two sizes every frame.
    let held = egui::Id::unique((id, "dialog-held-size"));
    let big = ctx.input(|i| i.raw.viewports.get(&vid).is_some_and(|v| v.maximized == Some(true) || v.fullscreen == Some(true)));
    let fit = hold_size(ctx.data(|d| d.get_temp::<[f32; 2]>(held)), fit, big);
    ctx.data_mut(|d| d.insert_temp(held, fit));
    let builder = ViewportBuilder::default()
        .with_title(title)
        .with_inner_size(fit)
        .with_min_inner_size(size.min())
        .with_resizable(true)
        .with_active(true);
    // Centre the new OS window over kernway's main window (otherwise the OS
    // may put it in a screen corner).
    let builder = match ctx.input(|i| i.viewport().outer_rect) {
        Some(main) => {
            let [w, h] = fit;
            builder.with_position(egui::pos2(main.center().x - w / 2.0, (main.center().y - h / 2.0).max(main.top())))
        }
        None => builder,
    };
    // Raise and focus the window when it (re)appears: a new OS window can open
    // behind the main one, and macOS does not draw windows that are covered.
    // The main window stays visible behind the OS dialog: dim it and swallow
    // its clicks, like the embedded dialog. A click there brings the dialog
    // back to the front (macOS would otherwise raise the main window over it).
    if scrim(ctx, id) {
        ctx.send_viewport_cmd_to(vid, egui::ViewportCommand::Focus);
    }
    let seen = egui::Id::unique(("dialog-last-pass", id));
    let now = ctx.cumulative_pass_nr();
    // Known to whoever looks at the windows (the `screenshot` tool).
    ctx.data_mut(|d| {
        let list = d.get_temp_mut_or_default::<Vec<(String, ViewportId, u64)>>(egui::Id::unique(OPEN_WINDOWS));
        list.retain(|(_, v, _)| *v != vid);
        list.push((title.to_string(), vid, now));
    });
    let last: Option<u64> = ctx.data(|d| d.get_temp(seen));
    ctx.data_mut(|d| d.insert_temp(seen, now));
    if last.is_none_or(|l| now > l + 1) {
        ctx.send_viewport_cmd_to(vid, egui::ViewportCommand::Focus);
    }
    // Keep it above the main window, so a click there does not bury it:
    // a child window on macOS, an owned window on Windows. (Linux: the
    // window manager decides; the dimmed main window still swallows clicks
    // and a click on it focuses the dialog again.)
    #[cfg(any(target_os = "macos", windows))]
    {
        let attached = egui::Id::unique((id, "dialog-attached"));
        if last.is_none_or(|l| now > l + 1) {
            ctx.data_mut(|d| d.remove::<bool>(attached));
        }
        #[cfg(target_os = "macos")]
        let keep = crate::macos_dialog::keep_above_main;
        #[cfg(windows)]
        let keep = crate::windows_dialog::keep_above_main;
        if !ctx.data(|d| d.get_temp::<bool>(attached)).unwrap_or(false) && keep(title) {
            ctx.data_mut(|d| d.insert_temp(attached, true));
        }
    }
    ctx.show_viewport_immediate(vid, builder, |ui, class| {
        // A screenshot of this window was asked for (the `screenshot` tool):
        // asked from inside its own pass, so it is this window that is captured.
        let wanted = ui.ctx().data_mut(|d| {
            let slot = d.get_temp_mut_or_default::<Option<(String, egui::ScreenshotCallback)>>(egui::Id::unique(SHOT_REQUEST));
            if slot.as_ref().is_some_and(|(t, _)| title.contains(t.as_str())) { slot.take() } else { None }
        });
        if let Some((_, cb)) = wanted {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Screenshot(cb));
            ui.ctx().request_repaint();
        }
        let mut out = Outcome::None;
        let pal = palette();
        dialog_type(ui);
        let mut draw = |ui: &mut Ui| {
            // Footer first (bottom-up), so the body gets the remaining height.
            egui::Panel::bottom(egui::Id::unique((id, "footer")))
                .exact_size(FOOTER_H)
                .frame(egui::Frame::new().fill(pal.panel).inner_margin(egui::Margin::symmetric(MARGIN as i8, 0)))
                .show(ui, |ui| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        for (i, (label, role)) in buttons.iter().enumerate().rev() {
                            if button(ui, label, *role, enabled.get(i).copied().unwrap_or(true)).clicked() {
                                out = Outcome::Clicked(i);
                            }
                        }
                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| footer_left(ui));
                    });
                });
            egui::CentralPanel::no_frame().frame(egui::Frame::new().fill(ui.visuals().panel_fill).inner_margin(MARGIN)).show(ui, |ui| {
                if tall {
                    body(ui)
                } else {
                    fitted_body_ui(ui, id, title, &mut body)
                }
            });
        };
        match class {
            ViewportClass::EmbeddedWindow => {
                // egui already wraps an embedded viewport in a window (title,
                // size and position from the builder): fill it.
                ui.set_min_size(egui::vec2(size.inner()[0], size.inner()[1]));
                draw(ui);
            }
            _ => {
                // The content changed height (an error under a field, another
                // database type): the OS window follows. Only then — a window
                // the person resized or maximized keeps its size until the
                // content changes again.
                let prev = egui::Id::unique((id, "dialog-prev-size"));
                let before = ui.ctx().data(|d| d.get_temp::<[f32; 2]>(prev));
                ui.ctx().data_mut(|d| d.insert_temp(prev, fit));
                let now = ui.input(|i| i.viewport().inner_rect).map(|r| r.height());
                if follow_content(before, fit, big, now) {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(fit[0], fit[1])));
                }
                draw(ui);
                if ui.input(|i| i.viewport().close_requested()) {
                    out = Outcome::Closed;
                }
            }
        }
        if out == Outcome::None && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            out = Outcome::Closed;
        }
        // The clicks in this dialog's own OS window (the main window logs its own).
        crate::applog::clicks(ui.ctx(), title);
        out
    })
}

/// The size a dialog's window is given: `fit` (from its content), or — while
/// it is maximized or full screen (`big`) — the size it had before, `held`.
fn hold_size(held: Option<[f32; 2]>, fit: [f32; 2], big: bool) -> [f32; 2] {
    match held {
        Some(h) if big => h,
        _ => fit,
    }
}

/// Whether to resize a dialog's window to `fit` now: only when its content
/// asked for another height than the frame `before` (not every frame its
/// height is not `fit` — that undid the person's own resizing and, on a
/// maximized window, made it jump between two sizes), never while it is
/// maximized or full screen (`big`), and not when it is that tall (`now`).
fn follow_content(before: Option<[f32; 2]>, fit: [f32; 2], big: bool, now: Option<f32>) -> bool {
    let changed = before.is_some_and(|p| (p[1] - fit[1]).abs() > 2.0);
    changed && !big && now.is_some_and(|h| (h - fit[1]).abs() > 2.0)
}

/// Dim the main window behind a dialog and swallow its clicks (every dialog,
/// native or embedded). Returns true when the dimmed area was clicked.
fn scrim(ctx: &egui::Context, id: &str) -> bool {
    let screen = ctx.content_rect();
    egui::Area::new(egui::Id::unique((id, "scrim")))
        .order(egui::Order::Middle)
        .fixed_pos(screen.min)
        .show(ctx, |ui| {
            ui.painter().rect_filled(screen, 0.0, egui::Color32::from_black_alpha(70));
            ui.allocate_rect(screen, egui::Sense::click()).clicked()
        })
        .inner
}

/// The dialog drawn as a window inside the main one: centred, the rest of the
/// app dimmed behind it, same anatomy (body + footer) as the native dialog.
#[allow(clippy::too_many_arguments)]
fn embedded(
    ctx: &egui::Context,
    id: &str,
    title: &str,
    size: Size,
    buttons: &[(&str, Role)],
    enabled: &[bool],
    mut footer_left: impl FnMut(&mut Ui),
    mut body: impl FnMut(&mut Ui),
) -> Outcome {
    let pal = palette();
    let screen = ctx.content_rect();
    scrim(ctx, id);
    let [w, _] = size.inner();
    // Our title bar (28 + 6), the footer and the margins around them.
    let chrome = 34.0 + FOOTER_H + 3.0 * MARGIN;
    let tall = matches!(size, Size::Tall);
    let body_h = if tall { (size.tall(screen.height())[1] - chrome).min(screen.height() - chrome).max(40.0) } else { body_height(ctx, id, title, size, chrome) };
    let mut out = Outcome::None;
    let mut open = true;
    // Our own title bar so it looks like the OS: traffic lights on macOS,
    // a close cross on the right elsewhere.
    egui::Window::new(title)
        .id(egui::Id::unique((id, "embedded-dialog")))
        .order(egui::Order::Foreground)
        .title_bar(false)
        .collapsible(false)
        .resizable(false)
        .fixed_size([w - 2.0 * MARGIN, body_h + chrome - 2.0 * MARGIN])
        .pivot(egui::Align2::CENTER_CENTER)
        .default_pos(screen.center())
        .frame(egui::Frame::window(&ctx.global_style()).inner_margin(MARGIN))
        .show(ctx, |ui| {
            dialog_type(ui);
            if title_bar(ui, title, w - 2.0 * MARGIN) {
                open = false;
            }
            ui.add_space(6.0);
            // The body as tall as its content (see `body_height`), the footer under it.
            ui.allocate_ui_with_layout(egui::vec2(w - 2.0 * MARGIN, body_h), Layout::top_down(Align::Min), |ui| {
                ui.set_min_size(egui::vec2(w - 2.0 * MARGIN, body_h));
                ui.set_max_height(body_h);
                if tall {
                    body(ui)
                } else {
                    fitted_body_ui(ui, id, title, &mut body)
                }
            });
            ui.separator();
            ui.horizontal(|ui| {
                ui.set_min_height(FOOTER_H - 16.0);
                footer_left(ui);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    for (i, (label, role)) in buttons.iter().enumerate().rev() {
                        if button(ui, label, *role, enabled.get(i).copied().unwrap_or(true)).clicked() {
                            out = Outcome::Clicked(i);
                        }
                    }
                });
            });
            let _ = pal;
        });
    if !open || (out == Outcome::None && ctx.input(|i| i.key_pressed(egui::Key::Escape))) {
        out = Outcome::Closed;
    }
    out
}

const OPEN_WINDOWS: &str = "kernway-dialog-windows";

/// One type scale and one control size for every dialog, IntelliJ's:
/// * text — body and buttons 13, secondary text 12 and never less, code 12.5
///   (egui's defaults put secondary text at 9 pt: notes, errors and paths
///   were hard to read, and each dialog mixed sizes its own way);
/// * controls — text fields, combo boxes and buttons 28 px tall with 8 px of
///   padding beside the text and 4 px corners (egui's 18 px made every field
///   look small); check boxes and radio buttons 16 px.
fn dialog_type(ui: &mut Ui) {
    // (The type scale and text fields are the whole app's: src/theme.rs.)
    let sp = ui.spacing_mut();
    sp.interact_size.y = crate::theme::FIELD_H;
    sp.button_padding = egui::vec2(8.0, 4.0);
    sp.icon_width = 16.0;
    sp.icon_width_inner = 9.0;
    sp.icon_spacing = 6.0;
    let w = &mut ui.visuals_mut().widgets;
    for v in [&mut w.noninteractive, &mut w.inactive, &mut w.hovered, &mut w.active, &mut w.open] {
        v.corner_radius = egui::CornerRadius::same(4);
    }
}

// ---- Fitting the content (every dialog balanced without hand-tuning) ----
//
// The body is measured each frame; the dialog takes the height its content
// needs (between its size's minimum and 85% of the screen), so there is no
// scroll bar and no empty band at the bottom. What still does not fit — the
// content is wider than the dialog, or taller than the screen allows — is
// recorded: the UI tests fail on it (`layout_problems`).

/// The body height a dialog's content asked for last frame.
fn fitted_body(ctx: &egui::Context, id: &str) -> Option<f32> {
    ctx.data(|d| d.get_temp::<f32>(egui::Id::unique((id, "dialog-fit"))))
}

/// Draw the body in a scroll area (used only when the screen is too small)
/// and remember how much room it needed.
fn fitted_body_ui(ui: &mut Ui, id: &str, title: &str, body: &mut dyn FnMut(&mut Ui)) {
    let out = egui::ScrollArea::vertical().id_salt((id, "dialog-body")).auto_shrink([false, true]).show(ui, |ui| body(ui));
    let need = out.content_size;
    ui.ctx().data_mut(|d| d.insert_temp(egui::Id::unique((id, "dialog-fit")), need.y.ceil()));
    // A pass that is thrown away (a form measuring its labels) is never seen.
    if need.x > out.inner_rect.width() + 1.0 && !ui.ctx().will_discard() {
        problem(format!("dialog \"{title}\": its content is {:.0} px wide, the dialog {:.0} px", need.x, out.inner_rect.width()));
    }
}

/// The body height to give a dialog of `size`: its content's, within limits.
fn body_height(ctx: &egui::Context, id: &str, title: &str, size: Size, chrome: f32) -> f32 {
    let min = size.min()[1] - chrome;
    let max = (ctx.content_rect().height() * 0.85 - chrome).max(min);
    let want = fitted_body(ctx, id).unwrap_or(size.inner()[1] - chrome);
    if want > max + 1.0 && fitted_body(ctx, id).is_some() {
        problem(format!("dialog \"{title}\": its content needs {want:.0} px, more than the screen allows ({max:.0} px) — it scrolls"));
    }
    want.clamp(min.max(40.0), max)
}

static PROBLEMS: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

fn problem(p: String) {
    let mut v = PROBLEMS.lock().unwrap_or_else(|e| e.into_inner());
    if !v.contains(&p) {
        v.push(p);
    }
}

/// Layout problems of the dialogs drawn so far (and forget them): the UI
/// tests check every dialog they open is balanced.
pub fn layout_problems() -> Vec<String> {
    std::mem::take(&mut *PROBLEMS.lock().unwrap_or_else(|e| e.into_inner()))
}
const SHOT_REQUEST: &str = "kernway-dialog-screenshot";

/// Capture the dialog window whose title contains `title` on its next frame;
/// `cb` gets the image.
pub fn screenshot_window(ctx: &egui::Context, title: &str, cb: egui::ScreenshotCallback) {
    ctx.data_mut(|d| d.insert_temp(egui::Id::unique(SHOT_REQUEST), Some((title.to_string(), cb))));
    for (_, v) in native_windows(ctx) {
        ctx.request_repaint_of(v);
    }
    ctx.request_repaint();
}

/// The dialogs open as their own OS windows right now: (title, viewport).
pub fn native_windows(ctx: &egui::Context) -> Vec<(String, ViewportId)> {
    let now = ctx.cumulative_pass_nr();
    ctx.data(|d| d.get_temp::<Vec<(String, ViewportId, u64)>>(egui::Id::unique(OPEN_WINDOWS)))
        .unwrap_or_default()
        .into_iter()
        .filter(|(_, _, pass)| now <= pass + 2)
        .map(|(t, v, _)| (t, v))
        .collect()
}

/// A title bar in the platform's style; true when its close control was clicked.
///
/// * macOS: red / yellow / green "traffic lights" on the left, all three in
///   colour with a thin darker rim as macOS draws them (× shows on the red one
///   when hovered), title centred. Drawn only where the dialog cannot be a
///   real OS window (the headless UI tests).
/// * Windows / Linux: title on the left, a × button on the right.
fn title_bar(ui: &mut Ui, title: &str, width: f32) -> bool {
    let h = 28.0;
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, h), egui::Sense::hover());
    let p = ui.painter();
    let font = egui::FontId::proportional(14.0);
    let closed;
    if cfg!(target_os = "macos") {
        let colors = [egui::Color32::from_rgb(0xFF, 0x5F, 0x57), egui::Color32::from_rgb(0xFE, 0xBC, 0x2E), egui::Color32::from_rgb(0x28, 0xC8, 0x40)];
        let r = 6.0;
        let close_center = egui::pos2(rect.left() + r + 2.0, rect.center().y);
        let close = ui.interact(egui::Rect::from_center_size(close_center, egui::vec2(2.0 * r + 4.0, 2.0 * r + 4.0)), ui.scope_id().with("close"), egui::Sense::click());
        for (i, c) in colors.iter().enumerate() {
            let center = egui::pos2(close_center.x + i as f32 * (2.0 * r + 8.0), rect.center().y);
            // As macOS draws them: the colour, and a rim a little darker.
            p.circle_filled(center, r, *c);
            p.circle_stroke(center, r - 0.25, egui::Stroke::new(0.5, c.gamma_multiply(0.75)));
        }
        if close.hovered() {
            let d = 2.6;
            let stroke = egui::Stroke::new(1.3, egui::Color32::from_rgb(0x7A, 0x0E, 0x08));
            p.line_segment([close_center - egui::vec2(d, d), close_center + egui::vec2(d, d)], stroke);
            p.line_segment([close_center + egui::vec2(-d, d), close_center + egui::vec2(d, -d)], stroke);
        }
        closed = close.clicked();
        p.text(rect.center(), egui::Align2::CENTER_CENTER, title, font, ui.visuals().text_color());
    } else {
        p.text(rect.left_center(), egui::Align2::LEFT_CENTER, title, font, ui.visuals().text_color());
        let center = egui::pos2(rect.right() - 12.0, rect.center().y);
        let close = ui.interact(egui::Rect::from_center_size(center, egui::vec2(28.0, 24.0)), ui.scope_id().with("close"), egui::Sense::click());
        if close.hovered() {
            p.rect_filled(close.rect, 3.0, egui::Color32::from_rgb(0xE8, 0x11, 0x23));
        }
        let col = if close.hovered() { egui::Color32::WHITE } else { ui.visuals().text_color() };
        let d = 5.0;
        p.line_segment([center - egui::vec2(d, d), center + egui::vec2(d, d)], egui::Stroke::new(1.2, col));
        p.line_segment([center + egui::vec2(-d, d), center + egui::vec2(d, -d)], egui::Stroke::new(1.2, col));
        closed = close.clicked();
    }
    closed
}

// ---- Forms: one layout for every dialog's fields ----

/// The narrowest label column of a [`form`]: otherwise as wide as its
/// longest label (IntelliJ's), so a one-field form has no gap.
const LABELS: f32 = 40.0;
const COL_GAP: f32 = 12.0;

/// A form in a dialog, laid out the same everywhere (IntelliJ's): a column
/// of labels, every field reaching the dialog's right margin, a label on its
/// field's first line (an error under a field does not push it down), notes
/// and check boxes in the fields' column. No field gets a width of its own:
/// that is what made dialogs uneven.
pub fn form<R>(ui: &mut Ui, id: impl std::hash::Hash + std::fmt::Debug, add: impl FnOnce(&mut Form<'_>) -> R) -> R {
    // The label column: as wide as this form's longest label, measured as it
    // is drawn (a pass that finds it wider is drawn again, never shown).
    let key = egui::Id::unique(("dialog-form-labels", &id));
    let labels = ui.ctx().data(|d| d.get_temp::<f32>(key)).unwrap_or(LABELS).max(LABELS);
    // Every row is exactly as wide as the form: label column, gap, field.
    let width = (ui.available_width() - labels - COL_GAP).max(220.0);
    let mut longest = 0.0f32;
    let r = ui.vertical(|ui| add(&mut Form { ui, labels, width, longest: &mut longest, rows: 0 })).inner;
    let longest = longest.max(LABELS);
    if (longest - labels).abs() > 0.5 {
        ui.ctx().data_mut(|d| d.insert_temp(key, longest));
        ui.ctx().request_discard("form label column measured");
    }
    r
}

/// Space between a form's rows.
const ROW_GAP: f32 = 12.0;

/// A [`form`] being filled in.
pub struct Form<'a> {
    ui: &'a mut Ui,
    /// The label column's width.
    labels: f32,
    /// Every field's width.
    width: f32,
    /// The widest label drawn so far.
    longest: &'a mut f32,
    rows: usize,
}

impl Form<'_> {
    /// The width every field takes.
    pub fn width(&self) -> f32 {
        self.width
    }

    /// One row: `label` (or nothing) in the label column, then `field` in a
    /// column exactly [`width`](Self::width) wide; `gap` before it (a note
    /// sits closer to the row it explains).
    fn line<R>(&mut self, label: Option<&str>, gap: f32, field: impl FnOnce(&mut Ui, f32, Option<egui::Id>) -> R) -> R {
        if self.rows > 0 {
            self.ui.add_space(gap);
        }
        self.rows += 1;
        let (labels, w) = (self.labels, self.width);
        let mut measured = None;
        let r = self.ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = COL_GAP;
            let id = ui
                .allocate_ui_with_layout(egui::vec2(labels, 0.0), Layout::top_down(Align::Min), |ui| {
                    ui.set_min_width(labels);
                    let text = label?;
                    // Centred on the field's first line, whatever the field's height.
                    let line = ui.text_style_height(&egui::TextStyle::Body);
                    ui.add_space(((ui.spacing().interact_size.y - line) / 2.0).max(0.0));
                    // Never wrapped: the column takes the label's whole width.
                    let l = ui.add(egui::Label::new(text).extend());
                    measured = Some((text.to_string(), l.rect.size(), line));
                    Some(l.id)
                })
                .inner;
            ui.allocate_ui_with_layout(egui::vec2(w, 0.0), Layout::top_down(Align::Min), |ui| {
                ui.set_max_width(w);
                field(ui, w, id)
            })
            .inner
        });
        if let Some((text, size, line)) = measured {
            *self.longest = self.longest.max(size.x);
            // A label on two lines is a broken form (the UI tests fail on it).
            if size.y > line * 1.5 {
                problem(format!("form label \"{text}\" wraps onto {:.0} px", size.y));
            }
        }
        r.inner
    }

    /// A row: `label`, then what `field` draws in exactly [`width`](Self::width).
    pub fn row<R>(&mut self, label: &str, field: impl FnOnce(&mut Ui, f32) -> R) -> R {
        self.line(Some(label), ROW_GAP, |ui, w, _| field(ui, w))
    }

    /// A [`row`](Self::row) whose field is named by its label (screen
    /// readers, the UI tests): `field` gets the label's id for `labelled_by`.
    pub fn labelled<R>(&mut self, label: &str, field: impl FnOnce(&mut Ui, f32, egui::Id) -> R) -> R {
        self.line(Some(label), ROW_GAP, |ui, w, id| field(ui, w, id.unwrap_or(egui::Id::NULL)))
    }

    /// A text field; `error` shows under it in red (and tints it).
    pub fn text(&mut self, label: &str, value: &mut String, hint: &str, error: Option<&str>) -> egui::Response {
        self.field(label, value, hint, error, false)
    }

    /// A password field (shown as dots).
    pub fn password(&mut self, label: &str, value: &mut String, hint: &str, error: Option<&str>) -> egui::Response {
        self.field(label, value, hint, error, true)
    }

    fn field(&mut self, label: &str, value: &mut String, hint: &str, error: Option<&str>, password: bool) -> egui::Response {
        self.line(Some(label), ROW_GAP, |ui, w, l| {
            let mut te = egui::TextEdit::singleline(value).desired_width(w).hint_text(hint).password(password);
            if error.is_some() {
                te = te.background_color(palette().danger.gamma_multiply(0.12));
            }
            let mut r = ui.add(te);
            if let Some(l) = l {
                r = r.labelled_by(l);
            }
            if let Some(e) = error {
                ui.label(egui::RichText::new(e).small().color(palette().danger));
            }
            r
        })
    }

    /// A path: the field and a "Choose…" button, together as wide as a field.
    /// Choose… puts the dialog away, opens the OS `picker` a couple of frames
    /// later (an OS window opened over our dialog froze the app on macOS),
    /// then brings the dialog back with the chosen path in the field.
    /// True in the frame the path changed (typed or chosen).
    pub fn path(&mut self, label: &str, value: &mut String, hint: &str, picker: Picker) -> bool {
        self.path_field(label, value, hint, picker, None).1
    }

    /// [`path`](Self::path) with the field's response (focus, Enter) and an
    /// `error` shown under it in red; also true when the path changed.
    pub fn path_field(&mut self, label: &str, value: &mut String, hint: &str, picker: Picker, error: Option<&str>) -> (egui::Response, bool) {
        let mut changed = false;
        if let Some(p) = picked(label) {
            *value = p.display().to_string();
            changed = true;
        }
        let r = self.line(Some(label), ROW_GAP, |ui, w, l| {
            let h = ui.spacing().interact_size.y;
            let r = ui
                .allocate_ui_with_layout(egui::vec2(w, h), Layout::right_to_left(Align::Center), |ui| {
                    if ui.button("Choose…").clicked() {
                        let dir = picker.dir.clone().or_else(|| Some(std::path::Path::new(value.trim()).parent()?.to_path_buf()).filter(|d| d.is_dir()));
                        ask_picker(label, Picker { dir, ..picker });
                    }
                    let mut te = egui::TextEdit::singleline(value).hint_text(hint);
                    if error.is_some() {
                        te = te.background_color(palette().danger.gamma_multiply(0.12));
                    }
                    let mut r = ui.add_sized([ui.available_width(), h], te);
                    if let Some(l) = l {
                        r = r.labelled_by(l);
                    }
                    r
                })
                .inner;
            if let Some(e) = error {
                ui.label(egui::RichText::new(e).small().color(palette().danger));
            }
            r
        });
        changed |= r.changed();
        (r, changed)
    }

    /// A check box in the fields' column.
    pub fn check(&mut self, value: &mut bool, text: &str) -> egui::Response {
        self.line(None, ROW_GAP, |ui, _, _| ui.checkbox(value, text))
    }

    /// A check box with its explanation right under it (not a row apart).
    pub fn check_note(&mut self, value: &mut bool, text: &str, note: &str) -> egui::Response {
        self.line(None, ROW_GAP, |ui, _, _| {
            let r = ui.checkbox(value, text);
            ui.add_space(-4.0);
            ui.add(egui::Label::new(egui::RichText::new(note).small().color(palette().muted)).wrap());
            r
        })
    }

    /// A note in the fields' column (muted, wraps at the field width), right
    /// under the row before it: it explains that row, it is not one of its own.
    pub fn note(&mut self, text: &str) {
        self.line(None, 4.0, |ui, _, _| {
            ui.add(egui::Label::new(egui::RichText::new(text).small().color(palette().muted)).wrap());
        });
    }
}

// ---- OS pickers from a dialog ----

/// What Choose… opens.
#[derive(Clone, Debug)]
pub enum PickKind {
    File,
    Folder,
    /// A file to write (the OS asks before replacing one).
    Save,
}

/// An OS file / folder picker asked for by [`Form::path`].
#[derive(Clone, Debug)]
pub struct Picker {
    pub kind: PickKind,
    /// Only these extensions: (name, extensions).
    pub filter: Option<(&'static str, &'static [&'static str])>,
    /// Where it opens; the home folder when not given (macOS asks a privacy
    /// permission for Documents).
    pub dir: Option<std::path::PathBuf>,
}

impl Picker {
    pub fn file() -> Self {
        Picker { kind: PickKind::File, filter: None, dir: None }
    }
    pub fn folder() -> Self {
        Picker { kind: PickKind::Folder, filter: None, dir: None }
    }
    pub fn save() -> Self {
        Picker { kind: PickKind::Save, filter: None, dir: None }
    }
    pub fn filter(mut self, name: &'static str, ext: &'static [&'static str]) -> Self {
        self.filter = Some((name, ext));
        self
    }
    pub fn dir(mut self, d: impl Into<std::path::PathBuf>) -> Self {
        self.dir = Some(d.into());
        self
    }

    fn run(&self) -> Option<std::path::PathBuf> {
        // The UI tests answer for the person (no OS window there): KERNWAY_PICKER=<path>.
        if let Some(p) = std::env::var_os("KERNWAY_PICKER") {
            return Some(p.into());
        }
        let mut d = rfd::FileDialog::new();
        let home = || std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(std::path::PathBuf::from);
        if let Some(dir) = self.dir.clone().or_else(home) {
            d = d.set_directory(dir);
        }
        if let Some((name, ext)) = self.filter {
            d = d.add_filter(name, ext);
        }
        match self.kind {
            PickKind::File => d.pick_file(),
            PickKind::Folder => d.pick_folder(),
            PickKind::Save => d.save_file(),
        }
    }
}

/// A picker on its way: the dialog `dialog` is away until `answer` is there.
struct PendingPick {
    dialog: String,
    field: String,
    picker: Picker,
    /// Frames to wait with the dialog gone before the picker opens.
    wait: u8,
    /// The picker's answer (None inside: cancelled), for the field to take.
    answer: Option<Option<std::path::PathBuf>>,
}

static PICK: std::sync::Mutex<Option<PendingPick>> = std::sync::Mutex::new(None);
/// The dialog whose body is being drawn (the form's path fields belong to it).
static CURRENT: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

fn ask_picker(field: &str, picker: Picker) {
    let Some(dialog) = CURRENT.lock().unwrap().clone() else { return };
    *PICK.lock().unwrap() = Some(PendingPick { dialog, field: field.to_string(), picker, wait: 2, answer: None });
}

/// Dialog `id` is away for its picker: count the frames down, then open the
/// picker (it blocks until the person answers). True while it is away.
fn picker_turn(ctx: &egui::Context, id: &str) -> bool {
    let mut g = PICK.lock().unwrap();
    let Some(p) = g.as_mut().filter(|p| p.dialog == id && p.answer.is_none()) else { return false };
    ctx.request_repaint();
    // KERNWAY_PICKER=wait: the person has not answered yet (UI tests).
    if p.wait > 0 || std::env::var_os("KERNWAY_PICKER").is_some_and(|v| v == "wait") {
        p.wait = p.wait.saturating_sub(1);
        return true;
    }
    let picker = p.picker.clone();
    drop(g);
    let answer = picker.run();
    if let Some(p) = PICK.lock().unwrap().as_mut() {
        p.answer = Some(answer);
    }
    true
}

/// The path chosen for `field` of the dialog being drawn, once (None: no
/// answer for it, or the picker was cancelled).
fn picked(field: &str) -> Option<std::path::PathBuf> {
    let current = CURRENT.lock().unwrap().clone()?;
    let mut g = PICK.lock().unwrap();
    if g.as_ref().is_some_and(|p| p.dialog == current && p.field == field && p.answer.is_some()) {
        return g.take()?.answer.flatten();
    }
    None
}

/// Choose… pressed in dialog `id`, the picker not answered yet (tests).
pub fn picker_pending(id: &str) -> bool {
    PICK.lock().unwrap().as_ref().is_some_and(|p| p.dialog == id && p.answer.is_none())
}

// ---- Popups: Search Everywhere, File Structure, Rename… ----

/// A popup (no title bar, no buttons) at `at` in the main window's
/// coordinates, `width` wide and as tall as its content (up to `max_h`).
///
/// It is its own borderless OS window, kept above the main window like a
/// dialog, as IntelliJ's large popups are: it can reach past the main
/// window's edge and the main window does not paint over it. Its keys arrive
/// in its own window, so `body` reads them through its `ui`. Returns what
/// `body` returned and whether the popup was **dismissed**: it lost the focus
/// (a click on the main window or another app) — Esc is `body`'s to handle.
/// Where there is no second window (the headless tests) it is drawn inside
/// the main window and dismissed by a click outside it.
pub fn popup<R>(ctx: &egui::Context, id: &str, at: egui::Pos2, width: f32, max_h: f32, mut body: impl FnMut(&mut Ui) -> R) -> (Option<R>, bool) {
    let fit = egui::Id::unique((id, "popup-fit"));
    let content_h = ctx.data(|d| d.get_temp::<f32>(fit)).unwrap_or(120.0);
    let margin = 8.0;
    let h = (content_h + 2.0 * margin).clamp(60.0, max_h.max(60.0));
    let measure = |ui: &mut Ui, body: &mut dyn FnMut(&mut Ui) -> R| -> R {
        let top = ui.cursor().top();
        let r = body(ui);
        let used = ui.min_rect().bottom() - top;
        ui.ctx().data_mut(|d| d.insert_temp(fit, used.ceil()));
        r
    };
    if ctx.embed_viewports() {
        let resp = egui::Area::new(egui::Id::unique((id, "popup")))
            .order(egui::Order::Foreground)
            .fixed_pos(at)
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style())
                    .inner_margin(egui::Margin::same(margin as i8))
                    .show(ui, |ui| {
                        ui.set_width(width);
                        measure(ui, &mut body)
                    })
                    .inner
            });
        let outside = ctx.input(|i| i.pointer.any_pressed()) && !resp.response.contains_pointer();
        return (Some(resp.inner), outside);
    }
    let title = format!("kernway popup — {id}");
    let vid = ViewportId::from_hash_of(("popup", id));
    let main = ctx.input(|i| i.viewport().inner_rect);
    let mut builder = ViewportBuilder::default()
        .with_title(&title)
        .with_decorations(false)
        .with_resizable(false)
        .with_inner_size([width + 2.0 * margin, h])
        .with_active(true);
    // Off the taskbar. Not on Windows: winit does it through the shell's
    // ITaskbarList (a COM call into Explorer, which messages the window back
    // while the UI thread waits) and Search Everywhere froze the app there.
    // The popup is an owned window there (windows_dialog::keep_above_main),
    // and owned windows have no taskbar button anyway.
    #[cfg(not(windows))]
    {
        builder = builder.with_taskbar(false);
    }
    if let Some(m) = main {
        builder = builder.with_position(m.min + at.to_vec2());
    }
    // Shown since when (focus is checked once it had a chance to arrive).
    let since = egui::Id::unique((id, "popup-since"));
    let now = ctx.cumulative_pass_nr();
    let first = ctx.data(|d| d.get_temp::<u64>(since)).is_none_or(|p| now > p + 1);
    if first {
        ctx.data_mut(|d| d.insert_temp(egui::Id::unique((id, "popup-opened")), now));
    }
    ctx.data_mut(|d| d.insert_temp(since, now));
    let opened = ctx.data(|d| d.get_temp::<u64>(egui::Id::unique((id, "popup-opened")))).unwrap_or(now);
    #[cfg(any(target_os = "macos", windows))]
    {
        #[cfg(target_os = "macos")]
        let keep = crate::macos_dialog::keep_above_main;
        #[cfg(windows)]
        let keep = crate::windows_dialog::keep_above_main;
        let _ = keep(&title);
    }
    let mut dismissed = false;
    let out = ctx.show_viewport_immediate(vid, builder, |ui, _| {
        let pal = palette();
        let r = egui::CentralPanel::no_frame()
            .frame(egui::Frame::new().fill(pal.panel).stroke(ui.visuals().window_stroke).inner_margin(margin))
            .show(ui, |ui| {
                ui.set_width(width);
                measure(ui, &mut body)
            })
            .inner;
        // Focus gone to the main window or another app: dismissed (after the
        // first frames, while the new window is still taking the focus).
        if now > opened + 3 && ui.input(|i| i.viewport().focused) == Some(false) {
            dismissed = true;
        }
        r
    });
    (Some(out), dismissed)
}

#[cfg(test)]
mod size_tests {
    use super::{follow_content, hold_size, Size};

    /// Purpose: a maximized dialog stays maximized. Its window follows its
    /// content's height only when that height changes, never while it is
    /// maximized (on Windows, Find in Files jumped between its own size and
    /// the screen's every frame after the maximize button).
    #[test]
    fn a_maximized_dialog_keeps_the_screen() {
        let small = [960.0, 500.0];
        let more = [960.0, 560.0];
        // Results arrive while maximized: the size it had is kept.
        assert_eq!(hold_size(Some(small), more, true), small);
        assert!(!follow_content(Some(small), more, true, Some(1000.0)));
        // The window is as tall as the screen, the content did not change: left alone.
        assert!(!follow_content(Some(small), small, false, Some(1000.0)));
        // Not maximized, the content grew: the window follows.
        assert_eq!(hold_size(Some(small), more, false), more);
        assert!(follow_content(Some(small), more, false, Some(500.0)));
        // Already that tall: nothing to do; the first frame: the builder's size.
        assert!(!follow_content(Some(small), more, false, Some(560.0)));
        assert!(!follow_content(None, more, false, Some(500.0)));
    }

    /// Purpose: a tall dialog (Find in Files) takes most of the main window's
    /// height — never less than its floor.
    #[test]
    fn a_tall_dialog_takes_most_of_the_main_window() {
        assert_eq!(Size::Tall.tall(1000.0), [960.0, 800.0]);
        assert_eq!(Size::Tall.tall(300.0)[1], 420.0);
    }
}
