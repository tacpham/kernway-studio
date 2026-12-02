#!/bin/sh
# Download the fonts kernway studio ships (run once; the files are kept in
# assets/fonts and embedded by src/theme.rs, so builds need no network and
# the UI never depends on the fonts of the machine it runs on).
# All under the SIL Open Font License 1.1 (assets/fonts/OFL-*.txt).
#   Inter 4.1             UI text (IntelliJ's New UI font)
#   JetBrains Mono        code (already in the repository)
#   Noto Sans Symbols 2   arrows and symbols the two lack
#   Noto Sans Math        math arrows / brackets
#   Noto Emoji            monochrome emoji (instanced at weight 400 from the
#                         variable font: needs Python 3 with fontTools)
# Each file is checked against the SHA-256 kernway was tested with.
set -e
cd "$(dirname "$0")/.."
TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT
GF=https://github.com/google/fonts/raw/main/ofl
curl -sfL -o "$TMP/inter.zip" https://github.com/rsms/inter/releases/download/v4.1/Inter-4.1.zip
unzip -q -o -d "$TMP" "$TMP/inter.zip" extras/ttf/Inter-Regular.ttf LICENSE.txt
cp "$TMP/extras/ttf/Inter-Regular.ttf" assets/fonts/
cp "$TMP/LICENSE.txt" assets/fonts/OFL-Inter.txt
curl -sfL -o assets/fonts/NotoSansSymbols2-Regular.ttf "$GF/notosanssymbols2/NotoSansSymbols2-Regular.ttf"
curl -sfL -o assets/fonts/OFL-NotoSansSymbols2.txt "$GF/notosanssymbols2/OFL.txt"
curl -sfL -o assets/fonts/NotoSansMath-Regular.ttf "$GF/notosansmath/NotoSansMath-Regular.ttf"
curl -sfL -o assets/fonts/OFL-NotoSansMath.txt "$GF/notosansmath/OFL.txt"
curl -sfL -o "$TMP/emoji.ttf" "$GF/notoemoji/NotoEmoji%5Bwght%5D.ttf"
curl -sfL -o assets/fonts/OFL-NotoEmoji.txt "$GF/notoemoji/OFL.txt"
python3 -I -c "
import sys
from fontTools.ttLib import TTFont
from fontTools.varLib import instancer
instancer.instantiateVariableFont(TTFont(sys.argv[1]), {'wght': 400}).save(sys.argv[2])
" "$TMP/emoji.ttf" assets/fonts/NotoEmoji-Regular.ttf
shasum -a 256 -c <<SUMS
40d692fce188e4471e2b3cba937be967878f631ad3ebbbdcd587687c7ebe0c82  assets/fonts/Inter-Regular.ttf
7d5fb73b7ca67a6798101741f5d280a3d016a56a197afcd4199dbb57b4b82a21  assets/fonts/NotoSansSymbols2-Regular.ttf
3f495fe933c06786e4d5f6d86b8ee70b6753a68ee3b9d87528726de0f6e2c47d  assets/fonts/NotoSansMath-Regular.ttf
0aab807ff5104f2529751ccd22b81871c9bd686262a8d76fe1b6b9b98c7dd9bc  assets/fonts/NotoEmoji-Regular.ttf
e6fd0d7e91550b3ed2b735d4312474362c4716edc4fc0577a0f61ed782d5aed1  assets/fonts/JetBrainsMono-Regular.ttf
SUMS
