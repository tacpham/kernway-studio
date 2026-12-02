//! Regenerate the OS icon files from the logo defined in code (`src/brand.rs`):
//!
//!     cargo run --example export_icons -- <out-dir>
//!
//! writes `<out-dir>/png/kernway-<size>.png` (full tile, for Windows / Linux)
//! and `<out-dir>/mac/kernway-<size>.png` (tile inset to ~80 % like every
//! macOS app icon, so it does not look oversized next to other Dock icons).
//! `scripts/make-icons.sh` turns them into `assets/brand/kernway.ico` and
//! `assets/brand/kernway.icns`, which the builds embed. Run it again only if
//! the logo changes.

use std::{fs::File, io::BufWriter, path::Path};

fn save(path: &Path, size: u32, rgba: &[u8]) {
    let mut enc = png::Encoder::new(BufWriter::new(File::create(path).expect("create png")), size, size);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header().and_then(|mut w| w.write_image_data(rgba)).expect("write png");
}

fn main() {
    let out = std::env::args().nth(1).expect("usage: export_icons <out-dir>");
    let out = Path::new(&out);
    for dir in ["png", "mac"] {
        std::fs::create_dir_all(out.join(dir)).unwrap();
    }
    for size in [16, 24, 32, 48, 64, 128, 256, 512, 1024] {
        save(&out.join(format!("png/kernway-{size}.png")), size, &kernway::brand::icon_rgba(size));
        save(&out.join(format!("mac/kernway-{size}.png")), size, &kernway::brand::icon_rgba_mac(size));
    }
}
