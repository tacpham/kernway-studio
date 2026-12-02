#!/bin/sh
# Regenerate the icon files the builds embed, from the logo in src/brand.rs:
#   assets/brand/kernway.ico   (Windows .exe resource: Explorer, taskbar, Alt-Tab)
#   assets/brand/kernway.icns  (macOS .app bundle: Finder, Dock, Cmd-Tab)
#   assets/brand/kernway.png   (Linux .desktop icon, 256 px)
# Needs macOS (iconutil) and Python 3 with Pillow. Run only when the logo changes.
set -e
cd "$(dirname "$0")/.."
TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT
cargo run -q --example export_icons -- "$TMP"

# .icns: iconutil wants an .iconset folder with these exact names.
SET="$TMP/kernway.iconset"
mkdir "$SET"
for s in 16 32 128 256 512; do
  cp "$TMP/mac/kernway-$s.png" "$SET/icon_${s}x${s}.png"
  cp "$TMP/mac/kernway-$((s * 2)).png" "$SET/icon_${s}x${s}@2x.png"
done
iconutil -c icns "$SET" -o assets/brand/kernway.icns

# .ico: every size Windows asks for, each rendered natively (not downscaled).
python3 -I - "$TMP/png" assets/brand/kernway.ico <<'EOF'
import sys
from PIL import Image
src, dst = sys.argv[1], sys.argv[2]
sizes = [16, 24, 32, 48, 64, 128, 256]
imgs = [Image.open(f"{src}/kernway-{s}.png") for s in sizes]
imgs[-1].save(dst, format="ICO", sizes=[(s, s) for s in sizes], append_images=imgs[:-1])
EOF

cp "$TMP/png/kernway-256.png" assets/brand/kernway.png
ls -l assets/brand/kernway.ico assets/brand/kernway.icns assets/brand/kernway.png
