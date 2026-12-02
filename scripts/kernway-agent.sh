#!/usr/bin/env bash
# kernway-agent — one click to work with an agent from anywhere (macOS, Linux).
#
#   scripts/kernway-agent.sh [project-folder]
#   scripts/kernway-agent.sh --install-launcher     # Linux: add "kernway agent" to the app menu
#
# Double-click entry points: kernway-agent.command (macOS, opens in Terminal),
# kernway-agent.cmd (Windows, see kernway-agent.ps1), and on Linux the menu
# entry created by --install-launcher.
#
# It:
#   1. makes sure every Claude Code session has kernway's MCP tools (registers
#      them once, user scope);
#   2. starts kernway on the project (the folder given, else the one you opened
#      last in kernway) — or reuses the running window;
#   3. starts Claude Code Remote Control in that folder, with Claude in Chrome,
#      reattaching to your previous conversation when there is one (--continue),
#      otherwise creating a new session.
#
# Then open the Claude app (Code tab) or claude.ai/code on any device and talk
# to it: "build microshop, deploy it, debug why orders are declined". Press
# space in this window for a QR code; Ctrl+C ends Remote Control (kernway keeps
# running).
#
# Options (environment variables):
#   KERNWAY_BIN         kernway executable   (default: <repo>/dist/kernway)
#   KERNWAY_CHROME=0    don't enable Claude in Chrome
#   KERNWAY_PERMISSION  permission mode for new sessions (default, acceptEdits, auto…)
#   KERNWAY_DRY_RUN=1   only print what would run
set -u

here="$(cd "$(dirname "$0")/.." && pwd)"
kernway="${KERNWAY_BIN:-$here/dist/kernway}"
self="$here/scripts/kernway-agent.sh"

# Linux: a desktop entry so the script is one click away in the app menu.
if [ "${1:-}" = "--install-launcher" ]; then
  apps="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
  mkdir -p "$apps"
  cat > "$apps/kernway-agent.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=kernway agent
Comment=kernway + Claude Remote Control (work from the web or your phone)
Exec=$self
Terminal=true
Categories=Development;
DESKTOP
  echo "Added $apps/kernway-agent.desktop"
  exit 0
fi

say() { printf '\033[1m▸ %s\033[0m\n' "$*"; }
# Run a command, or just show it with KERNWAY_DRY_RUN=1.
run() { if [ "${KERNWAY_DRY_RUN:-0}" = "1" ]; then printf '  $ %s\n' "$*"; else "$@"; fi; }
fail() { printf '\033[31m✗ %s\033[0m\n' "$*"; read -r -p "Press Enter to close…" _; exit 1; }

command -v claude >/dev/null 2>&1 || fail "Claude Code is not installed (https://claude.com/claude-code)"
[ -x "$kernway" ] || fail "kernway not found at $kernway — build it with scripts/build.sh (or set KERNWAY_BIN)"

# ---- settings file of kernway (where it remembers the last project)
case "$(uname -s)" in
  Darwin) conf="$HOME/Library/Application Support/kernway" ;;
  *) conf="${XDG_CONFIG_HOME:-$HOME/.config}/kernway" ;;
esac

project="${1:-}"
if [ -z "$project" ] && [ -f "$conf/settings.txt" ]; then
  project="$(sed -n 's/^last_project=//p' "$conf/settings.txt" | head -1)"
fi
[ -n "$project" ] && [ -d "$project" ] || project="$HOME"
project="$(cd "$project" && pwd)"
name="kernway — $(basename "$project")"

# ---- 1. kernway's tools in every Claude Code session (one-time)
if ! claude mcp get kernway >/dev/null 2>&1; then
  say "Registering kernway's MCP tools with Claude Code (user scope)"
  run claude mcp add --scope user --transport stdio kernway -- "$kernway" mcp || fail "claude mcp add failed"
fi

# ---- 2. kernway itself (reuse a running window)
running=""
if [ -f "$conf/automation.json" ]; then
  pid="$(sed -n 's/.*"pid":\([0-9]*\).*/\1/p' "$conf/automation.json")"
  [ -n "$pid" ] && kill -0 "$pid" 2>/dev/null && running="$pid"
fi
if [ -n "$running" ]; then
  say "kernway is already running (pid $running)"
else
  say "Starting kernway on $project"
  # Remote Control runs in this terminal: tell kernway not to start its own.
  if [ "${KERNWAY_DRY_RUN:-0}" = "1" ]; then
    printf '  $ KERNWAY_NO_REMOTE_CONTROL=1 %s %s &\n' "$kernway" "$project"
  else
    KERNWAY_NO_REMOTE_CONTROL=1 nohup "$kernway" "$project" >/dev/null 2>&1 &
  fi
fi

# ---- 3. Claude Code Remote Control, wired to kernway
cd "$project" || fail "cannot enter $project"
flags=()
[ "${KERNWAY_CHROME:-1}" = "0" ] || flags+=(--chrome)
[ -n "${KERNWAY_PERMISSION:-}" ] && flags+=(--permission-mode "$KERNWAY_PERMISSION")

say "Claude Remote Control in $project — open the Claude app (Code) or claude.ai/code"
start=$(date +%s)
run claude remote-control ${flags[@]+"${flags[@]}"} --continue
code=$?
# --continue exits at once when no recent session was recorded here: start a new one.
if [ $code -ne 0 ] && [ $(( $(date +%s) - start )) -lt 10 ]; then
  say "No recent session to continue — starting a new one"
  run claude remote-control ${flags[@]+"${flags[@]}"} --name "$name" --spawn same-dir
fi
say "Remote Control ended. kernway keeps running."
