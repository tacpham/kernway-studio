//! Pictures (PNG, JPEG, GIF, WebP, BMP, ICO) open in a tab of their own:
//! the picture, fitted to the tab or at its real size, with its size in
//! pixels and on disk. Not in the text editor, which would show the bytes
//! as garbage. When the file changes on disk (a screenshot taken again),
//! the tab shows the new picture.

use super::App;
use eframe::egui;
use std::path::Path;

/// The owner of a picture's tab: the core draws it (no module has this id).
pub(super) const OWNER: &str = "image";

/// Is this file a picture kernway shows? By its first bytes (a `.png` that is
/// really text stays text).
pub(super) fn is_image(head: &[u8]) -> bool {
    head.starts_with(b"\x89PNG\r\n\x1a\n")
        || head.starts_with(&[0xff, 0xd8, 0xff])
        || head.starts_with(b"GIF87a")
        || head.starts_with(b"GIF89a")
        || (head.len() >= 12 && &head[..4] == b"RIFF" && &head[8..12] == b"WEBP")
        // BMP: its info header's size is one of the known ones.
        || (head.starts_with(b"BM") && head.len() >= 18 && [12, 40, 52, 56, 64, 108, 124].contains(&u32::from_le_bytes([head[14], head[15], head[16], head[17]])))
        // ICO: reserved 0, type 1, at least one picture.
        || (head.len() >= 6 && head[..4] == [0, 0, 1, 0] && u16::from_le_bytes([head[4], head[5]]) > 0)
}

/// How a picture is shown, kept per tab.
#[derive(Clone, Copy, Default)]
struct View {
    /// At its real size (one pixel per point); else fitted to the tab.
    actual: bool,
    /// When the file was last read: a newer one is read again.
    modified: Option<std::time::SystemTime>,
}

impl App {
    /// Draw the picture tab at `i`.
    pub(super) fn image_tab(&mut self, i: usize, ui: &mut egui::Ui) {
        let Some((id, path)) = self.tabs.get(i).and_then(|t| Some((t.id, t.path.clone()?))) else { return };
        let pal = crate::theme::palette();
        let key = egui::Id::unique(("image-view", id));
        let mut view: View = ui.data(|d| d.get_temp(key)).unwrap_or_default();
        let uri = file_uri(&path);
        let meta = std::fs::metadata(&path).ok();
        let modified = meta.as_ref().and_then(|m| m.modified().ok());
        if view.modified.is_some() && modified != view.modified {
            ui.ctx().forget_image(&uri);
        }
        view.modified = modified;
        let poll = ui.ctx().try_load_texture(&uri, egui::TextureOptions::LINEAR, egui::SizeHint::default());
        ui.horizontal(|ui| {
            ui.add_space(6.0);
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            ui.label(egui::RichText::new(name).strong());
            if let Ok(egui::load::TexturePoll::Ready { texture }) = &poll {
                ui.label(egui::RichText::new(format!("{} × {} px", texture.size.x as u32, texture.size.y as u32)).color(pal.muted));
            }
            if let Some(m) = &meta {
                ui.label(egui::RichText::new(size_text(m.len())).color(pal.muted));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.selectable_label(view.actual, "100%").on_hover_text("Real size: one pixel per point").clicked() {
                    view.actual = true;
                }
                if ui.selectable_label(!view.actual, "Fit").on_hover_text("Fitted to the tab").clicked() {
                    view.actual = false;
                }
            });
        });
        ui.separator();
        match poll {
            Ok(egui::load::TexturePoll::Ready { texture }) => {
                egui::ScrollArea::both().auto_shrink([false, false]).show(ui, |ui| {
                    let avail = ui.available_size();
                    // A picture's pixel is a point, as in a browser.
                    let size = if view.actual { texture.size } else { fit(texture.size, avail) };
                    // Centred in the tab.
                    let pad = ((avail - size) / 2.0).max(egui::Vec2::ZERO);
                    ui.add_space(pad.y);
                    ui.horizontal(|ui| {
                        ui.add_space(pad.x);
                        let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
                        checkers(ui.painter(), rect, pal);
                        egui::Image::from_texture(texture).paint_at(ui, rect);
                    });
                });
            }
            Ok(egui::load::TexturePoll::Pending { .. }) => {
                ui.centered_and_justified(|ui| ui.spinner());
            }
            Err(e) => {
                ui.centered_and_justified(|ui| ui.label(egui::RichText::new(format!("This picture cannot be shown: {e}")).color(pal.muted)));
            }
        }
        ui.data_mut(|d| d.insert_temp(key, view));
    }
}

/// `file://` and the path, as egui's file loader reads it.
fn file_uri(p: &Path) -> String {
    format!("file://{}", p.to_string_lossy().replace('\\', "/"))
}

/// The picture's size fitted into `avail`: never larger than it is.
fn fit(size: egui::Vec2, avail: egui::Vec2) -> egui::Vec2 {
    if size.x <= 0.0 || size.y <= 0.0 {
        return egui::Vec2::ZERO;
    }
    let k = (avail.x / size.x).min(avail.y / size.y).min(1.0).max(0.0);
    size * k
}

fn size_text(n: u64) -> String {
    match n {
        n if n >= 1 << 20 => format!("{:.1} MB", n as f64 / (1 << 20) as f64),
        n if n >= 1 << 10 => format!("{:.1} KB", n as f64 / (1 << 10) as f64),
        n => format!("{n} bytes"),
    }
}

/// A checkerboard under the picture: its transparent parts show as such.
fn checkers(p: &egui::Painter, rect: egui::Rect, pal: &crate::theme::Palette) {
    let s = 8.0;
    p.rect_filled(rect, 0.0, pal.editor_bg);
    let c = pal.muted.gamma_multiply(0.15);
    let (nx, ny) = ((rect.width() / s).ceil() as i32, (rect.height() / s).ceil() as i32);
    for y in 0..ny {
        for x in (y % 2..nx).step_by(2) {
            let r = egui::Rect::from_min_size(rect.min + egui::vec2(x as f32 * s, y as f32 * s), egui::vec2(s, s)).intersect(rect);
            p.rect_filled(r, 0.0, c);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Purpose: pictures are told by their first bytes. Expected: PNG, JPEG,
    /// GIF, WebP, BMP and ICO headers are pictures; text, a PDF, an
    /// executable and empty files are not.
    #[test]
    fn a_picture_is_told_by_its_bytes() {
        let bmp = [b"BM".as_slice(), &[0; 12], &40u32.to_le_bytes()].concat();
        for h in [b"\x89PNG\r\n\x1a\n\0\0".as_slice(), &[0xff, 0xd8, 0xff, 0xe0], b"GIF89a..", b"RIFF\x10\0\0\0WEBPVP8 ", &bmp, &[0, 0, 1, 0, 1, 0]] {
            assert!(is_image(h), "{h:?}");
        }
        for h in [b"hello world".as_slice(), b"%PDF-1.7", b"\x7fELF\x02\x01", b"", b"BMW is a car brand", &[0, 0, 1, 0, 0, 0]] {
            assert!(!is_image(h), "{h:?}");
        }
    }

    /// Purpose: a picture fits the tab without growing. Expected: a large
    /// one shrinks keeping its shape; a small one stays as it is.
    #[test]
    fn a_picture_fits_without_growing() {
        assert_eq!(fit(egui::vec2(2000.0, 1000.0), egui::vec2(500.0, 500.0)), egui::vec2(500.0, 250.0));
        assert_eq!(fit(egui::vec2(100.0, 50.0), egui::vec2(500.0, 500.0)), egui::vec2(100.0, 50.0));
        assert_eq!(size_text(2048), "2.0 KB");
    }
}
