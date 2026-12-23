//! IntelliJ-style "chrome": toolbar icons and small custom widgets.
//!
//! ## Why vector icons in code?
//! Bundling PNG/SVG icons would need an image decoder (or an SVG rasteriser),
//! separate assets per theme and per DPI, and would still blur when the user
//! zooms the UI. Instead every [`Icon`] is drawn with egui's painter from a few
//! lines, polygons and arcs on a 16×16 design grid (`g` maps grid units into
//! the target rect). Icons are therefore crisp at any scale, tinted by the
//! current theme, and cost nothing at startup.
//!
//! ## Parts
//! * [`paint`] / [`paint_ex`] – draw one icon into a rect.
//! * [`icon_button`] / [`icon_button_sized`] – square borderless buttons like
//!   IntelliJ's toolbar actions (hover / selected backgrounds, tooltip).
//! * [`atom`], [`icon`], [`icon_label`], [`bullets`], [`framed_icon_button`] –
//!   icons inside buttons / labels / lists.
//! * [`file_badge`] – coloured letter badges standing in for file-type icons in
//!   the Project tree and tab bar.
//!
//! ## No symbol characters as icons
//! A "✓", "⚠", "▾" or "🔒" in a label is drawn by whatever font has that
//! character, so it looks different on macOS, Windows and Linux (or shows as
//! a box). Every mark is therefore an [`Icon`] (or a Lucide glyph from
//! `crate::icons`); text keeps only letters, punctuation and key names (⌘ ⇧ …).

use crate::theme::palette;
use eframe::egui::{self, pos2, vec2, Align2, Color32, FontId, Painter, Pos2, Rect, Response, Sense, Shape, Stroke, Ui};

/// Every icon kernway can draw.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Icon {
    /// The Run tool window (IntelliJ's): a play triangle drawn as an outline, like the
    /// other tool windows — not the Terminal's prompt, which it was mistaken for.
    RunWindow,
    Menu,
    ChevronRight,
    ChevronLeft,
    ChevronDown,
    Close,
    Hide,
    /// A tool window's Expand: it fills the whole window.
    Maximize,
    /// A tool window's Collapse: back to its default size.
    Restore,
    Resume,
    Run,
    Debug,
    Stop,
    StepOver,
    StepInto,
    StepOut,
    /// Pause Program: two bars.
    Pause,
    /// Run to Cursor: an arrow into a text caret.
    RunToCursor,
    Breakpoints,
    Search,
    Sun,
    Moon,
    Folder,
    Terminal,
    Refresh,
    Trash,
    Plug,
    Locate,
    ExpandAll,
    CollapseAll,
    More,
    Plus,
    Copy,
    Events,
    /// Agent chat (a four-point sparkle).
    Agent,
    Send,
    History,
    /// HTTP client (a globe).
    Http,
    /// Database (a cylinder).
    Database,
    /// A remote server (two stacked units with status lights).
    Server,
    // Status marks and small symbols. These replace Unicode characters
    // (✓ ⚠ ● ↑ 🔒 …) that would otherwise come from whatever font the OS has,
    // so every platform shows the same picture.
    /// Success / passed (a tick).
    Check,
    /// Warning: a triangle with "!" (drawn in the colour given).
    Warning,
    /// Error: a filled circle with a white "!".
    Error,
    /// Not finished yet: a dotted circle.
    Pending,
    /// A status dot (connected, current, uncommitted…).
    Dot,
    /// List bullets for nesting levels 1, 2, 3: filled dot, ring, square.
    Bullet,
    BulletHollow,
    BulletSquare,
    /// Task-list boxes (Markdown `- [ ]` / `- [x]`).
    CheckboxOff,
    CheckboxOn,
    ArrowUp,
    ArrowDown,
    ArrowLeft,
    ArrowRight,
    /// Read-only / locked (a padlock).
    Lock,
    /// A hint (a light bulb).
    Lightbulb,
    /// Elapsed time (a stopwatch).
    Timer,
    /// Zoom out / remove (a horizontal bar).
    Minus,
    /// Something will be downloaded (an arrow into a tray).
    Download,
    /// No limit.
    Infinity,
    /// Request / response (two opposite arrows), the HTTP file badge.
    Exchange,
    /// Containers (three stacked boxes with ribs): Docker.
    Container,
    /// A command prompt (`>_`): the local terminal.
    Prompt,
    /// One of kernway's bundled glyphs (src/icons.rs: Git, History, Diff…).
    Glyph(crate::icons::Glyph),
}

// ---- Drawing helpers ----

/// Point in a 16×16 design grid mapped into `r`.
fn g(r: Rect, x: f32, y: f32) -> Pos2 {
    pos2(r.min.x + x / 16.0 * r.width(), r.min.y + y / 16.0 * r.height())
}

/// Polyline approximating a circular arc (grid units, angles in degrees).
fn arc(r: Rect, cx: f32, cy: f32, rad: f32, a0: f32, a1: f32) -> Vec<Pos2> {
    (0..=16)
        .map(|i| {
            let a = (a0 + (a1 - a0) * i as f32 / 16.0).to_radians();
            g(r, cx + rad * a.cos(), cy + rad * a.sin())
        })
        .collect()
}

/// Filled triangular arrow head pointing along `dir` with its tip at `tip`.
fn arrow_head(p: &Painter, tip: Pos2, dir: egui::Vec2, size: f32, c: Color32) {
    let d = dir.normalized();
    let n = vec2(-d.y, d.x);
    let base = tip - d * size;
    p.add(Shape::convex_polygon(vec![tip, base + n * size * 0.6, base - n * size * 0.6], c, Stroke::NONE));
}

// ---- Icons ----

/// Draw `icon` into `r` using its semantic colours (see [`paint_ex`]).
pub fn paint(p: &Painter, r: Rect, icon: Icon, c: Color32) {
    paint_ex(p, r, icon, c, true);
}

/// `colored`: use the icon's semantic colour (green run, red stop…); when false
/// (disabled buttons) everything is drawn in `c`, like IntelliJ's greyed actions.
pub fn paint_ex(p: &Painter, r: Rect, icon: Icon, c: Color32, colored: bool) {
    let tint = |sem: Color32| if colored { sem } else { c };
    let s = r.width() / 16.0;
    let st = Stroke::new(1.4 * s.max(0.9), c);
    let line = |a: (f32, f32), b: (f32, f32)| {
        p.line_segment([g(r, a.0, a.1), g(r, b.0, b.1)], st);
    };
    match icon {
        Icon::Glyph(gl) => crate::icons::paint_glyph(p, r, gl, c),
        Icon::Menu => {
            for y in [4.0, 8.0, 12.0] {
                line((2.5, y), (13.5, y));
            }
        }
        Icon::ChevronRight => {
            p.add(Shape::line(vec![g(r, 6.0, 4.0), g(r, 10.0, 8.0), g(r, 6.0, 12.0)], st));
        }
        Icon::ChevronDown => {
            p.add(Shape::line(vec![g(r, 4.0, 6.0), g(r, 8.0, 10.0), g(r, 12.0, 6.0)], st));
        }
        Icon::ChevronLeft => {
            p.add(Shape::line(vec![g(r, 10.0, 4.0), g(r, 6.0, 8.0), g(r, 10.0, 12.0)], st));
        }
        Icon::Close => {
            line((4.5, 4.5), (11.5, 11.5));
            line((11.5, 4.5), (4.5, 11.5));
        }
        Icon::Hide => line((3.5, 8.0), (12.5, 8.0)),
        Icon::Maximize => {
            p.rect_stroke(Rect::from_min_max(g(r, 3.5, 3.5), g(r, 12.5, 12.5)), 1.0, st, egui::StrokeKind::Middle);
        }
        Icon::Restore => {
            // The default size: a smaller window in front of the larger one.
            p.add(Shape::line(vec![g(r, 6.0, 5.5), g(r, 6.0, 3.5), g(r, 12.5, 3.5), g(r, 12.5, 10.0), g(r, 10.5, 10.0)], st));
            p.rect_stroke(Rect::from_min_max(g(r, 3.5, 6.0), g(r, 10.0, 12.5)), 1.0, st, egui::StrokeKind::Middle);
        }
        Icon::Resume => {
            let green = tint(palette().ok);
            p.rect_filled(Rect::from_min_max(g(r, 2.5, 3.0), g(r, 4.5, 13.0)), 0.5 * s, green);
            p.add(Shape::convex_polygon(vec![g(r, 6.5, 3.0), g(r, 14.0, 8.0), g(r, 6.5, 13.0)], green, Stroke::NONE));
        }
        Icon::RunWindow => {
            p.add(Shape::closed_line(vec![g(r, 4.5, 3.0), g(r, 13.0, 8.0), g(r, 4.5, 13.0)], st));
        }
        Icon::Run => {
            p.add(Shape::convex_polygon(vec![g(r, 4.0, 2.5), g(r, 13.5, 8.0), g(r, 4.0, 13.5)], tint(palette().ok), Stroke::NONE));
        }
        Icon::Debug => {
            // Bug: body, head, legs.
            let green = tint(palette().ok);
            p.add(Shape::ellipse_filled(g(r, 8.0, 9.5), vec2(3.6 * s, 4.4 * s), green));
            p.circle_filled(g(r, 8.0, 4.2), 2.2 * s, green);
            let ls = Stroke::new(1.2 * s, green);
            for (y, dy) in [(7.5, -1.5), (10.0, 0.0), (12.3, 1.5)] {
                p.line_segment([g(r, 4.6, y), g(r, 1.8, y + dy)], ls);
                p.line_segment([g(r, 11.4, y), g(r, 14.2, y + dy)], ls);
            }
            p.line_segment([g(r, 8.0, 5.8), g(r, 8.0, 13.6)], Stroke::new(1.0 * s, palette().editor_bg));
        }
        Icon::Stop => {
            p.rect_filled(Rect::from_min_max(g(r, 3.0, 3.0), g(r, 13.0, 13.0)), 1.5 * s, tint(palette().danger));
        }
        Icon::StepOver => {
            // Arc over a dot, arrow pointing down-right.
            p.add(Shape::line(arc(r, 8.0, 9.0, 5.0, 180.0, 360.0), st));
            arrow_head(p, g(r, 13.0, 10.5), vec2(0.0, 1.0), 3.2 * s, c);
            p.circle_filled(g(r, 8.0, 13.0), 1.7 * s, c);
        }
        Icon::StepInto => {
            line((8.0, 1.5), (8.0, 9.0));
            arrow_head(p, g(r, 8.0, 10.5), vec2(0.0, 1.0), 3.4 * s, c);
            p.circle_filled(g(r, 8.0, 13.6), 1.7 * s, c);
        }
        Icon::StepOut => {
            line((8.0, 11.0), (8.0, 4.5));
            arrow_head(p, g(r, 8.0, 1.8), vec2(0.0, -1.0), 3.4 * s, c);
            p.circle_filled(g(r, 8.0, 13.6), 1.7 * s, c);
        }
        Icon::Pause => {
            p.rect_filled(Rect::from_min_max(g(r, 4.0, 3.0), g(r, 6.8, 13.0)), 0.6 * s, c);
            p.rect_filled(Rect::from_min_max(g(r, 9.2, 3.0), g(r, 12.0, 13.0)), 0.6 * s, c);
        }
        Icon::RunToCursor => {
            line((2.0, 8.0), (9.0, 8.0));
            arrow_head(p, g(r, 10.5, 8.0), vec2(1.0, 0.0), 3.4 * s, c);
            line((13.5, 3.0), (13.5, 13.0));
        }
        Icon::Breakpoints => {
            let red = tint(palette().breakpoint);
            p.circle_filled(g(r, 6.0, 6.0), 3.6 * s, red);
            p.circle_filled(g(r, 10.5, 10.5), 3.6 * s, red);
            p.circle_stroke(g(r, 10.5, 10.5), 3.6 * s, Stroke::new(1.0 * s, palette().panel));
        }
        Icon::Search => {
            p.circle_stroke(g(r, 7.0, 7.0), 4.3 * s, st);
            line((10.2, 10.2), (13.8, 13.8));
        }
        Icon::Sun => {
            p.circle_filled(g(r, 8.0, 8.0), 3.0 * s, c);
            for i in 0..8 {
                let a = (i as f32 * 45.0f32).to_radians();
                let (x, y) = (a.cos(), a.sin());
                line((8.0 + 5.0 * x, 8.0 + 5.0 * y), (8.0 + 6.8 * x, 8.0 + 6.8 * y));
            }
        }
        Icon::Moon => {
            p.circle_filled(g(r, 8.0, 8.0), 5.8 * s, c);
            p.circle_filled(g(r, 10.8, 5.6), 5.0 * s, palette().panel);
        }
        Icon::Folder => {
            let fill = if palette().dark { Color32::from_rgb(0x8C, 0x91, 0xA8) } else { Color32::from_rgb(0x8C, 0x93, 0xA6) };
            p.add(Shape::convex_polygon(
                vec![g(r, 1.5, 3.0), g(r, 6.0, 3.0), g(r, 7.5, 4.5), g(r, 14.5, 4.5), g(r, 14.5, 13.0), g(r, 1.5, 13.0)],
                Color32::TRANSPARENT,
                Stroke::new(1.2 * s, fill),
            ));
            line((1.5, 6.5), (14.5, 6.5));
        }
        Icon::Terminal => {
            p.rect_stroke(Rect::from_min_max(g(r, 1.5, 2.5), g(r, 14.5, 13.5)), 1.5 * s, st, egui::StrokeKind::Inside);
            p.add(Shape::line(vec![g(r, 4.0, 6.0), g(r, 6.5, 8.0), g(r, 4.0, 10.0)], st));
            line((8.0, 10.5), (11.5, 10.5));
        }
        Icon::Refresh => {
            p.add(Shape::line(arc(r, 8.0, 8.0, 5.0, -60.0, 230.0), st));
            arrow_head(p, g(r, 10.5, 3.6), vec2(1.0, 0.3), 3.0 * s, c);
        }
        Icon::Agent => {
            // Four-point sparkles = two thin diamonds each (a star isn't convex).
            let sparkle = |cx: f32, cy: f32, rad: f32| {
                let k = rad * 0.3;
                p.add(Shape::convex_polygon(vec![g(r, cx, cy - rad), g(r, cx + k, cy), g(r, cx, cy + rad), g(r, cx - k, cy)], c, Stroke::NONE));
                p.add(Shape::convex_polygon(vec![g(r, cx - rad, cy), g(r, cx, cy - k), g(r, cx + rad, cy), g(r, cx, cy + k)], c, Stroke::NONE));
            };
            sparkle(7.0, 9.0, 6.2);
            sparkle(13.0, 3.3, 2.6);
        }
        Icon::History => {
            p.circle_stroke(g(r, 8.0, 8.0), 5.8 * s, st);
            line((8.0, 4.5), (8.0, 8.0));
            line((8.0, 8.0), (10.5, 9.8));
        }
        Icon::Http => {
            // A globe: outline, equator, and a meridian ellipse.
            p.circle_stroke(g(r, 8.0, 8.0), 5.8 * s, st);
            line((2.4, 8.0), (13.6, 8.0));
            let pts: Vec<Pos2> = (0..=24)
                .map(|i| {
                    let a = i as f32 / 24.0 * std::f32::consts::TAU;
                    g(r, 8.0 + 2.6 * a.cos(), 8.0 + 5.8 * a.sin())
                })
                .collect();
            p.add(egui::Shape::line(pts, st));
        }
        Icon::Database => {
            // A cylinder: top ellipse, sides, bottom arc, a middle band.
            let ell = |cy: f32, full: bool| -> Vec<Pos2> {
                let n = 20;
                (0..=n)
                    .filter_map(|i| {
                        let a = i as f32 / n as f32 * std::f32::consts::TAU;
                        let (x, y) = (8.0 + 5.2 * a.cos(), cy + 1.8 * a.sin());
                        (full || a.sin() >= -0.01).then(|| g(r, x, y))
                    })
                    .collect()
            };
            p.add(egui::Shape::closed_line(ell(3.8, true), st));
            p.add(egui::Shape::line(ell(8.0, false), st));
            p.add(egui::Shape::line(ell(12.2, false), st));
            line((2.8, 3.8), (2.8, 12.2));
            line((13.2, 3.8), (13.2, 12.2));
        }
        Icon::Prompt => {
            p.rect_stroke(Rect::from_min_max(g(r, 1.5, 2.5), g(r, 14.5, 13.5)), 1.5 * s, st, egui::StrokeKind::Middle);
            line((4.5, 6.0), (7.0, 8.0));
            line((7.0, 8.0), (4.5, 10.0));
            line((8.5, 10.5), (11.5, 10.5));
        }
        Icon::Container => {
            for (x0, y0, x1, y1) in [(1.5, 8.5, 7.5, 13.5), (8.5, 8.5, 14.5, 13.5), (5.0, 2.5, 11.0, 7.5)] {
                p.rect_stroke(Rect::from_min_max(g(r, x0, y0), g(r, x1, y1)), 0.8 * s, st, egui::StrokeKind::Middle);
                let w = (x1 - x0) / 3.0;
                for i in 1..3 {
                    let x = x0 + w * i as f32;
                    line((x, y0 + 1.5), (x, y1 - 1.5));
                }
            }
        }
        Icon::Server => {
            for y in [2.5, 9.0] {
                p.rect_stroke(Rect::from_min_max(g(r, 2.5, y), g(r, 13.5, y + 4.5)), 1.2 * s, st, egui::StrokeKind::Middle);
                p.circle_filled(g(r, 5.2, y + 2.25), 0.9 * s, c);
                line((8.5, y + 2.25), (11.5, y + 2.25));
            }
        }
        Icon::Events => {
            // A log: bullets and lines.
            for y in [4.0, 8.0, 12.0] {
                p.circle_filled(g(r, 3.0, y), 1.1 * s, c);
                line((6.0, y), (13.5, y));
            }
        }
        Icon::Plus => {
            line((8.0, 2.5), (8.0, 13.5));
            line((2.5, 8.0), (13.5, 8.0));
        }
        Icon::Copy => {
            // Two overlapping sheets.
            p.rect_stroke(Rect::from_min_max(g(r, 5.5, 5.5), g(r, 13.5, 13.5)), 1.5 * s, st, egui::StrokeKind::Middle);
            p.add(Shape::line(vec![g(r, 3.0, 10.5), g(r, 2.5, 10.5), g(r, 2.5, 2.5), g(r, 10.5, 2.5), g(r, 10.5, 3.0)], st));
        }
        Icon::Trash => {
            line((3.0, 4.0), (13.0, 4.0));
            line((6.5, 4.0), (6.5, 2.5));
            line((6.5, 2.5), (9.5, 2.5));
            line((9.5, 2.5), (9.5, 4.0));
            p.add(Shape::line(vec![g(r, 4.5, 4.5), g(r, 5.2, 13.5), g(r, 10.8, 13.5), g(r, 11.5, 4.5)], st));
        }
        Icon::Locate => {
            p.circle_stroke(g(r, 8.0, 8.0), 4.8 * s, st);
            p.circle_filled(g(r, 8.0, 8.0), 1.6 * s, c);
            line((8.0, 0.8), (8.0, 3.6));
            line((8.0, 12.4), (8.0, 15.2));
            line((0.8, 8.0), (3.6, 8.0));
            line((12.4, 8.0), (15.2, 8.0));
        }
        // IntelliJ's: chevrons opening apart (expand) / closing in (collapse).
        Icon::ExpandAll => {
            p.add(Shape::line(vec![g(r, 4.5, 6.5), g(r, 8.0, 3.0), g(r, 11.5, 6.5)], st));
            p.add(Shape::line(vec![g(r, 4.5, 9.5), g(r, 8.0, 13.0), g(r, 11.5, 9.5)], st));
        }
        Icon::CollapseAll => {
            p.add(Shape::line(vec![g(r, 4.5, 2.5), g(r, 8.0, 6.0), g(r, 11.5, 2.5)], st));
            p.add(Shape::line(vec![g(r, 4.5, 13.5), g(r, 8.0, 10.0), g(r, 11.5, 13.5)], st));
        }
        Icon::More => {
            for y in [3.5, 8.0, 12.5] {
                p.circle_filled(g(r, 8.0, y), 1.3 * s, c);
            }
        }
        Icon::Check => {
            p.add(Shape::line(vec![g(r, 3.0, 8.5), g(r, 6.5, 12.0), g(r, 13.0, 4.5)], Stroke::new(1.7 * s.max(0.9), c)));
        }
        Icon::Warning => {
            p.add(Shape::closed_line(vec![g(r, 8.0, 1.8), g(r, 14.6, 13.8), g(r, 1.4, 13.8)], st));
            line((8.0, 6.2), (8.0, 9.6));
            p.circle_filled(g(r, 8.0, 11.7), 0.9 * s, c);
        }
        Icon::Error => {
            p.circle_filled(g(r, 8.0, 8.0), 6.6 * s, c);
            p.line_segment([g(r, 8.0, 4.3), g(r, 8.0, 9.0)], Stroke::new(1.7 * s, Color32::WHITE));
            p.circle_filled(g(r, 8.0, 11.6), 1.0 * s, Color32::WHITE);
        }
        Icon::Pending => {
            for i in 0..8 {
                let a = (i as f32 * 45.0f32).to_radians();
                p.circle_filled(g(r, 8.0 + 5.5 * a.cos(), 8.0 + 5.5 * a.sin()), 0.95 * s, c);
            }
        }
        Icon::Dot => {
            p.circle_filled(g(r, 8.0, 8.0), 5.0 * s, c);
        }
        Icon::Bullet => {
            p.circle_filled(g(r, 8.0, 8.0), 2.4 * s, c);
        }
        Icon::BulletHollow => {
            p.circle_stroke(g(r, 8.0, 8.0), 2.3 * s, Stroke::new(1.1 * s.max(0.9), c));
        }
        Icon::BulletSquare => {
            p.rect_filled(Rect::from_center_size(g(r, 8.0, 8.0), vec2(4.4 * s, 4.4 * s)), 0.0, c);
        }
        Icon::CheckboxOff | Icon::CheckboxOn => {
            p.rect_stroke(Rect::from_min_max(g(r, 2.0, 2.0), g(r, 14.0, 14.0)), 2.5 * s, st, egui::StrokeKind::Middle);
            if icon == Icon::CheckboxOn {
                p.add(Shape::line(vec![g(r, 4.8, 8.2), g(r, 7.2, 10.6), g(r, 11.4, 5.6)], st));
            }
        }
        // Lucide-style arrows: a shaft and an open head, like Send.
        Icon::Send | Icon::ArrowUp => {
            p.add(Shape::line(vec![g(r, 8.0, 13.0), g(r, 8.0, 3.0)], st));
            p.add(Shape::line(vec![g(r, 3.5, 7.5), g(r, 8.0, 3.0), g(r, 12.5, 7.5)], st));
        }
        Icon::ArrowDown => {
            line((8.0, 3.0), (8.0, 13.0));
            p.add(Shape::line(vec![g(r, 3.5, 8.5), g(r, 8.0, 13.0), g(r, 12.5, 8.5)], st));
        }
        Icon::ArrowLeft => {
            line((13.0, 8.0), (3.0, 8.0));
            p.add(Shape::line(vec![g(r, 7.5, 3.5), g(r, 3.0, 8.0), g(r, 7.5, 12.5)], st));
        }
        Icon::ArrowRight => {
            line((3.0, 8.0), (13.0, 8.0));
            p.add(Shape::line(vec![g(r, 8.5, 3.5), g(r, 13.0, 8.0), g(r, 8.5, 12.5)], st));
        }
        Icon::Lock => {
            p.rect_stroke(Rect::from_min_max(g(r, 3.0, 7.0), g(r, 13.0, 14.5)), 1.5 * s, st, egui::StrokeKind::Middle);
            let mut shackle = vec![g(r, 5.0, 7.0)];
            shackle.extend(arc(r, 8.0, 5.0, 3.0, 180.0, 360.0));
            shackle.push(g(r, 11.0, 7.0));
            p.add(Shape::line(shackle, st));
            p.circle_filled(g(r, 8.0, 10.7), 1.0 * s, c);
        }
        Icon::Lightbulb => {
            // The bulb is open at the bottom where it meets the base.
            let mut bulb = vec![g(r, 6.0, 11.6)];
            bulb.extend(arc(r, 8.0, 6.2, 4.4, 130.0, 410.0));
            bulb.push(g(r, 10.0, 11.6));
            p.add(Shape::line(bulb, st));
            line((6.0, 11.6), (10.0, 11.6));
            line((6.6, 14.0), (9.4, 14.0));
        }
        Icon::Timer => {
            p.circle_stroke(g(r, 8.0, 9.2), 5.3 * s, st);
            line((8.0, 9.2), (8.0, 6.0));
            line((6.3, 1.8), (9.7, 1.8));
            line((8.0, 1.8), (8.0, 3.9));
        }
        Icon::Minus => line((3.0, 8.0), (13.0, 8.0)),
        Icon::Download => {
            line((8.0, 2.0), (8.0, 10.0));
            p.add(Shape::line(vec![g(r, 4.5, 6.5), g(r, 8.0, 10.0), g(r, 11.5, 6.5)], st));
            p.add(Shape::line(vec![g(r, 2.5, 10.5), g(r, 2.5, 13.5), g(r, 13.5, 13.5), g(r, 13.5, 10.5)], st));
        }
        Icon::Infinity => {
            // Lemniscate of Bernoulli.
            let pts: Vec<Pos2> = (0..48)
                .map(|i| {
                    let t = i as f32 / 48.0 * std::f32::consts::TAU;
                    let d = 1.0 + t.sin() * t.sin();
                    g(r, 8.0 + 6.4 * t.cos() / d, 8.0 + 6.4 * t.sin() * t.cos() / d)
                })
                .collect();
            p.add(Shape::closed_line(pts, st));
        }
        Icon::Exchange => {
            line((2.5, 5.0), (13.0, 5.0));
            p.add(Shape::line(vec![g(r, 10.0, 2.0), g(r, 13.0, 5.0), g(r, 10.0, 8.0)], st));
            line((13.5, 11.0), (3.0, 11.0));
            p.add(Shape::line(vec![g(r, 6.0, 8.0), g(r, 3.0, 11.0), g(r, 6.0, 14.0)], st));
        }
        Icon::Plug => {
            line((5.5, 1.5), (5.5, 5.0));
            line((10.5, 1.5), (10.5, 5.0));
            p.add(Shape::line(vec![g(r, 3.0, 5.0), g(r, 13.0, 5.0), g(r, 13.0, 8.0), g(r, 8.0, 11.5), g(r, 3.0, 8.0), g(r, 3.0, 5.0)], st));
            line((8.0, 11.5), (8.0, 14.5));
        }
    }
}

// ---- Widgets ----

/// Square, borderless 26 px toolbar button like IntelliJ's action buttons.
pub fn icon_button(ui: &mut Ui, icon: Icon, tip: &str, enabled: bool) -> Response {
    icon_button_sized(ui, icon, tip, enabled, false, 26.0)
}

/// [`icon_button`] with an explicit size and a "selected" (toggled-on) state.
/// Disabled buttons only sense hover, so their tooltip still shows.
pub fn icon_button_sized(ui: &mut Ui, icon: Icon, tip: &str, enabled: bool, selected: bool, size: f32) -> Response {
    let resp = icon_button_impl(ui, icon, None, tip, enabled, selected, size);
    if !tip.is_empty() { resp.on_hover_text(tip) } else { resp }
}

/// A borderless icon button in a fixed colour (a red warning mark…). `name`
/// is the accessible name only: add the tooltip (text or UI) to the response.
pub fn icon_button_colored(ui: &mut Ui, icon: Icon, color: Color32, name: &str) -> Response {
    icon_button_impl(ui, icon, Some(color), name, true, false, 26.0)
}

fn icon_button_impl(ui: &mut Ui, icon: Icon, color: Option<Color32>, tip: &str, enabled: bool, selected: bool, size: f32) -> Response {
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(vec2(size, size), sense);
    let pal = palette();
    if selected {
        ui.painter().rect_filled(rect, 5.0, if pal.dark { pal.selection } else { Color32::from_rgb(0xDF, 0xE1, 0xE5) });
    } else if enabled && resp.hovered() {
        ui.painter().rect_filled(rect, 5.0, if pal.dark { pal.current_line } else { Color32::from_rgb(0xEB, 0xEC, 0xF0) });
    }
    let fg = color.unwrap_or_else(|| ui.visuals().text_color());
    let c = if enabled { fg } else { fg.gamma_multiply(0.35) };
    let inner = Rect::from_center_size(rect.center(), vec2(16.0, 16.0));
    paint_ex(ui.painter(), inner, icon, c, enabled);
    // A name for screen readers (AccessKit) — and for UI tests that find the
    // button by what it does.
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, tip));
    resp
}

/// A framed button with one of the chrome icons before its text (the same
/// icon as everywhere else — e.g. Debug for every language).
pub fn icon_text_button(ui: &mut Ui, icon: Icon, color: Color32, text: &str, enabled: bool) -> Response {
    let resp = ui.add_enabled(enabled, egui::Button::new(format!("      {text}")));
    let r = Rect::from_min_size(resp.rect.min + vec2(7.0, (resp.rect.height() - 14.0) / 2.0), vec2(14.0, 14.0));
    paint_ex(ui.painter(), r, icon, if enabled { color } else { color.gamma_multiply(0.4) }, enabled);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, text));
    resp
}

/// An icon as an egui [`egui::Atom`], to put inside any atom-based widget
/// (`Button`, `selectable_label`, `menu_button`, `checkbox`…) next to its
/// text: `ui.button((chrome::atom(Icon::ArrowUp, None, 12.0), "3"))`.
/// `color: None` follows the widget's text colour (dimmed when disabled).
/// The widget's accessible name is its text only, so an icon-only widget needs
/// its own `widget_info`.
pub fn atom(icon: Icon, color: Option<Color32>, size: f32) -> egui::Atom<'static> {
    egui::Atom::paint(vec2(size, size), move |ui, a| paint(ui.painter(), a.rect, icon, color.unwrap_or(a.fallback_text_color)))
}

/// A framed button showing only an icon, for rows of ordinary buttons
/// ("−  100%  +  Fit"). `tip` is its tooltip and accessible name.
pub fn framed_icon_button(ui: &mut Ui, icon: Icon, tip: &str, enabled: bool) -> Response {
    let resp = ui.add_enabled(enabled, egui::Button::new(atom(icon, None, 13.0)));
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, tip));
    resp.on_hover_text(tip)
}

/// A lone icon (a status mark…) of `size` points. `name` is what screen
/// readers and UI tests see; hover text can be added to the response.
pub fn icon(ui: &mut Ui, icon: Icon, color: Color32, size: f32, name: &str) -> Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
    paint(ui.painter(), rect, icon, color);
    if !name.is_empty() {
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, name));
    }
    resp
}

/// A row of a picker (a dropdown's list): a state icon, the text, then its
/// figures (muted). Used by Events and Run, so both read alike.
pub fn status_row(ui: &mut Ui, selected: bool, indent: f32, icon: Icon, color: Color32, text: &str, after: &str) -> Response {
    let mut job = egui::text::LayoutJob::default();
    let format = |color, size| egui::TextFormat { color, font_id: egui::FontId::proportional(size), ..Default::default() };
    // Room for the icon, painted over the row once it is laid out.
    job.append(text, indent + 16.0, format(ui.visuals().text_color(), 13.0));
    if !after.is_empty() {
        job.append(&format!("   {after}"), 0.0, format(palette().muted, 12.0));
    }
    let r = ui.add(egui::Button::selectable(selected, job).truncate());
    let at = egui::pos2(r.rect.left() + ui.spacing().button_padding.x + indent + 6.0, r.rect.center().y);
    paint(ui.painter(), Rect::from_center_size(at, vec2(11.0, 11.0)), icon, color);
    r
}

/// An icon followed by a (wrapping) label, sized to the text's line height:
/// "[tick] connected (12 ms)", "[bulb] Add an index on …". Returns the label's
/// response (its text is the accessible name; add hover text to it).
pub fn icon_label(ui: &mut Ui, icon: Icon, color: Color32, text: impl Into<egui::RichText>) -> Response {
    let text = text.into();
    let row_h = ui.fonts_mut(|f| text.font_height(f, ui.style()));
    let size = (row_h * 0.75).round();
    // One line: centred like a plain label next to buttons. Wrapping: the icon
    // stays by the first line.
    let width = egui::WidgetText::from(text.clone()).into_galley(ui, Some(egui::TextWrapMode::Extend), f32::INFINITY, egui::TextStyle::Body).size().x;
    let one_line = width + size + 5.0 <= ui.available_width();
    let body = |ui: &mut Ui| {
        ui.spacing_mut().item_spacing.x = 5.0;
        let (r, _) = ui.allocate_exact_size(vec2(size, row_h), Sense::hover());
        paint(ui.painter(), Rect::from_center_size(r.center(), vec2(size, size)), icon, color);
        ui.add(egui::Label::new(text).wrap())
    };
    if one_line { ui.horizontal(body).inner } else { ui.horizontal_top(body).inner }
}

/// A bulleted list (drawn bullets, wrapping lines), e.g. the reasons in a tooltip.
pub fn bullets<S: AsRef<str>>(ui: &mut Ui, items: impl IntoIterator<Item = S>, color: Color32) {
    for it in items {
        icon_label(ui, Icon::Bullet, color, egui::RichText::new(it.as_ref()).color(color));
    }
}

/// Small coloured badge standing in for IntelliJ's file-type icons.
pub fn file_badge(p: &Painter, r: Rect, name: &str) {
    // Languages / tools with a logo (Devicon); SQL / PL/SQL files: the database glyph.
    if let Some(l) = crate::icons::logo_for_file(name) {
        crate::icons::paint_logo(p, r.shrink(0.5), l);
        return;
    }
    let ext = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    if matches!(ext.as_str(), "sql" | "pks" | "pkb" | "pck" | "prc" | "fnc" | "trg" | "plsql" | "pls" | "ddl") {
        crate::icons::paint_glyph(p, r, crate::icons::Glyph::Database, Color32::from_rgb(0x3E, 0xA3, 0xA0));
        return;
    }
    let (fill, letter) = match ext.as_str() {
        "java" => (Color32::from_rgb(0x3D, 0x8B, 0xE8), "C"),
        "kt" | "kts" => (Color32::from_rgb(0x8E, 0x6C, 0xEF), "K"),
        "cs" | "csx" => (Color32::from_rgb(0x7B, 0x3F, 0x9E), "C#"),
        "fs" | "fsx" => (Color32::from_rgb(0x37, 0x8B, 0xBA), "F#"),
        "py" => (Color32::from_rgb(0x3B, 0x77, 0xA8), "Py"),
        "go" => (Color32::from_rgb(0x00, 0x9C, 0xC4), "Go"),
        "sln" => (Color32::from_rgb(0x7B, 0x3F, 0x9E), "S"),
        // Symbol badges (drawn below, not taken from a font).
        "http" | "rest" => (Color32::from_rgb(0x2E, 0x9E, 0x5B), "*"),
        "csproj" | "fsproj" | "props" | "targets" => (Color32::from_rgb(0xE0, 0x8A, 0x2E), "<>"),
        "xml" | "pom" | "xsd" | "wsdl" => (Color32::from_rgb(0xE0, 0x8A, 0x2E), "<>"),
        "html" | "xhtml" | "jsp" => (Color32::from_rgb(0xE0, 0x6A, 0x2E), "H"),
        "properties" | "conf" | "ini" | "env" => (Color32::from_rgb(0x7E, 0x87, 0x99), "P"),
        "yml" | "yaml" => (Color32::from_rgb(0xC2, 0x4A, 0x6B), "Y"),
        "sql" => (Color32::from_rgb(0x3E, 0xA3, 0xA0), "S"),
        "json" => (Color32::from_rgb(0xB0, 0x8A, 0x1E), "{}"),
        "log" | "out" => (Color32::from_rgb(0x8C, 0x8C, 0x8C), "*"),
        "md" => (Color32::from_rgb(0x4F, 0x7C, 0xA8), "M"),
        "sh" | "bat" | "cmd" | "ps1" => (Color32::from_rgb(0x5A, 0x9A, 0x4C), ">"),
        "gradle" => (Color32::from_rgb(0x2C, 0x8C, 0x7C), "G"),
        "rs" => (Color32::from_rgb(0xC0, 0x6A, 0x3A), "R"),
        _ => (Color32::from_rgb(0x9A, 0xA0, 0xAC), ""),
    };
    let c = r.center();
    if letter.is_empty() {
        // Generic document.
        let d = Rect::from_center_size(c, vec2(r.width() * 0.62, r.height() * 0.8));
        p.rect_stroke(d, 1.5, Stroke::new(1.2, fill), egui::StrokeKind::Inside);
        return;
    }
    // Source files of class-based languages: a round badge (like IntelliJ's class icon).
    if matches!(ext.as_str(), "java" | "kt" | "kts" | "cs" | "csx" | "fs" | "fsx") {
        p.circle_filled(c, r.width() * 0.45, fill);
    } else {
        p.rect_filled(Rect::from_center_size(c, r.size() * 0.88), 3.0, fill);
    }
    // Symbol badges: a white icon instead of letters (⇄ / ≡ would depend on the font).
    if letter == "*" {
        let i = if matches!(ext.as_str(), "http" | "rest") { Icon::Exchange } else { Icon::Menu };
        paint(p, Rect::from_center_size(c, r.size() * 0.72), i, Color32::WHITE);
        return;
    }
    let size = if letter.chars().count() > 1 { r.height() * 0.5 } else { r.height() * 0.62 };
    p.text(c + vec2(0.0, 0.5), Align2::CENTER_CENTER, letter, FontId::proportional(size), Color32::WHITE);
}

/// Width in points of `text` laid out on one line in `font`.
pub fn text_width(ui: &Ui, text: &str, font: &FontId) -> f32 {
    ui.fonts_mut(|f| f.layout_no_wrap(text.to_string(), font.clone(), Color32::WHITE).size().x)
}

/// A stable colour for a name (services, sessions…), readable on both themes.
pub fn name_color(name: &str) -> Color32 {
    const P: [Color32; 8] = [
        Color32::from_rgb(0x2F, 0x7F, 0xD8), Color32::from_rgb(0xC2, 0x4E, 0x8B), Color32::from_rgb(0x2E, 0x9E, 0x5B),
        Color32::from_rgb(0xD9, 0x7A, 0x2B), Color32::from_rgb(0x8E, 0x5C, 0xD9), Color32::from_rgb(0x1F, 0x9E, 0xA8),
        Color32::from_rgb(0xB5, 0x8B, 0x00), Color32::from_rgb(0xD0, 0x4A, 0x3C),
    ];
    let h = name.bytes().fold(0u32, |h, b| h.wrapping_mul(31).wrapping_add(b as u32));
    P[(h % P.len() as u32) as usize]
}

/// Consume a key pressed with exactly these modifiers. egui's
/// `consume_shortcut` ignores extra Shift / Alt, so ⇧⌘F would also be ⌘F and
/// ⇧F8 also F8; shortcuts that differ only by those keys need this.
pub fn consume_exact(i: &mut egui::InputState, m: egui::Modifiers, k: egui::Key) -> bool {
    let mut hit = false;
    i.events.retain(|e| {
        if !hit && matches!(e, egui::Event::Key { key, pressed: true, modifiers, .. } if *key == k && modifiers.matches_exact(m)) {
            hit = true;
            return false;
        }
        true
    });
    hit
}

#[cfg(test)]
mod tests {
    /// Symbol characters must not be used as icons in the UI's strings: they
    /// come from the OS font, so they differ per platform (or show as boxes).
    /// Draw an [`super::Icon`] instead. (Comments may mention them; theme.rs
    /// checks the bundled fonts' coverage and is skipped.)
    #[test]
    fn no_font_glyphs_as_icons() {
        // ✓ ✗ ✕ ⚠ ● ◌ ◦ ▪ ▾ ▲ ▶ ☐ ☑ ⬇ ⟳ ⇄ ≡ │ ↳ 🔒 💡 ⏱ (escaped, so this line passes).
        const ICONS: &str = "\u{2713}\u{2717}\u{2715}\u{26a0}\u{25cf}\u{25cc}\u{25e6}\u{25aa}\u{25be}\u{25b2}\u{25b6}\u{2610}\u{2611}\u{2b07}\u{27f3}\u{21c4}\u{2261}\u{2502}\u{21b3}\u{1f512}\u{1f4a1}\u{23f1}";
        fn walk(dir: &std::path::Path, out: &mut Vec<String>) {
            for e in std::fs::read_dir(dir).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    walk(&p, out);
                } else if p.extension().is_some_and(|x| x == "rs") && !p.ends_with("theme.rs") {
                    for (n, line) in std::fs::read_to_string(&p).unwrap().lines().enumerate() {
                        let code = line.trim_start();
                        if !code.starts_with("//") && code.chars().any(|c| ICONS.contains(c)) {
                            out.push(format!("{}:{}: {}", p.display(), n + 1, code));
                        }
                    }
                }
            }
        }
        let mut hits = vec![];
        walk(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut hits);
        assert!(hits.is_empty(), "draw these with chrome::Icon:\n{}", hits.join("\n"));
    }
}

/// What comes before a menu row's text, so it lines up with the menu's other rows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Lead {
    /// The menu has no icon column: the text starts at the left.
    Text,
    /// The menu has an icon column, empty on this row.
    Gap,
    /// An icon in the icon column, in this colour.
    Icon(Icon, Color32),
}

/// A menu row that opens a submenu, drawn like the menu's other rows (as in
/// IntelliJ and macOS): no frame, the text where theirs is (`lead`), the
/// arrow at the right edge, the whole row lit while hovered or open. The
/// submenu opens on hover or a click. Every submenu in kernway is one of
/// these. Must be inside a menu (an egui menu, or a `Ui` marked `UiKind::Menu`).
pub fn submenu_row<R>(ui: &mut Ui, lead: Lead, label: &str, content: impl FnOnce(&mut Ui) -> R) -> Response {
    let arrow = 10.0;
    let shown = if lead == Lead::Text { label.to_string() } else { format!("      {label}") };
    // One frameless button as wide as the menu, like the menu's other rows,
    // so its text sits where theirs does; an empty right atom takes the
    // slack, keeping the text at the left.
    let font = egui::TextStyle::Button.resolve(ui.style());
    let natural = ui.painter().layout_no_wrap(shown.clone(), font, Color32::WHITE).size();
    let pad = ui.spacing().button_padding;
    let w = (natural.x + pad.x * 2.0 + arrow + 18.0).max(ui.min_rect().width());
    let bg = ui.painter().add(Shape::Noop);
    let button = egui::Button::new(shown.as_str()).frame(false).right_text("").min_size(vec2(w, 0.0));
    let resp = ui.add(button);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::MenuItem, true, label));
    let rect = resp.rect;
    let popup = egui::containers::menu::SubMenu::new().show(ui, &resp, content);
    let hovered = ui.ctx().pointer_hover_pos().is_some_and(|p| rect.contains(p));
    if hovered || popup.is_some() {
        ui.painter().set(bg, Shape::rect_filled(rect, ui.visuals().widgets.hovered.corner_radius, ui.visuals().widgets.hovered.weak_bg_fill));
    }
    if let Lead::Icon(i, c) = lead {
        paint(ui.painter(), Rect::from_min_size(pos2(rect.min.x + 2.0, rect.center().y - 7.0), vec2(14.0, 14.0)), i, c);
    }
    paint(ui.painter(), Rect::from_min_size(pos2(rect.max.x - arrow - 6.0, rect.center().y - arrow / 2.0), vec2(arrow, arrow)), Icon::ChevronRight, ui.visuals().text_color());
    resp
}

/// A unified diff, coloured: additions green, deletions red, hunks blue.
pub fn diff_view(ui: &mut egui::Ui, d: &str) {
    let pal = crate::theme::palette();
    let (add, del, hunk) = if pal.dark {
        (Color32::from_rgb(0x7E, 0xC6, 0x99), Color32::from_rgb(0xE8, 0x8A, 0x8A), Color32::from_rgb(0x7A, 0xA6, 0xE0))
    } else {
        (Color32::from_rgb(0x1E, 0x7B, 0x3E), Color32::from_rgb(0xB4, 0x2B, 0x2B), Color32::from_rgb(0x2F, 0x5F, 0xB0))
    };
    let (add_bg, del_bg) = (add.gamma_multiply(0.12), del.gamma_multiply(0.12));
    egui::ScrollArea::both().id_salt("git-diff").auto_shrink([false, false]).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        if d.trim().is_empty() {
            ui.label(egui::RichText::new("No change to show (binary file, or only a rename).").color(pal.muted));
        }
        for l in d.lines().take(20_000) {
            let (c, bg) = if l.starts_with("+++") || l.starts_with("---") || l.starts_with("diff ") || l.starts_with("index ") {
                (pal.muted, None)
            } else if l.starts_with('+') {
                (add, Some(add_bg))
            } else if l.starts_with('-') {
                (del, Some(del_bg))
            } else if l.starts_with("@@") {
                (hunk, None)
            } else {
                (ui.visuals().text_color(), None)
            };
            // The band goes under the text: reserve its place in the paint order first.
            let slot = ui.painter().add(egui::Shape::Noop);
            let r = ui.add(egui::Label::new(egui::RichText::new(if l.is_empty() { " " } else { l }).monospace().color(c)).extend());
            if let Some(bg) = bg {
                let row = egui::Rect::from_min_max(r.rect.min, egui::pos2(ui.max_rect().max.x.max(r.rect.max.x), r.rect.max.y));
                ui.painter().set(slot, egui::Shape::rect_filled(row, 0.0, bg));
            }
        }
    });
}

/// Clickable "widget" (project selector / run configuration) like the New UI toolbar.
/// A dropdown of the main toolbar (project, Run/Debug configuration), as
/// IntelliJ draws them: lead icon, the current choice, a chevron. `name`
/// says what it chooses; screen readers and flows see a combo box with
/// that name and `text` as its value, like `egui::ComboBox`.
pub fn toolbar_widget(ui: &mut egui::Ui, name: &str, lead: impl FnOnce(&egui::Painter, egui::Rect), text: &str) -> egui::Response {
    let font = egui::FontId::proportional(13.0);
    let tw = text_width(ui, text, &font);
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(tw + 52.0, 28.0), egui::Sense::click());
    let pal = palette();
    if resp.hovered() {
        ui.painter().rect_filled(rect, 5.0, if pal.dark { pal.current_line } else { Color32::from_rgb(0xDF, 0xE1, 0xE5) });
    }
    lead(ui.painter(), egui::Rect::from_min_size(rect.min + egui::vec2(6.0, 6.0), egui::vec2(16.0, 16.0)));
    let col = ui.visuals().text_color();
    let galley = ui.fonts_mut(|f| f.layout_no_wrap(text.to_string(), font.clone(), col));
    let ty = rect.center().y - galley.size().y / 2.0;
    ui.painter().galley(egui::pos2(rect.min.x + 28.0, ty), galley, col);
    paint(
        ui.painter(),
        egui::Rect::from_min_size(egui::pos2(rect.max.x - 20.0, rect.center().y - 6.0), egui::vec2(12.0, 12.0)),
        Icon::ChevronDown,
        pal.muted,
    );
    resp.widget_info(|| {
        let mut info = egui::WidgetInfo::labeled(egui::Role::ComboBox, true, name);
        info.current_text_value = Some(text.to_string());
        info
    });
    resp
}

/// A dropdown of a tool window's toolbar (beside icon buttons and a filter
/// field): framed like the field, as tall as it, the current choice (cut
/// with "…" past `max_w`), a chevron — the look of [`toolbar_widget`], not
/// egui's small combo box. `placeholder`: `text` is a hint (nothing of this
/// dropdown is chosen), drawn muted. `name` says what it chooses (screen
/// readers and flows see a combo box with that name and `text` as value).
/// Open its list with `egui::Popup::menu(&response)`.
pub fn dropdown(ui: &mut egui::Ui, name: &str, text: &str, placeholder: bool, max_w: f32) -> egui::Response {
    let pal = palette();
    let font = egui::FontId::proportional(13.0);
    let col = if placeholder { pal.muted } else { ui.visuals().text_color() };
    let mut job = egui::text::LayoutJob::single_section(text.to_string(), egui::TextFormat::simple(font, col));
    job.wrap = egui::text::TextWrapping::truncate_at_width(max_w);
    let galley = ui.fonts_mut(|f| f.layout_job(job));
    let h = ui.spacing().interact_size.y.max(24.0);
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(galley.size().x + 34.0, h), egui::Sense::click());
    let open = egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&resp));
    let v = ui.visuals();
    let (fill, stroke) = if open || resp.hovered() { (v.widgets.hovered.weak_bg_fill, v.widgets.hovered.bg_stroke) } else { (v.extreme_bg_color, v.widgets.inactive.bg_stroke) };
    ui.painter().rect(rect, v.widgets.inactive.corner_radius, fill, stroke, egui::StrokeKind::Inside);
    ui.painter().galley(egui::pos2(rect.min.x + 10.0, rect.center().y - galley.size().y / 2.0), galley, col);
    paint(ui.painter(), egui::Rect::from_min_size(egui::pos2(rect.max.x - 20.0, rect.center().y - 6.0), egui::vec2(12.0, 12.0)), Icon::ChevronDown, pal.muted);
    resp.widget_info(|| {
        let mut info = egui::WidgetInfo::labeled(egui::Role::ComboBox, true, name);
        info.current_text_value = Some(text.to_string());
        info
    });
    resp
}

/// A row of a [`dropdown`]'s list: a tick before the chosen one, like
/// kernway's menus.
pub fn dropdown_row(ui: &mut egui::Ui, text: &str, chosen: bool) -> egui::Response {
    let r = ui.add(egui::Button::new(format!("      {text}")).frame(false));
    if chosen {
        paint(ui.painter(), egui::Rect::from_min_size(r.rect.min + egui::vec2(2.0, (r.rect.height() - 14.0) / 2.0), egui::vec2(14.0, 14.0)), Icon::Check, ui.visuals().text_color());
    }
    r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, chosen, text));
    r
}

/// A shortcut as macOS / Windows write it ("⇧⌘K", "Ctrl+Shift+K"), for
/// menus and tooltips of the core and of modules.
pub fn shortcut_text(m: egui::Modifiers, k: egui::Key) -> String {
    let key = k.name();
    if cfg!(target_os = "macos") {
        let mut s = String::new();
        if m.ctrl && !m.mac_cmd && !m.command {
            s.push('⌃');
        }
        if m.alt {
            s.push('⌥');
        }
        if m.shift {
            s.push('⇧');
        }
        if m.mac_cmd || m.command {
            s.push('⌘');
        }
        s + key
    } else {
        let mut parts = vec![];
        if m.ctrl || m.command {
            parts.push("Ctrl");
        }
        if m.alt {
            parts.push("Alt");
        }
        if m.shift {
            parts.push("Shift");
        }
        parts.push(key);
        parts.join("+")
    }
}
