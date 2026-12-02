#!/usr/bin/env bash
# Development loop: rebuild (fast dev profile) and restart kernway every time a
# source file is saved — no install needed. Arguments are passed to kernway,
# so the same folder/file reopens after each restart:
#
#   scripts/dev.sh samples/spring-boot-demo
#
# Why not release builds while developing: `--release` uses thin LTO and one
# codegen unit (≈35 s); the dev profile rebuilds only what changed (≈2–5 s),
# and its dependencies are still optimised (see [profile.dev.package."*"] in
# Cargo.toml) so huge files and the debugger stay smooth.
#
# With `cargo-watch` or `bacon` installed you can use them instead; this script
# only needs bash and cargo.
set -u
cd "$(dirname "$0")/.."
stamp() { find src assets Cargo.toml -type f -newer "$1" 2>/dev/null | head -1; }
marker=$(mktemp)
# macOS: sign each build with the stable "kernway studio dev" identity
# (scripts/make-dev-cert.sh) and a fixed identifier. An ad-hoc signature
# changes with every build, so macOS takes each one for a new program and
# asks again — the Keychain ("kernway wants to use your confidential
# information…") and the privacy prompts alike. With a stable signature,
# "Always Allow" is answered once.
sign_dev() {
  [ "$(uname)" = Darwin ] || return 0
  if security find-identity -v -p codesigning 2>/dev/null | grep -q '"kernway studio dev"'; then
    codesign --force --sign "kernway studio dev" --identifier studio.kernway.dev ./target/debug/kernway >/dev/null 2>&1
  else
    echo "note: no \"kernway studio dev\" signing identity (scripts/make-dev-cert.sh): macOS will ask again after each build"
  fi
}
pid=""
stop() { [ -n "$pid" ] && kill "$pid" 2>/dev/null && wait "$pid" 2>/dev/null; pid=""; }
trap 'stop; rm -f "$marker"; exit 0' INT TERM
while true; do
  touch "$marker"
  start=$(date +%s)
  if cargo build --quiet && sign_dev; then
    echo "▶ built in $(( $(date +%s) - start ))s — starting kernway (Ctrl+C to quit)"
    stop
    ./target/debug/kernway "$@" &
    pid=$!
  else
    echo "✗ build failed — fix the error and save again"
  fi
  # Wait for the next change (poll every 0.5 s; cheap, works on every OS).
  until [ -n "$(stamp "$marker")" ]; do sleep 0.5; done
done
