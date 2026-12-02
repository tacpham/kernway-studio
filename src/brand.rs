//! The kernway logo and slogan — defined once, in code.
//!
//! The mark is a minimal lowercase **k** whose upper arm points at a red
//! **breakpoint dot**: the first letter of the name doubles as the symbol of
//! what the editor is for. The geometry below is the single source of truth
//! and matches `assets/brand/logo.svg` (100 × 100 design units):
//!
//! * tile: rounded square, radius 24, `#1E1F22`
//! * stem `(33,22)→(33,78)`, leg `(38,58)→(66,78)`, arm `(38,58)→(49,48)`:
//!   round-capped strokes, width 11, `#F4F4F5`
//! * dot: centre `(64,34)`, radius 11, `#E55765` (the breakpoint red)
//!
//! Two renderers use it:
//! * [`paint_logo`] draws it with egui shapes (welcome screen; crisp at any
//!   zoom because it is vector);
//! * [`icon_rgba`] rasterises it into an RGBA buffer for the window / Dock /
//!   taskbar icon. It evaluates a signed distance per pixel, which gives exact
//!   anti-aliasing without pulling in an SVG or image crate.

use eframe::egui::{self, Color32, Pos2, Rect, Stroke};

/// Product name shown to people (window title, welcome screen). The binary,
/// the `.kernway/` folder, the settings directory and the MCP server keep the
/// short name `kernway`, so existing setups keep working.
pub const NAME: &str = "Kernway Studio";

static SHOWN_NAME: std::sync::OnceLock<&'static str> = std::sync::OnceLock::new();

/// The name this build shows: [`NAME`], or the one a program embedding
/// kernway gave with [`set_name`] (its own edition's name).
/// A development build says so ("… Dev"): next to the installed app, the
/// person tells the two apart by their title and menu bar.
pub fn name() -> &'static str {
    SHOWN_NAME.get().copied().unwrap_or(if cfg!(debug_assertions) { "Kernway Studio Dev" } else { NAME })
}

/// For a program built on kernway (`kernway::cli::main` after its own
/// modules): the name its window shows. Call it before `cli::main`; later
/// calls are ignored.
pub fn set_name(name: &'static str) {
    let _ = SHOWN_NAME.set(name);
}
pub const SLOGAN: &str = "One studio for the whole flow.";

const TILE: [u8; 3] = [0x1E, 0x1F, 0x22];
const INK: [u8; 3] = [0xF4, 0xF4, 0xF5];
const DOT: [u8; 3] = [0xE5, 0x57, 0x65];
const TILE_RADIUS: f32 = 24.0;
const STROKE: f32 = 11.0;
const STROKES: [((f32, f32), (f32, f32)); 3] = [((33.0, 22.0), (33.0, 78.0)), ((38.0, 58.0), (66.0, 78.0)), ((38.0, 58.0), (49.0, 48.0))];
const DOT_C: (f32, f32) = (64.0, 34.0);
const DOT_R: f32 = 11.0;

pub fn dot_color() -> Color32 {
    Color32::from_rgb(DOT[0], DOT[1], DOT[2])
}

// ---------------------------------------------------------------- vector (egui)

/// Paint the logo into `rect` (square; the shorter side is used).
pub fn paint_logo(painter: &egui::Painter, rect: Rect) {
    let side = rect.width().min(rect.height());
    let origin = rect.center() - egui::vec2(side, side) / 2.0;
    let s = side / 100.0;
    let p = |(x, y): (f32, f32)| -> Pos2 { origin + egui::vec2(x * s, y * s) };
    let tile = Rect::from_min_size(origin, egui::vec2(side, side));
    painter.rect_filled(tile, TILE_RADIUS * s, Color32::from_rgb(TILE[0], TILE[1], TILE[2]));
    let ink = Color32::from_rgb(INK[0], INK[1], INK[2]);
    for (a, b) in STROKES {
        // Round caps = a line plus a disc at each end.
        painter.line_segment([p(a), p(b)], Stroke::new(STROKE * s, ink));
        painter.circle_filled(p(a), STROKE * s / 2.0, ink);
        painter.circle_filled(p(b), STROKE * s / 2.0, ink);
    }
    painter.circle_filled(p(DOT_C), DOT_R * s, dot_color());
}

/// Logo + name + slogan, centred horizontally — the welcome screen header.
pub fn hero(ui: &mut egui::Ui, logo_size: f32) {
    ui.vertical_centered(|ui| {
        let (r, _) = ui.allocate_exact_size(egui::vec2(logo_size, logo_size), egui::Sense::hover());
        paint_logo(ui.painter(), r);
        ui.add_space(14.0);
        // "Kernway" in full ink, the rest ("Studio", "Studio …") muted — the K mark stays the hero.
        let big = egui::FontId::proportional(36.0);
        let shown = name();
        let (word, rest) = shown.split_once(' ').unwrap_or((shown, ""));
        let mut name = egui::text::LayoutJob::default();
        name.append(word, 0.0, egui::TextFormat::simple(big.clone(), ui.visuals().strong_text_color()));
        if !rest.is_empty() {
            name.append(&format!(" {rest}"), 0.0, egui::TextFormat::simple(big, ui.visuals().weak_text_color()));
        }
        ui.label(name);
        // "One studio for the whole flow" + a red full stop echoing the breakpoint dot.
        let muted = ui.visuals().weak_text_color();
        let font = egui::FontId::proportional(16.0);
        let mut job = egui::text::LayoutJob::default();
        let (body, stop) = SLOGAN.split_at(SLOGAN.len() - 1);
        job.append(body, 0.0, egui::TextFormat::simple(font.clone(), muted));
        job.append(stop, 0.0, egui::TextFormat::simple(font, dot_color()));
        ui.label(job);
    });
}

// ---------------------------------------------------------------- raster (window icon)

fn dist_segment(p: (f32, f32), a: (f32, f32), b: (f32, f32)) -> f32 {
    let (px, py, ax, ay, bx, by) = (p.0, p.1, a.0, a.1, b.0, b.1);
    let (dx, dy) = (bx - ax, by - ay);
    let t = (((px - ax) * dx + (py - ay) * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0);
    ((px - ax - t * dx).powi(2) + (py - ay - t * dy).powi(2)).sqrt()
}

/// Signed distance to a rounded square covering 0..100.
fn dist_tile(p: (f32, f32)) -> f32 {
    let h = 50.0 - TILE_RADIUS;
    let (qx, qy) = ((p.0 - 50.0).abs() - h, (p.1 - 50.0).abs() - h);
    let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
    outside + qx.max(qy).min(0.0) - TILE_RADIUS
}

/// The logo as straight (non-premultiplied) RGBA, `size × size` pixels.
pub fn icon_rgba(size: u32) -> Vec<u8> {
    let scale = 100.0 / size as f32; // design units per pixel
    // Coverage of a shape from its signed distance (in design units): a 1-pixel ramp.
    let cover = |d: f32| (0.5 - d / scale).clamp(0.0, 1.0);
    let mut out = Vec::with_capacity((size * size * 4) as usize);
    for y in 0..size {
        for x in 0..size {
            let p = ((x as f32 + 0.5) * scale, (y as f32 + 0.5) * scale);
            let alpha = cover(dist_tile(p));
            let ink = STROKES.iter().map(|(a, b)| cover(dist_segment(p, *a, *b) - STROKE / 2.0)).fold(0.0, f32::max);
            let dot = cover(((p.0 - DOT_C.0).powi(2) + (p.1 - DOT_C.1).powi(2)).sqrt() - DOT_R);
            // Layer: tile, then ink, then dot (each "over" the previous).
            let mut c = TILE.map(|v| v as f32);
            for (layer, k) in [(INK, ink), (DOT, dot)] {
                for i in 0..3 {
                    c[i] = c[i] * (1.0 - k) + layer[i] as f32 * k;
                }
            }
            out.extend_from_slice(&[c[0] as u8, c[1] as u8, c[2] as u8, (alpha * 255.0) as u8]);
        }
    }
    out
}

/// Window / Dock / taskbar icon.
/// The logo drawn `inner` pixels wide, centred on a transparent `size` canvas.
pub fn icon_rgba_inset(size: u32, inner: u32) -> Vec<u8> {
    let logo = icon_rgba(inner);
    let off = (size - inner) / 2;
    let mut out = vec![0u8; (size * size * 4) as usize];
    for y in 0..inner {
        let src = (y * inner * 4) as usize;
        let dst = (((y + off) * size + off) * 4) as usize;
        out[dst..dst + (inner * 4) as usize].copy_from_slice(&logo[src..src + (inner * 4) as usize]);
    }
    out
}

/// macOS icon at `size`: Apple's grid puts the rounded tile in the middle
/// 824 of 1024 px (~80 %) with transparent margin; a tile that fills the whole
/// canvas looks bigger than every other icon in the Dock.
pub fn icon_rgba_mac(size: u32) -> Vec<u8> {
    icon_rgba_inset(size, (size * 824 / 1024).max(1))
}

/// Window / Dock / taskbar icon. Windows and Linux draw the full tile (their
/// taskbars add the spacing themselves); macOS gets Apple's inset grid.
pub fn icon() -> egui::IconData {
    const SIZE: u32 = 512;
    let rgba = if cfg!(target_os = "macos") { icon_rgba_mac(SIZE) } else { icon_rgba(SIZE) };
    egui::IconData { rgba, width: SIZE, height: SIZE }
}

#[cfg(test)]
mod tests {
    #[test]
    fn icon_pixels() {
        let n = 100;
        let px = super::icon_rgba(n);
        let at = |x: u32, y: u32| &px[((y * n + x) * 4) as usize..][..4];
        assert_eq!(at(0, 0)[3], 0, "corner outside the rounded tile is transparent");
        assert_eq!(at(10, 50), &[0x1E, 0x1F, 0x22, 255], "tile");
        assert_eq!(at(33, 50), &[0xF4, 0xF4, 0xF5, 255], "stem");
        assert_eq!(at(64, 34), &[0xE5, 0x57, 0x65, 255], "breakpoint dot");
    }
}
