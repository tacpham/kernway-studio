#!/bin/sh
# Build kernway for THIS machine (macOS / Linux), tuned for its OS + CPU.
#
#   scripts/build.sh              -> optimised for this exact CPU (fastest, run here only)
#   scripts/build.sh --portable   -> same OS/arch, safe baseline CPU (to copy to other machines)
#
# Output: dist/kernway
#
# Packaging another build of kernway (a binary that embeds kernway as a
# library, with modules of its own) the same way:
#   KERNWAY_BIN=<its release binary>   skip building, bundle that binary
#   KERNWAY_APP_NAME="…"               the app's name   (default: Kernway Studio)
#   KERNWAY_BUNDLE_ID=…                its bundle id    (default: dev.kernway.studio)
#   KERNWAY_EXTRA_BINS="<a> <b>"       more programs put beside kernway in the app (signed with it)
set -e
cd "$(dirname "$0")/.."

MODE=native
[ "$1" = "--portable" ] && MODE=portable

# Map this host to a Rust target triple plus the "portable" baseline CPU:
#   apple-m1  - every Apple Silicon Mac
#   x86-64-v2 - SSE4.2/POPCNT, i.e. practically any x86-64 CPU from the last ~15 years
#   generic   - plain ARMv8-A for Linux arm64
OS=$(uname -s)
ARCH=$(uname -m)
case "$OS-$ARCH" in
  Darwin-arm64)               TARGET=aarch64-apple-darwin;      BASE=apple-m1 ;;
  Darwin-x86_64)              TARGET=x86_64-apple-darwin;       BASE=x86-64-v2 ;;
  Linux-x86_64)               TARGET=x86_64-unknown-linux-gnu;  BASE=x86-64-v2 ;;
  Linux-aarch64|Linux-arm64)  TARGET=aarch64-unknown-linux-gnu; BASE=generic ;;
  *) echo "Unsupported platform: $OS-$ARCH" >&2; exit 1 ;;
esac

if [ "$MODE" = native ]; then CPU=native; else CPU=$BASE; fi
FLAGS="-C target-cpu=$CPU"

if [ "$OS" = Linux ]; then
  # Faster linking when available (no runtime effect).
  if command -v mold >/dev/null 2>&1; then FLAGS="$FLAGS -C link-arg=-fuse-ld=mold"
  elif command -v ld.lld >/dev/null 2>&1; then FLAGS="$FLAGS -C link-arg=-fuse-ld=lld"; fi
fi
if [ "$OS" = Darwin ]; then
  # Run on the oldest macOS the toolchain supports for this arch.
  export MACOSX_DEPLOYMENT_TARGET=$([ "$ARCH" = arm64 ] && echo 11.0 || echo 10.13)
fi

BIN="${KERNWAY_BIN:-}"
if [ -z "$BIN" ]; then
  echo "kernway: $TARGET  cpu=$CPU  ($MODE)"
  rustup target add "$TARGET" >/dev/null 2>&1 || true
  # Separate target dir per mode so switching modes doesn't rebuild everything.
  RUSTFLAGS="$RUSTFLAGS $FLAGS" CARGO_TARGET_DIR="target/$MODE" \
    cargo build --release --target "$TARGET"
  BIN="target/$MODE/$TARGET/release/kernway"
fi
APP_NAME="${KERNWAY_APP_NAME:-Kernway Studio}"
BUNDLE_ID="${KERNWAY_BUNDLE_ID:-dev.kernway.studio}"

# Only the newest build of our crates stays in target/ (Cargo keeps every old one).
sh scripts/prune-target.sh || true

# Every built-in module must still be what its author signed: after changing
# one, re-sign it (`kernway module sign-builtin`, from the repository root).
"$BIN" module verify --strict || {
  echo "kernway: a built-in module is not signed as built — run: kernway module sign-builtin" >&2
  exit 1
}

mkdir -p dist
if [ -z "${KERNWAY_BIN:-}" ]; then
  # Replace (not overwrite) the binary: on macOS, overwriting a signed executable
  # in place leaves a stale code-signature cache and the new binary is SIGKILLed.
  rm -f dist/kernway
  cp "$BIN" dist/kernway
  ls -lh dist/kernway | awk '{print "dist/kernway  " $5}'
fi

if [ "$OS" = Darwin ]; then
  # macOS app bundle: Finder, the Dock (also before launch / when pinned),
  # Cmd-Tab and Spotlight take the icon and name from here.
  APP="dist/$APP_NAME.app"
  VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
  rm -rf "$APP"
  mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
  cp "$BIN" "$APP/Contents/MacOS/kernway"
  for extra in ${KERNWAY_EXTRA_BINS:-}; do
    cp "$extra" "$APP/Contents/MacOS/"
  done
  cp assets/brand/kernway.icns "$APP/Contents/Resources/kernway.icns"
  cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleName</key><string>$APP_NAME</string>
  <key>CFBundleDisplayName</key><string>$APP_NAME</string>
  <key>CFBundleIdentifier</key><string>$BUNDLE_ID</string>
  <key>CFBundleExecutable</key><string>kernway</string>
  <key>CFBundleIconFile</key><string>kernway</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$VERSION</string>
  <key>CFBundleVersion</key><string>$VERSION</string>
  <key>LSMinimumSystemVersion</key><string>$MACOSX_DEPLOYMENT_TARGET</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSDocumentsFolderUsageDescription</key><string>kernway studio opens the projects you keep in Documents.</string>
  <key>NSDesktopFolderUsageDescription</key><string>kernway studio opens the projects you keep on the Desktop.</string>
  <key>NSDownloadsFolderUsageDescription</key><string>kernway studio opens the projects you keep in Downloads.</string>
  <!-- Finder's Open With: text and code files (and folders, as projects).
       Alternate rank: listed, never taking over as the default by itself. -->
  <key>CFBundleDocumentTypes</key>
  <array>
    <dict>
      <key>CFBundleTypeName</key><string>Text and source code</string>
      <key>CFBundleTypeRole</key><string>Editor</string>
      <key>LSHandlerRank</key><string>Alternate</string>
      <key>LSItemContentTypes</key>
      <array>
        <string>public.text</string>
        <string>public.plain-text</string>
        <string>public.source-code</string>
        <string>public.script</string>
        <string>public.shell-script</string>
        <string>public.xml</string>
        <string>public.json</string>
        <string>public.yaml</string>
        <string>public.comma-separated-values-text</string>
        <string>public.log</string>
        <string>net.daringfireball.markdown</string>
      </array>
    </dict>
    <dict>
      <key>CFBundleTypeName</key><string>Files kernway edits</string>
      <key>CFBundleTypeRole</key><string>Editor</string>
      <key>LSHandlerRank</key><string>Alternate</string>
      <key>CFBundleTypeExtensions</key>
      <array>
        <string>http</string><string>rest</string><string>sql</string><string>pks</string><string>pkb</string><string>pck</string>
        <string>xsd</string><string>xsl</string><string>xslt</string><string>wsdl</string><string>properties</string><string>env</string>
        <string>kt</string><string>kts</string><string>gradle</string><string>groovy</string><string>java</string><string>rs</string>
        <string>go</string><string>cs</string><string>ts</string><string>tsx</string><string>toml</string><string>ini</string><string>conf</string>
      </array>
    </dict>
    <dict>
      <key>CFBundleTypeName</key><string>Folder (as a project)</string>
      <key>CFBundleTypeRole</key><string>Editor</string>
      <key>LSHandlerRank</key><string>Alternate</string>
      <key>LSItemContentTypes</key><array><string>public.folder</string></array>
    </dict>
  </array>
</dict></plist>
PLIST
  # macOS remembers privacy answers (e.g. "access your Documents folder") per
  # code signature. An ad-hoc signature changes with every build, so macOS asks
  # again after each rebuild. A stable identity keeps the answer: set
  # KERNWAY_SIGN_IDENTITY, or create the local one once with
  # scripts/make-dev-cert.sh. Ad-hoc otherwise (Apple Silicon needs a signature).
  SIGN_ID="${KERNWAY_SIGN_IDENTITY:-}"
  if [ -z "$SIGN_ID" ] && security find-identity -v -p codesigning 2>/dev/null | grep -q '"kernway studio dev"'; then
    SIGN_ID="kernway studio dev"
  fi
  # The extra programs first: a bundle's signature covers what it holds already signed.
  for extra in ${KERNWAY_EXTRA_BINS:-}; do
    f="$APP/Contents/MacOS/$(basename "$extra")"
    codesign --force --sign "${SIGN_ID:--}" "$f" >/dev/null 2>&1 || codesign --force --sign - "$f" >/dev/null 2>&1 || true
  done
  if [ -n "$SIGN_ID" ] && codesign --force --sign "$SIGN_ID" "$APP" >/dev/null 2>&1; then
    echo "signed with: $SIGN_ID"
  else
    codesign --force --sign - "$APP" >/dev/null 2>&1 || true
    echo "ad-hoc signed: macOS will ask for folder access again after each build (see scripts/make-dev-cert.sh)"
  fi
  # Tell Launch Services now (Finder's Open With lists it without a first launch).
  LSREG=/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister
  [ -x "$LSREG" ] && "$LSREG" -f "$APP" >/dev/null 2>&1 || true
  echo "$APP"
fi
