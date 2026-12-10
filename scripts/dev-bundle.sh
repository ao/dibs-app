#!/usr/bin/env bash
# Build, sign and launch a debug .app bundle with a STABLE code signature.
#
# Why this exists: macOS grants Accessibility per *code signature*. Every
# `tauri dev` rebuild produces a new one, so the grant goes stale and paste-back
# silently stops working — you would re-grant on every rebuild, and worse, you
# would waste an afternoon concluding your paste code is broken when it is not.
#
# A named self-signed identity gives every rebuild the same designated
# requirement, so the grant persists. Ad-hoc signing (`codesign -s -`) cannot do
# this: it has no stable designated requirement for TCC to match against.
#
# Use this ONLY for permission-gated testing (paste-back, selected-text
# capture). For everything else use `npm run tauri dev`, which is far faster.
set -euo pipefail

cd "$(dirname "$0")/.."

IDENTITY="${DIBS_SIGN_IDENTITY:-Dibs Signing}"
# tauri.conf.json's productName, "Dibs". The path stays quoted because a checkout path may contain spaces.
APP="src-tauri/target/debug/bundle/macos/Dibs.app"

# `-v` is "valid identities only", NOT verbosity: without it `find-identity` prints a
# "Matching identities" block as well, and `grep -q` would then accept an identity that
# is listed but not valid — an expired or untrusted cert would pass this check and fail
# at `codesign` below with a much worse error. Keep it.
#
# stderr is deliberately NOT sent to /dev/null. This is a probe whose answer is an
# absence, and suppressing stderr turns every other failure — a locked keychain, most
# obviously — into "the identity does not exist", which sends the reader into the
# certificate-creation flow below to fix a problem they do not have.
identities="$(security find-identity -v -p codesigning)" || {
  echo "ERROR: could not query the keychain for code-signing identities." >&2
  echo "The error above is the reason. This is not the same as the identity being absent," >&2
  echo "so do not create a second certificate until you have read it." >&2
  exit 1
}

if ! printf '%s\n' "$identities" | grep -q "$IDENTITY"; then
  cat >&2 <<EOF
ERROR: code-signing identity '$IDENTITY' not found.

It is the identity every release is signed with, so on a Mac that already has it elsewhere,
import that Mac's backup rather than minting a new one — a new certificate has a different
leaf, and every grant and installed copy is pinned to the leaf:

  security import ~/dibs-signing-identity-backup.p12 \\
    -k ~/Library/Keychains/login.keychain-db -T /usr/bin/codesign

On a Mac that has never had it, mint it once (ten years, code signing, writes that backup):

  bash scripts/mint-signing-identity.sh

Verify with:
  security find-identity -v -p codesigning | grep "Dibs Signing"

Or point this script at an identity you already have:
  DIBS_SIGN_IDENTITY="Apple Development: you@example.com" npm run dev:signed
EOF
  exit 1
fi

echo "==> building debug bundle"
npm run tauri -- build --debug

if [ ! -d "$APP" ]; then
  echo "ERROR: expected bundle at $APP but it is not there." >&2
  echo "Check the build output above; the bundle target may have changed." >&2
  exit 1
fi

echo "==> signing with '$IDENTITY'"
# --force replaces the ad-hoc signature Tauri applies. --deep covers embedded
# frameworks. No entitlements file: Accessibility is granted at runtime via TCC
# rather than declared in the binary.
codesign --force --deep --sign "$IDENTITY" "$APP"

echo "==> verifying"
codesign --verify --deep --strict "$APP"
codesign -dvv "$APP" 2>&1 | grep -E 'Identifier|Authority' || true

cat <<EOF

==> launching $APP

If this is the first run with this identity, grant Accessibility when prompted:
  System Settings -> Privacy & Security -> Accessibility

To re-test the first-run permission flow from scratch:
  tccutil reset Accessibility com.ataiva.dibs

EOF

open "$APP"
