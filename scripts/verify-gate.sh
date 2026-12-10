#!/usr/bin/env bash
# Automated verification of Dibs's gating capability: does showing the panel
# steal focus from the frontmost application?
#
# This is the assertion the whole runtime choice rests on. A plain NSWindow
# cannot take keyboard input without activating its app, and activating steals
# focus from whatever the user was typing in — which would make paste-back land
# in the wrong place. NSPanel + NSWindowStyleMaskNonactivatingPanel is the only
# construction that gives key input without deactivating the frontmost app.
#
# The check has two halves, and both must hold:
#   1. the app reports its panel visible   (from the app's own GATE_PROBE log line)
#   2. the OS still reports another app frontmost  (from lsappinfo)
#
# Neither half alone proves anything: a panel that never appeared would trivially
# preserve focus.
#
# Uses `lsappinfo`, not AppleScript. Querying System Events requires an
# Automation grant, and without it the call does not fail — it HANGS for ~120s
# and then returns error -1712. `lsappinfo` needs no permission at all.
#
# Requires: a logged-in GUI session. Does NOT require Accessibility, which is
# only needed for paste-back and is not tested here.
set -euo pipefail

cd "$(dirname "$0")/.."

LOG=/tmp/dibs-gate.log
# The name macOS reports for the app as the frontmost one: tauri.conf.json's productName.
APP_NAME="Dibs"

frontmost_app() {
  local asn
  asn="$(lsappinfo front 2>/dev/null || true)"
  [ -z "$asn" ] && { echo "<none>"; return; }
  lsappinfo info -only name "$asn" 2>/dev/null \
    | sed -n 's/.*"LSDisplayName"="\(.*\)".*/\1/p' \
    | head -1 \
    | grep . || echo "<none>"
}

cleanup() {
  if [ -n "${DIBS_PID:-}" ] && kill -0 "$DIBS_PID" 2>/dev/null; then
    kill "$DIBS_PID" 2>/dev/null || true
    wait "$DIBS_PID" 2>/dev/null || true
  fi
}
trap cleanup EXIT

echo "==> building"
(cd src-tauri && cargo build --quiet)
[ -d dist ] || npx vite build >/dev/null 2>&1

BIN="src-tauri/target/debug/dibs"
[ -x "$BIN" ] || { echo "ERROR: no binary at $BIN" >&2; exit 1; }

# Bring a known, harmless app to the front so "did focus change" is meaningful.
# `open -a` rather than AppleScript activate: no Automation grant needed.
echo "==> foregrounding TextEdit as the focus baseline"
open -a TextEdit
sleep 2

BEFORE="$(frontmost_app)"
echo "    frontmost before: $BEFORE"

if [ "$BEFORE" = "$APP_NAME" ] || [ "$BEFORE" = "<none>" ]; then
  echo "ERROR: could not establish a clean baseline (got '$BEFORE')." >&2
  exit 1
fi

echo "==> launching $APP_NAME with the panel shown"
: > "$LOG"
DIBS_SHOW_ON_START=1 "$BIN" >> "$LOG" 2>&1 &
DIBS_PID=$!

sleep 6

if ! kill -0 "$DIBS_PID" 2>/dev/null; then
  echo
  echo "FAIL: $APP_NAME exited during startup." >&2
  echo >&2
  grep -E "panicked at|ERROR|WARN" "$LOG" | head -20 >&2
  # The app runs once per login (src-tauri/src/instance.rs): a launch while another copy is
  # running hands its arguments to that one and exits cleanly, which looks exactly like this.
  echo "If another copy of $APP_NAME is running, this launch handed off to it and exited — quit it first." >&2
  exit 1
fi

AFTER="$(frontmost_app)"
PROBE="$(grep -o 'GATE_PROBE panel_visible=[a-z]*' "$LOG" | tail -1 || true)"
echo "    frontmost after:  $AFTER"
echo "    app reports:      ${PROBE:-<no probe line>}"

echo
if [ "$PROBE" != "GATE_PROBE panel_visible=true" ]; then
  cat >&2 <<EOF
INCONCLUSIVE — the panel never reported itself visible.

Focus may have been preserved simply because nothing appeared, which proves
nothing about the style mask. Expected a 'GATE_PROBE panel_visible=true' line.

Log: $LOG
EOF
  exit 2
fi

if [ "$AFTER" = "$APP_NAME" ]; then
  cat >&2 <<EOF
FAIL — the panel stole focus.

Frontmost went from '$BEFORE' to '$APP_NAME' while the panel was visible, so the
window is activating its application. Paste-back would land in $APP_NAME rather
than in the user's app.

Check, in src-tauri/src/platform/macos/panel.rs:
  - the style mask includes NSWindowStyleMask::NonactivatingPanel
  - show() calls panel.show(), NOT show_and_make_key()
  - tauri.conf.json declares "focus": false for the window

Log: $LOG
EOF
  exit 1
fi

cat <<EOF
PASS — the panel is visible and does not steal focus.

  '$BEFORE' stayed frontmost while $APP_NAME's panel was up.

That is the non-activating NSPanel working, and it is the precondition for
paste-back.

Two things still need a human (plan Task 4 Step 5), because no API reports them:
  1. typing goes to the panel, not to the app behind it
  2. the caret in the other app is still where you left it

Log: $LOG
EOF
