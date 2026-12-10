#!/usr/bin/env bash
# Run a command with Inter as the sans-serif face, on Linux only. The website's screenshots:
#
#   scripts/ec2/builder.sh run 'screenshots/linux-fonts.sh npm run screenshots'
#
# Why: the screenshots are taken in WebKit, and the app's stack (`--dibs-font` in src/ui/tokens.css)
# is ui-sans-serif, -apple-system, "SF Pro Text", system-ui, sans-serif. On a Mac that is San
# Francisco. On the Linux builder none of the named faces exist and fontconfig answers DejaVu Sans,
# which is a good deal wider: the footer's hints ran off the edge, titles truncated a word early, and
# the pictures read as a Linux app, which Dibs is not. San Francisco is Apple's and licensed for
# Apple platforms only, so it cannot be put on the builder. Inter (SIL Open Font License) is the
# nearest free face in shape and width, and it is what the Linux pictures use. Monospace is left to
# DejaVu Sans Mono, which is the face Menlo was drawn from.
#
# Nothing is installed: Inter goes into a cache directory in $HOME, checked against its published
# zip's SHA-256, and only the command run here sees it, through FONTCONFIG_FILE. On macOS this
# script runs the command unchanged.
set -euo pipefail
[ $# -gt 0 ] || { echo "usage: $0 COMMAND..." >&2; exit 2; }
if [ "$(uname -s)" != Linux ]; then exec "$@"; fi

INTER_VERSION=4.1
INTER_SHA256=9883fdd4a49d4fb66bd8177ba6625ef9a64aa45899767dde3d36aa425756b11e
cache="${XDG_CACHE_HOME:-$HOME/.cache}/dibs-screenshot-fonts/inter-$INTER_VERSION"

# BoldItalic is unpacked last, so its presence is what says the set is complete.
if [ ! -f "$cache/Inter-BoldItalic.ttf" ]; then
  tmp="$(mktemp -d)"
  curl -fsSL -o "$tmp/inter.zip" \
    "https://github.com/rsms/inter/releases/download/v$INTER_VERSION/Inter-$INTER_VERSION.zip"
  # Checked before a byte of it is unpacked.
  echo "$INTER_SHA256  $tmp/inter.zip" | sha256sum -c --quiet -
  mkdir -p "$cache"
  # The static faces, not InterVariable: every weight the stylesheets ask for (400 to 700, and
  # italic) is its own file, so nothing depends on how this WebKit build handles variation axes.
  python3 -I - "$tmp/inter.zip" "$cache" <<'PY'
import sys, zipfile, pathlib
archive, dest = sys.argv[1], pathlib.Path(sys.argv[2])
faces = ["Regular", "Italic", "Medium", "MediumItalic", "SemiBold", "SemiBoldItalic", "Bold", "BoldItalic"]
with zipfile.ZipFile(archive) as z:
    for face in faces:
        (dest / f"Inter-{face}.ttf").write_bytes(z.read(f"extras/ttf/Inter-{face}.ttf"))
PY
  rm -rf "$tmp"
fi

# Written every run, so a change here reaches a host that already has the fonts.
#
# One rule, after the system configuration, that puts Inter first in any request that has come to
# include `sans-serif`. By then the system's rules have appended `sans-serif` to every family they
# do not know, so it catches `ui-sans-serif`, "SF Pro Text" and `system-ui` — the whole of
# `--dibs-font` — as well as `sans-serif` itself.
#
# Except the three families of `--dibs-font-mono`, which fontconfig does not know either. WebKit uses
# what fontconfig answers for an unknown family when that answer is first in the substituted list,
# so with Inter put first for `ui-monospace` the clip preview and the ⌘K panel's noun line came out
# in Inter (they did, on the first try). Left alone, the answer is DejaVu Sans behind the name that
# was asked for; WebKit declines it and goes on down the stack to `monospace`.
#
# To check a family by hand, escape its hyphens — `fc-match 'ui\-monospace'` — or fontconfig reads
# the part after one as a size.
cat > "$cache/fonts.conf" <<EOF
<?xml version="1.0"?>
<!DOCTYPE fontconfig SYSTEM "urn:fontconfig:fonts.dtd">
<fontconfig>
  <include ignore_missing="yes">/etc/fonts/fonts.conf</include>
  <dir>$cache</dir>
  <cachedir>$cache/fc-cache</cachedir>
  <match target="pattern">
    <test qual="any" name="family"><string>sans-serif</string></test>
    <test qual="first" name="family" compare="not_eq"><string>ui-monospace</string></test>
    <test qual="first" name="family" compare="not_eq"><string>SF Mono</string></test>
    <test qual="first" name="family" compare="not_eq"><string>Menlo</string></test>
    <edit name="family" mode="prepend_first" binding="weak"><string>Inter</string></edit>
  </match>
</fontconfig>
EOF

export FONTCONFIG_FILE="$cache/fonts.conf"
exec "$@"
