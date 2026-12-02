#!/bin/sh
# Download the icon sets kernway studio ships (run once; the files are kept in
# assets/icons, so builds need no network):
#   * Lucide (ISC)  — UI and database-object glyphs, monochrome: stroke set to
#     white so the app tints them with the theme colour.
#   * Devicon (MIT) — language / database / tool logos, in their own colours.
# Licences: THIRD-PARTY-NOTICES.md.
set -e
cd "$(dirname "$0")/.."
LUCIDE=0.460.0
DEVICON=2.16.0
mkdir -p assets/icons/ui assets/icons/lang
for n in database plug folder folder-open table eye layers package square-play square-function zap hash corner-down-right shapes \
         rectangle-horizontal key-round link list-tree network play fast-forward route gauge hammer check undo-2 \
         file-search git-fork arrow-up-right arrow-down-left refresh-cw plus copy file-code scroll-text unplug \
         git-branch git-commit-horizontal history file-diff download upload \
         globe mouse-pointer-click camera repeat timer circle-check terminal container server braces \
         message-square-text bug workflow split; do
  curl -sfL "https://cdn.jsdelivr.net/npm/lucide-static@$LUCIDE/icons/$n.svg" \
    | sed -e 's/currentColor/#ffffff/g' -e '/<!--/d' > "assets/icons/ui/$n.svg"
done
for n in java kotlin csharp python go rust javascript typescript html5 css3 json xml yaml markdown bash docker \
         mysql oracle postgresql sqlite maven gradle dotnetcore spring apachekafka redis mongodb microsoftsqlserver \
         swift c cplusplus objectivec sass less; do
  for v in original plain original-wordmark plain-wordmark; do
    if curl -sfL "https://cdn.jsdelivr.net/npm/devicon@$DEVICON/icons/$n/$n-$v.svg" -o "assets/icons/lang/$n.svg"; then break; fi
  done
done
# Newer Devicon release for icons 2.16 lacks (same MIT licence).
curl -sfL "https://cdn.jsdelivr.net/npm/devicon@2.18.0/icons/nasm/nasm-original.svg" -o assets/icons/lang/nasm.svg
curl -sfL "https://cdn.jsdelivr.net/npm/lucide-static@$LUCIDE/LICENSE" > assets/icons/ui/LICENSE
curl -sfL "https://cdn.jsdelivr.net/npm/devicon@$DEVICON/LICENSE" > assets/icons/lang/LICENSE
ls assets/icons/ui assets/icons/lang | wc -l
