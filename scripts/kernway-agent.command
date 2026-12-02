#!/usr/bin/env bash
# macOS double-click entry point (Finder runs .command files in Terminal).
# Everything happens in kernway-agent.sh — shared with Linux.
exec "$(cd "$(dirname "$0")" && pwd)/kernway-agent.sh" "$@"
