#!/bin/sh
# Keep only the newest build of this repository's own crates in target/.
#
# Cargo never removes an old build: every change of code, flags or test target
# leaves another copy (target/<profile>/build/<crate>/<hash>/), and a day of
# work filled 50 GB. For each of our crates this keeps the latest build (every
# copy written within 2 hours of its newest one: one build writes the app, the
# library and each test) and removes the older ones. Third-party crates stay,
# so the next build stays fast; removing a copy still in use only means Cargo
# compiles it again.
#
#   scripts/prune-target.sh [target dir]      (default: target)
set -e
cd "$(dirname "$0")/.."
TARGET="${1:-target}"
# Not under a build: it would lose crates it is about to link ("can't find
# crate"). Several sessions share this folder and queue their builds on
# target/.one-build; so does this. (KERNWAY_BUILD_LOCKED=1: the caller holds it.)
if [ -z "${KERNWAY_BUILD_LOCKED:-}" ] && [ -x /usr/bin/lockf ] && [ -d "$TARGET" ]; then
  echo "target/: pruning once no build holds $TARGET/.one-build" >&2
  KERNWAY_BUILD_LOCKED=1 exec /usr/bin/lockf -k "$TARGET/.one-build" sh "scripts/$(basename "$0")" "$@"
fi
KEEP_WINDOW="${KERNWAY_PRUNE_WINDOW:-7200}"   # seconds before the newest copy that still count as "this build"
mtime() { stat -f %m "$1" 2>/dev/null || stat -c %Y "$1"; }
# Our crates: this repository, its crates/, and any project built on it that
# shares this target dir (its crate names in KERNWAY_PRUNE_ALSO).
OURS="kernway-studio $(ls crates 2>/dev/null) ${KERNWAY_PRUNE_ALSO:-}"
freed=0
for build in "$TARGET"/*/build "$TARGET"/*/*/build; do
  [ -d "$build" ] || continue
  for crate in $OURS; do
    dir="$build/$crate"
    [ -d "$dir" ] || continue
    newest=0
    for h in "$dir"/*/; do
      [ -d "$h" ] || continue
      t=$(mtime "$h"); [ "$t" -gt "$newest" ] && newest=$t
    done
    for h in "$dir"/*/; do
      [ -d "$h" ] || continue
      t=$(mtime "$h")
      if [ $((newest - t)) -gt $KEEP_WINDOW ]; then
        kb=$(du -sk "$h" | cut -f1); freed=$((freed + kb))
        rm -rf "$h"
      fi
    done
  done
done
# Incremental state: one folder per crate, flags and test target, never reused
# once those changed. Those untouched for a day go.
for inc in "$TARGET"/*/incremental "$TARGET"/*/*/incremental; do
  [ -d "$inc" ] || continue
  for h in "$inc"/*/; do
    [ -d "$h" ] || continue
    if [ $(($(date +%s) - $(mtime "$h"))) -gt 86400 ]; then
      kb=$(du -sk "$h" | cut -f1); freed=$((freed + kb))
      rm -rf "$h"
    fi
  done
done
echo "target/: old builds of our crates removed ($((freed / 1024)) MB freed)"
