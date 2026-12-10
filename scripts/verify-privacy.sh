#!/usr/bin/env bash
# End-to-end verification of Dibs's most important safety property:
# content marked concealed by a password manager must never be recorded.
#
# The unit tests cover this against `FakeClipboard`, which is necessary but not
# sufficient — they prove the filter's logic, not that the real `NSPasteboard`
# path reaches it. This drives the actual system clipboard with a real
# `org.nspasteboard.ConcealedType` marker, exactly as 1Password and Bitwarden do,
# against a running copy of the app and its real database.
#
# It checks three things, and all three matter:
#   1. no row appears in the database
#   2. no file on disk contains the secret (blobs are written outside SQLite)
#   3. an ordinary clip copied immediately afterwards IS still captured
#
# Without (3) this script would pass just as happily against a build whose
# capture was completely broken.
#
# Treat a failure here as a release blocker, not a bug.
set -euo pipefail

cd "$(dirname "$0")/.."

# The data folder is the bundle id's (tauri.conf.json's identifier), and the history is dibs.db in it.
DATA="$HOME/Library/Application Support/com.ataiva.dibs"
DB="$DATA/dibs.db"
BIN="src-tauri/target/debug/dibs"
LOG=/tmp/dibs-privacy.log
HELPER=/tmp/dibs-conceal

cleanup() {
  if [ -n "${DIBS_PID:-}" ] && kill -0 "$DIBS_PID" 2>/dev/null; then
    kill "$DIBS_PID" 2>/dev/null || true
    wait "$DIBS_PID" 2>/dev/null || true
  fi
}
trap cleanup EXIT

echo "==> building"
(cd src-tauri && cargo build --quiet)
[ -x "$BIN" ] || { echo "ERROR: no binary at $BIN" >&2; exit 1; }

# A concealed write cannot be produced by `pbcopy`, which only sets plain text.
# This is the smallest thing that reproduces what a password manager does.
echo "==> building the concealed-write helper"
cat > /tmp/dibs-conceal.swift <<'SWIFT'
import AppKit

let pb = NSPasteboard.general
pb.clearContents()
let secret = "dibs-secret-\(Int(Date().timeIntervalSince1970))"
pb.setString(secret, forType: .string)
// The marker every credible password manager sets. Dibs reads the type list
// before any data, sees this, and must drop the change without reading bytes.
pb.setString("", forType: NSPasteboard.PasteboardType("org.nspasteboard.ConcealedType"))
print(secret)
SWIFT
swiftc -O -o "$HELPER" /tmp/dibs-conceal.swift

echo "==> starting Dibs"
: > "$LOG"
"$BIN" >> "$LOG" 2>&1 &
DIBS_PID=$!
sleep 5

if ! kill -0 "$DIBS_PID" 2>/dev/null; then
  echo "FAIL: Dibs exited during startup." >&2
  grep -E "panicked|ERROR" "$LOG" | head -20 >&2
  exit 1
fi

BEFORE="$(sqlite3 "$DB" 'SELECT COUNT(*) FROM clips;')"
SECRET="$("$HELPER")"
echo "    wrote a concealed secret to the real clipboard"
sleep 3

AFTER="$(sqlite3 "$DB" 'SELECT COUNT(*) FROM clips;')"
LEAKED_ROWS="$(sqlite3 "$DB" "SELECT COUNT(*) FROM clips WHERE preview_text LIKE '%$SECRET%';")"
LEAKED_FILES="$(grep -rl "$SECRET" "$DATA/" 2>/dev/null | head -3 || true)"

# Control: capture must still be alive, or none of the above proves anything.
CONTROL="dibs-control-$(date +%s)"
printf '%s' "$CONTROL" | pbcopy
sleep 3
CONTROL_ROWS="$(sqlite3 "$DB" "SELECT COUNT(*) FROM clips WHERE preview_text LIKE '%$CONTROL%';")"

echo "    rows before: $BEFORE, after: $AFTER"
echo "    leaked rows: $LEAKED_ROWS"
echo "    control clip captured: $CONTROL_ROWS"
echo

FAILED=0

if [ "$LEAKED_ROWS" != "0" ]; then
  echo "FAIL: the concealed secret is in the database ($LEAKED_ROWS row(s))." >&2
  echo "      Check that capture reads Clipboard::types() and drops concealed" >&2
  echo "      content BEFORE reading any data (spec §7.1 steps 1-2)." >&2
  FAILED=1
fi

if [ -n "$LEAKED_FILES" ]; then
  echo "FAIL: the concealed secret is on disk:" >&2
  echo "$LEAKED_FILES" >&2
  FAILED=1
fi

if [ "$CONTROL_ROWS" != "1" ]; then
  echo "FAIL: the control clip was NOT captured, so this run proves nothing" >&2
  echo "      about the privacy gate — capture itself is broken." >&2
  FAILED=1
fi

if [ "$FAILED" -ne 0 ]; then
  echo >&2
  echo "Log: $LOG" >&2
  exit 1
fi

REASON="$(grep -oiE 'not captured: [^\"]*' "$LOG" | tail -1 || true)"

cat <<EOF
PASS — concealed content was refused, and capture is alive.

  no database row, no file on disk, and an ordinary clip copied straight
  afterwards was captured normally.
  ${REASON:+reason logged: $REASON}

This is the property that makes Dibs safe to leave running. If it ever fails,
stop and fix it before shipping anything else.

Log: $LOG
EOF
