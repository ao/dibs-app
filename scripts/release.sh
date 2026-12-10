#!/usr/bin/env bash
# Cut a Dibs release: one universal (Apple silicon + Intel) build, signed by "Dibs Signing",
# verified four ways, and every file the three install routes and the in-app updater need.
# The publish command is PRINTED at the end and never run.
#
#   scripts/release.sh                         # version from src-tauri/Cargo.toml
#   DIBS_RELEASE_NOTES=notes.md scripts/release.sh
#
# docs/distribution.md is the outside view: where the keys live, the install routes, and why
# each check below exists. This header is the inside view.
#
# ── What it refuses, before it builds anything ───────────────────────────────────────────────
#   - a dirty tree (any `git status --porcelain` line, untracked files included): About would
#     print "uncommitted" in every copy in the field, and nobody could say what was released.
#   - package.json and Cargo.toml disagreeing about the version, or tauri.conf.json having one of
#     its own. The version has one home, src-tauri/Cargo.toml; the other two are checked here.
#   - a version that was already cut (release/v<version>/SHA256SUMS exists).
#   - no release gate stamp for HEAD: release/v<version>/GATE-PASSED, which scripts/release-gate.sh
#     writes only when every suite passed with nothing lost against the baseline, naming the commit.
#   - a running copy of Dibs: the smoke launch would make it hand over to the new build (below).
#   - the signing identity missing, ambiguous, or not the certificate every installed copy was
#     granted Accessibility under (SIGNER_SHA1 below) — or that certificate expired. It prints
#     the expiry on every run and warns loudly for its last 90 days.
#   - the updater key missing, its password missing from the keychain, or its public half not the
#     one compiled into the app. `tauri build` only WARNS about that last one and carries on, and
#     the result is a release every installed copy downloads, refuses and stays behind on.
#
# ── What it checks, after ─────────────────────────────────────────────────────────────────────
# scripts/lib/release-checks.sh's check_app, over four copies of the app, because each is made
# by a different tool and the user receives one of them: the bundle, the copy inside the updater
# tarball (what the in-app update installs), the copy inside Dibs.zip (what install.sh and the
# cask install) and the copy on the disk image. Plus the tarball's minisign signature against the
# key the app trusts (scripts/lib/minisign-verify.mjs). No earlier product name in what ships
# (scripts/check-name.mjs): in dist/, read before the builds that embed it compressed, and in the
# copy inside Dibs.zip. Then two that run the build rather than read it: no framework newer than
# macOS 13 linked strongly (scripts/lib/weak-links.mjs), and a smoke launch of the app from
# Dibs.zip, in a scratch folder with a scratch HOME, that must reach "clipboard capture started"
# (scripts/lib/smoke-launch.sh).
#
# ── The names ────────────────────────────────────────────────────────────────────────────────
# Tauri names what it builds after productName, "Dibs": `Dibs.app`; the updater tarball
# `Dibs.app.tar.gz`, whose top level is `Dibs.app/`, and its `.sig`; and the disk image
# `Dibs_<version>_universal.dmg` (tauri-bundler's macos/app.rs, updater_bundle.rs and
# dmg/mod.rs). The executable inside is Contents/MacOS/Dibs, tauri.conf.json's mainBinaryName:
# `tauri build` renames cargo's `dibs` to it, and `tauri bundle` looks for it under that name
# (tauri-cli's interface/rust/desktop.rs rename_app; interface/mod.rs). The release
# assets keep the same `Dibs` basename, and the zip holds the bundle under its own name. Paths stay
# quoted because release directories may contain spaces.
#
# ── How it builds ─────────────────────────────────────────────────────────────────────────────
# Apple silicon and Intel at once, each in its own target directory, then lipo, then
# `tauri bundle` (section 3 says why it is not one `tauri build --target universal-apple-darwin`).
# Each phase's time goes in release/v<version>/TIMINGS.txt. Background priority unless
# DIBS_OWNER_WAITING=1; DIBS_RELEASE_SERIAL=1 and DIBS_RELEASE_JOBS for a short-memory day.
#
# ── The base URL is one variable ─────────────────────────────────────────────────────────────
# plugins.updater.endpoints[0] in src-tauri/tauri.conf.json — the one copy compiled into every
# installed app. Everything else is rendered from it (scripts/lib/release-manifest.mjs).
#
# ── What it never does ───────────────────────────────────────────────────────────────────────
# Push, tag, create a release, contact GitHub, notarise, or touch an installed copy.
#
# Bash 3.2 (what /usr/bin/env bash finds on macOS). Never `set -x`: the updater key's password is
# in this process's environment for the length of the build.
set -euo pipefail

cd "$(dirname "$0")/.."
ROOT="$PWD"

# ── Constants. Each is checked against its other spellings below, never just trusted. ───────
IDENTITY="Dibs Signing"
# The certificate's SHA-1, as `security find-identity -v -p codesigning` prints it. macOS grants
# Accessibility to the designated requirement `identifier "com.ataiva.dibs" and certificate leaf =
# H"<this>"`, and the in-app updater refuses any download that does not satisfy the running copy's
# requirement. So a release signed by any other certificate — including a "Dibs Signing" recreated
# on a new Mac — would cost every user paste-back AND could not be installed as an update. If the
# certificate is ever lost, changing this line is a decision with that consequence, not a fix.
# 0.5.1 took that decision once, with the bundle id, which costs every grant anyway: this is the
# certificate minted for it on 2026-12-10, valid until 2036-12-07 (docs/distribution.md).
SIGNER_SHA1="BE2DFD508EA2A77E14D90CFB75B23F9D42ABCE7F"
UPDATER_KEY="$HOME/.tauri/dibs-updater.key"
KEYCHAIN_SERVICE="dibs-updater-key"
KEYCHAIN_ACCOUNT="dibs-updater"
TARGET="universal-apple-darwin"
OVERLAY="src-tauri/tauri.release.conf.json"
MIN_FREE_GB=10

say() { printf '%s\n' "$*"; }
step() { printf '\n==> %s\n' "$*"; }
die() {
  printf '\nrelease: %s\n' "$*" >&2
  exit 1
}
manifest() { node scripts/lib/release-manifest.mjs "$@"; }
json() { node -e "const v = require(process.argv[1])$2; if (v === undefined) process.exit(3); console.log(v)" "$ROOT/$1"; }
bytes() { stat -f %z "$1"; }
human() { awk -v b="$1" 'BEGIN { if (b >= 1048576) printf "%.1f MB", b / 1048576; else printf "%.0f KB", b / 1024 }'; }

# shellcheck source=lib/release-checks.sh
. scripts/lib/release-checks.sh
# shellcheck source=lib/smoke-launch.sh
. scripts/lib/smoke-launch.sh

[ "$(uname -s)" = "Darwin" ] || die "a Dibs release is built on macOS; this is $(uname -s)."
command -v cargo >/dev/null 2>&1 || PATH="/opt/homebrew/opt/rustup/bin:$PATH"
for tool in node npm cargo rustup git codesign lipo ditto unzip hdiutil shasum security otool pgrep; do
  command -v "$tool" >/dev/null 2>&1 || die "'$tool' is not on PATH."
done
[ -d node_modules ] || die "node_modules is missing. Run 'npm ci' first — this script installs nothing."

# ── 1. The tree, the version, the base ─────────────────────────────────────────────────────────
step "Checking the source"
dirty="$(git status --porcelain)"
[ -z "$dirty" ] || die "the tree has uncommitted changes, so this release would not be any commit:
$(printf '%s\n' "$dirty" | head -n 20)
Commit or remove them first."
COMMIT="$(git rev-parse --short=12 HEAD)"

# Cargo.toml's [package] version, with package.json checked to agree and tauri.conf.json checked
# to have none (release-manifest.mjs `releaseVersion`, which its test specifies).
VERSION="$(manifest version src-tauri/Cargo.toml package.json src-tauri/tauri.conf.json)" ||
  die "the version is not in one place (above)."
# Checked before it is used in a path this script may `rm -rf` (an unfinished attempt, below).
printf '%s' "$VERSION" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+([-+][0-9A-Za-z.]+)?$' ||
  die "src-tauri/Cargo.toml's version '$VERSION' is not a plain semantic version."
TAG="v$VERSION"
BASE="$(manifest base src-tauri/tauri.conf.json)" || die "the updater endpoint in tauri.conf.json is not usable (above)."
# What Tauri will call the bundle, and what the release calls the files made from it (the header's
# "The names"). Read now, so a config that cannot say fails before the build rather than after it.
PRODUCT="$(json src-tauri/tauri.conf.json .productName)" || die "src-tauri/tauri.conf.json has no productName."
APP_NAME="$PRODUCT.app"
EXE="$(json src-tauri/tauri.conf.json .mainBinaryName)" || die "src-tauri/tauri.conf.json has no mainBinaryName."
BUNDLE_ID="$(json src-tauri/tauri.conf.json .identifier)" || die "src-tauri/tauri.conf.json has no identifier."
ZIP_ASSET="$(manifest asset zip)" && DMG_ASSET="$(manifest asset dmg)" &&
  TARBALL_ASSET="$(manifest asset tarball)" && SIG_ASSET="$(manifest asset signature)" ||
  die "release-manifest.mjs could not name the assets (above)."
[ "$(json "$OVERLAY" .bundle.macOS.signingIdentity)" = "$IDENTITY" ] ||
  die "$OVERLAY does not sign with '$IDENTITY'."
OUT="$ROOT/release/$TAG"
[ ! -e "$OUT/SHA256SUMS" ] ||
  die "$TAG was already cut ($OUT). A version is released once: bump [package] version in src-tauri/Cargo.toml (and package.json), commit, and run this again."

# The release gate's stamp, for this commit. scripts/release-gate.sh writes it only when every
# suite passed with nothing lost against the baseline, and names the commit that earned it; any
# other commit — one more fix after the gate, a rebase — has not passed it.
STAMP="$OUT/GATE-PASSED"
[ -f "$STAMP" ] || die "no release gate stamp at $STAMP. Run 'bash scripts/release-gate.sh' at this commit first; it writes the stamp when everything passes."
stamped="$(sed -n 's/^commit=//p' "$STAMP")"
[ "$stamped" = "$(git rev-parse HEAD)" ] ||
  die "the release gate passed commit ${stamped:-(none)}, not HEAD $(git rev-parse HEAD). Run 'bash scripts/release-gate.sh' again at this commit."
[ "$(sed -n 's/^version=//p' "$STAMP")" = "$VERSION" ] || die "$STAMP is for another version."
# A gate run with its own checks turned down (a shorter fuzz pass, a lower bar for the Mac's share
# of the tests) is a test of the gate, not a pass of it.
stamp_fuzz="$(sed -n 's/^fuzz_seconds=//p' "$STAMP")"
stamp_mac="$(sed -n 's/^mac_min=//p' "$STAMP")"
[ -n "$stamp_fuzz" ] && [ -n "$stamp_mac" ] ||
  die "$STAMP does not say how long the gate fuzzed or how many macOS-only tests it required; run the gate again."
[ "$stamp_fuzz" -ge 300 ] 2>/dev/null ||
  die "the gate ran with DIBS_GATE_FUZZ_SECONDS=$stamp_fuzz (under 300). Run it again without the override."
[ "$stamp_mac" -ge 40 ] 2>/dev/null ||
  die "the gate ran with DIBS_GATE_MAC_MIN=$stamp_mac (under 40). Run it again without the override."
say "Release gate: passed at this commit ($(sed -n 's/^passed_at=//p' "$STAMP"); $(sed -n 's/^steps=//p' "$STAMP"))."

# Fail now rather than after the build: the smoke launch (below) refuses while a copy runs,
# because the running copy would take the launch as a request to hand over to this one. By bundle
# id, and by executable name (smoke-launch.sh's running_copy_pid).
running_copy="$(running_copy_pid "$BUNDLE_ID" || true)"
[ -z "$running_copy" ] ||
  die "Dibs is running (pid $running_copy). The smoke launch after the build would make it hand over to the new build in a scratch folder. Quit it (menu bar icon → Quit) and run this again."
NOTES="${DIBS_RELEASE_NOTES:-}"
if [ -n "$NOTES" ]; then
  [ -f "$NOTES" ] || die "DIBS_RELEASE_NOTES=$NOTES is not a file."
  NOTES="$(cd "$(dirname "$NOTES")" && pwd)/$(basename "$NOTES")"
fi
say "$PRODUCT $VERSION from $COMMIT; releases live at $BASE."

# ── 2. The two keys ────────────────────────────────────────────────────────────────────────────
step "Checking the signing identity and the updater key"
# `-v`: valid identities only. stderr is not hidden, because a locked keychain is not the same
# as a missing identity and the fix is different (scripts/dev-bundle.sh explains at length).
identities="$(security find-identity -v -p codesigning)" ||
  die "could not query the keychain for code-signing identities (the error is above)."
matches="$(printf '%s\n' "$identities" | grep -F "\"$IDENTITY\"" || true)"
[ -n "$matches" ] || die "no valid code-signing identity named '$IDENTITY' in the login keychain. Restore it from your backup (docs/distribution.md, \"Where the keys live\"). Do NOT create a new one: every installed copy would lose paste-back and refuse the update."
[ "$(printf '%s\n' "$matches" | wc -l | tr -d ' ')" = "1" ] ||
  die "more than one identity is named '$IDENTITY', so codesign cannot choose:
$matches"
printf '%s\n' "$matches" | grep -q "$SIGNER_SHA1" ||
  die "the '$IDENTITY' in this keychain is not certificate $SIGNER_SHA1:
$matches
Every installed copy was granted Accessibility under $SIGNER_SHA1 and refuses updates signed by anything else. Restore the original identity rather than releasing with this one."
say "Code signing: $IDENTITY ($SIGNER_SHA1)."

# The certificate's expiry, every time — the one date that can strand every installed copy.
# After it, codesign will not sign with this certificate; a replacement has a new leaf, which
# every installed copy refuses as an update (it pins this one) and whose new signature costs
# every user their Accessibility grant. docs/distribution.md, "The certificate expires", has the
# two ways out. So: refuse once expired, and say so loudly for the last 90 days.
cert_pem="$(mktemp -t dibs-cert)"
security find-certificate -a -c "$IDENTITY" -p >"$cert_pem" ||
  die "could not read the '$IDENTITY' certificate from the keychain."
read -r cert_verdict cert_days cert_not_after <<EXPIRY
$(manifest cert-expiry "$cert_pem" "$SIGNER_SHA1")
EXPIRY
rm -f "$cert_pem"
case "$cert_verdict" in
  ok) say "Certificate valid until $cert_not_after ($cert_days days)." ;;
  soon)
    printf '\n!!! The %s certificate expires on %s — in %s days. !!!\n' "$IDENTITY" "$cert_not_after" "$cert_days" >&2
    printf '!!! After that no release can be signed, and a new certificate cannot reach installed copies. Read docs/distribution.md, "The certificate expires", now. !!!\n\n' >&2
    ;;
  expired)
    die "the $IDENTITY certificate expired on $cert_not_after. Nothing signed with it can be released, and a replacement certificate would be refused by every installed copy as an update. Read docs/distribution.md, \"The certificate expires\", before doing anything else."
    ;;
  *) die "could not work out when the $IDENTITY certificate expires." ;;
esac

[ -f "$UPDATER_KEY" ] || die "the updater key $UPDATER_KEY is missing. Restore it from your backup; without it no installed copy can be updated again (docs/distribution.md)."
PUBKEY="$(json src-tauri/tauri.conf.json .plugins.updater.pubkey)"
[ "$(tr -d '[:space:]' < "$UPDATER_KEY.pub")" = "$(printf '%s' "$PUBKEY" | tr -d '[:space:]')" ] ||
  die "$UPDATER_KEY.pub is not the public key in tauri.conf.json. The build would sign with one key and every installed copy would check with the other."
password="$(security find-generic-password -s "$KEYCHAIN_SERVICE" -a "$KEYCHAIN_ACCOUNT" -w 2>/dev/null)" ||
  die "the updater key's password is not in the login keychain (service $KEYCHAIN_SERVICE, account $KEYCHAIN_ACCOUNT). docs/distribution.md says how to restore it."
say "Updater key: $UPDATER_KEY, password from the keychain."

installed_targets="$(rustup target list --installed)"
for triple in aarch64-apple-darwin x86_64-apple-darwin; do
  printf '%s\n' "$installed_targets" | grep -qx "$triple" ||
    die "the Rust target $triple is not installed (rustup target add $triple). A universal build needs both."
done
free_gb="$(df -g "$ROOT" | awk 'NR == 2 { print $4 }')"
[ "$free_gb" -ge "$MIN_FREE_GB" ] ||
  die "only ${free_gb} GB free. A universal release build compiles every dependency twice, once per architecture; free at least ${MIN_FREE_GB} GB first."

# ── 3. Build ───────────────────────────────────────────────────────────────────────────────────
if [ -e "$OUT" ]; then
  say "Removing the unfinished attempt at $OUT (it has no SHA256SUMS, so nothing was published from it); the gate's stamp and logs stay."
  find "$OUT" -mindepth 1 -maxdepth 1 ! -name GATE-PASSED ! -name gate -exec rm -rf {} +
fi
mkdir -p "$OUT"
LOG="$OUT/build.log"
TIMINGS="$OUT/TIMINGS.txt"
: >"$TIMINGS"
timed() { printf '  %-40s %6ss\n' "$1" "$2" | tee -a "$TIMINGS"; }

# The two architectures are built at once, then joined with lipo and bundled — what
# `tauri build --target universal-apple-darwin` does, except that it builds them one after the
# other (tauri-cli's interface/rust/desktop.rs), so the two single-threaded LTO links at the end of
# each build never overlapped. Each architecture has a target directory of its own, because two
# cargo runs in one directory queue on its lock: Apple silicon in src-tauri/target, as before, and
# Intel in src-tauri/target/x86_64-build, inside the ignored directory so the tree stays clean.
#
# Each per-architecture `tauri build --no-bundle` does exactly what each half of the universal
# build did — the merged config, MACOSX_DEPLOYMENT_TARGET, the custom-protocol feature — except the
# frontend, which is built once beforehand (`beforeBuildCommand` set to "", which tauri-cli skips),
# so two vite builds never write dist/ at once. The build number (build.rs) lives in
# src-tauri/target whichever CARGO_TARGET_DIR a build uses, behind its own lock, so the two slices
# are numbered as they were before: one each.
#
# DIBS_RELEASE_SERIAL=1 builds one after the other, if memory is short (two release builds at
# once is two LTO links at once). DIBS_RELEASE_JOBS (default 2) is CARGO_BUILD_JOBS for EACH.
# Builds run under `taskpolicy -b` unless DIBS_OWNER_WAITING=1 says the owner is waiting for it.
#
# The environment, line by line:
# - every APPLE_* variable unset. APPLE_SIGNING_IDENTITY would override the overlay's identity;
#   APPLE_CERTIFICATE would import some other certificate; APPLE_ID / APPLE_API_* would start a
#   notarisation, which a self-signed certificate cannot pass (and APPLE_ID without a team id is
#   a hard error).
# - CI=true: the bundler's DMG step skips its Finder AppleScript (a window and an Automation
#   prompt on this Mac), and the CLI never stops to prompt for a password.
# - CARGO_BUILD_JOBS: this machine is memory-starved; AGENTS.md §4.
# - the updater key by path, and its password, for the bundle step only, which is what signs.
JOBS="${DIBS_RELEASE_JOBS:-2}"
if [ "${DIBS_OWNER_WAITING:-0}" = 1 ]; then
  PRIORITY=()
  say "Normal priority (DIBS_OWNER_WAITING=1)."
else
  PRIORITY=(taskpolicy -b)
fi
clean_env() {
  env -u APPLE_SIGNING_IDENTITY -u APPLE_CERTIFICATE -u APPLE_CERTIFICATE_PASSWORD \
    -u APPLE_ID -u APPLE_PASSWORD -u APPLE_TEAM_ID -u APPLE_API_KEY -u APPLE_API_ISSUER \
    -u APPLE_API_KEY_PATH CI=true CARGO_BUILD_JOBS="$JOBS" "$@"
}
ARM_TARGET_DIR="$ROOT/src-tauri/target"
X86_TARGET_DIR="$ROOT/src-tauri/target/x86_64-build"
NO_FRONTEND='{"build":{"beforeBuildCommand":""}}'
# build_arch TRIPLE TARGET_DIR LOG
build_arch() {
  clean_env CARGO_TARGET_DIR="$2" ${PRIORITY[@]+"${PRIORITY[@]}"} \
    npm run tauri -- build --target "$1" --no-bundle --config "$OVERLAY" --config "$NO_FRONTEND" >"$3" 2>&1
}
build_t0=$SECONDS

# Each release is a new version, so every unit of dibs gets a new hash, and cargo keeps the last
# release's beside it in both target directories: measured on the EC2 builder, a version bump left
# 154 MB of the old build in one release target directory, and nothing ever removed it. They go
# first. That costs this build nothing: a release recompiles dibs in full anyway (a new version, and
# a new dist/ that build.rs names). Dependencies are untouched; so is everything not --release.
for arch_dir in "aarch64-apple-darwin:$ARM_TARGET_DIR" "x86_64-apple-darwin:$X86_TARGET_DIR"; do
  if [ -d "${arch_dir#*:}/${arch_dir%%:*}/release" ]; then
    CARGO_TARGET_DIR="${arch_dir#*:}" cargo clean -p dibs --release --target "${arch_dir%%:*}" \
      --manifest-path src-tauri/Cargo.toml >>"$OUT/clean.log" 2>&1 || say "  (could not clean dibs's last build in ${arch_dir#*:}; see $OUT/clean.log)"
  fi
done

step "Building the frontend once, for both architectures"
t0=$SECONDS
npm run build >"$OUT/build-frontend.log" 2>&1 || { tail -n 40 "$OUT/build-frontend.log" >&2; die "the frontend build failed; the log is $OUT/build-frontend.log."; }
timed "frontend (npm run build)" "$((SECONDS - t0))"
# Here, before the builds that embed it: the app carries dist/ compressed, so the bundle check
# below cannot read a word of it.
node scripts/check-name.mjs --dir dist ||
  die "dist/, the web assets the app embeds: an earlier name is in the build (above). Nothing was published."

step "Building $PRODUCT $VERSION for Apple silicon and Intel$([ "${DIBS_RELEASE_SERIAL:-0}" = 1 ] && echo ', one after the other' || echo ' at once') — several minutes; logs build-aarch64.log, build-x86_64.log"
t0=$SECONDS
if [ "${DIBS_RELEASE_SERIAL:-0}" = 1 ]; then
  arm_status=0 x86_status=0
  build_arch aarch64-apple-darwin "$ARM_TARGET_DIR" "$OUT/build-aarch64.log" || arm_status=$?
  timed "aarch64 (serial)" "$((SECONDS - t0))"
  build_arch x86_64-apple-darwin "$X86_TARGET_DIR" "$OUT/build-x86_64.log" || x86_status=$?
else
  build_arch aarch64-apple-darwin "$ARM_TARGET_DIR" "$OUT/build-aarch64.log" &
  arm_pid=$!
  build_arch x86_64-apple-darwin "$X86_TARGET_DIR" "$OUT/build-x86_64.log" &
  x86_pid=$!
  arm_status=0 x86_status=0
  wait "$arm_pid" || arm_status=$?
  timed "aarch64 (parallel)" "$((SECONDS - t0))"
  wait "$x86_pid" || x86_status=$?
fi
timed "x86_64, and so both" "$((SECONDS - t0))"
for arch in aarch64 x86_64; do
  grep -E 'Finished `release` profile' "$OUT/build-$arch.log" | sed "s/^ */  cargo, $arch: /" | tee -a "$TIMINGS" || true
done
if [ "$arm_status" -ne 0 ] || [ "$x86_status" -ne 0 ]; then
  for arch in aarch64 x86_64; do printf '\n--- %s ---\n' "$arch" >&2; tail -n 30 "$OUT/build-$arch.log" >&2; done
  die "a build failed (aarch64: $arm_status, x86_64: $x86_status); the logs are $OUT/build-aarch64.log and $OUT/build-x86_64.log."
fi

UNIVERSAL_DIR="$ARM_TARGET_DIR/$TARGET/release"
mkdir -p "$UNIVERSAL_DIR"
# Each slice is already named "$EXE": `tauri build` renamed cargo's `dibs` when it finished.
lipo -create -output "$UNIVERSAL_DIR/$EXE" \
  "$ARM_TARGET_DIR/aarch64-apple-darwin/release/$EXE" "$X86_TARGET_DIR/x86_64-apple-darwin/release/$EXE" ||
  die "lipo could not join the two slices."
[ "$(lipo -archs "$UNIVERSAL_DIR/$EXE" | tr ' ' '\n' | sort | tr '\n' ' ')" = "arm64 x86_64 " ] ||
  die "the joined binary holds $(lipo -archs "$UNIVERSAL_DIR/$EXE"), not arm64 and x86_64."

step "Bundling, signing and making the updater tarball; the log is $LOG"
t0=$SECONDS
if ! clean_env CARGO_TARGET_DIR="$ARM_TARGET_DIR" \
  TAURI_SIGNING_PRIVATE_KEY="$UPDATER_KEY" TAURI_SIGNING_PRIVATE_KEY_PASSWORD="$password" \
  npm run tauri -- bundle --target "$TARGET" --config "$OVERLAY" >"$LOG" 2>&1; then
  tail -n 40 "$LOG" >&2
  die "bundling failed; the whole log is $LOG."
fi
unset password
timed "bundle, sign, updater tarball" "$((SECONDS - t0))"
timed "build in all" "$((SECONDS - build_t0))"
if grep -q "does not match the public key" "$LOG"; then
  die "tauri bundle warned that the updater key does not match tauri.conf.json's public key ($LOG). Not releasing."
fi

BUNDLE="src-tauri/target/$TARGET/release/bundle"
APP="$BUNDLE/macos/$APP_NAME"
TARBALL="$BUNDLE/macos/$APP_NAME.tar.gz"
[ -d "$APP" ] || die "the build reported success but $APP is not there."
[ -f "$TARBALL" ] && [ -f "$TARBALL.sig" ] ||
  die "no updater tarball and signature beside $APP — is createUpdaterArtifacts still true in $OVERLAY?"
# By its exact name (tauri-bundler's `<product>_<version>_universal.dmg`), not by globbing: the
# bundler never empties bundle/dmg, so after the first release the previous version's image is
# still there beside this one.
DMG_BUILT="$BUNDLE/dmg/${PRODUCT}_${VERSION}_universal.dmg"
[ -f "$DMG_BUILT" ] || die "no $DMG_BUILT after the build; $BUNDLE/dmg holds: $(ls "$BUNDLE/dmg" 2>/dev/null | tr '\n' ' ')"

# ── 4. Verify every copy a user can receive ────────────────────────────────────────────────────
SCRATCH="$(mktemp -d -t dibs-release)"
MOUNTED=""
cleanup() {
  if [ -n "$MOUNTED" ]; then hdiutil detach -quiet "$MOUNTED" >/dev/null 2>&1 || true; fi
  rm -rf "$SCRATCH"
}
trap cleanup EXIT
verify() { check_app "$1" "$IDENTITY" "$SIGNER_SHA1" "$BUNDLE_ID" "$VERSION" x86_64 arm64 || die "$2 failed the release gate (above). Nothing was published."; }

step "Verifying the app the build produced"
verify "$APP" "the built app"

step "Verifying the updater tarball (what the in-app update installs)"
node scripts/lib/minisign-verify.mjs "$PUBKEY" "$TARBALL" "$TARBALL.sig" ||
  die "the updater tarball's signature does not verify against the key the app trusts."
# tauri-plugin-updater drops each entry's first path component and installs the rest as the
# bundle, so the archive must hold one "Dibs.app/" and nothing beside it.
top="$(tar -tzf "$TARBALL" | cut -d/ -f1 | sort -u)"
[ "$top" = "$APP_NAME" ] || die "the updater tarball's top level is '$top', not $APP_NAME."
mkdir "$SCRATCH/tarball"
tar -xzf "$TARBALL" -C "$SCRATCH/tarball"
verify "$SCRATCH/tarball/$APP_NAME" "the app inside the updater tarball"

step "Making and verifying $ZIP_ASSET (what install.sh and the Homebrew cask install)"
# ditto, not zip: it keeps the signature's extended layout and symlinks intact, and it is what
# install.sh unpacks with.
#
# --norsrc --noextattr: without them ditto stores each file's extended attributes as `._name`
# AppleDouble entries. ditto, Finder and Homebrew fold those back in, but plain `unzip` writes
# them out as real files — `Contents/MacOS/._Dibs` — and a file the signature does not list
# breaks the seal ("a sealed resource is missing or invalid"). Nothing in a signed bundle needs
# an extended attribute: the signature covers every file through `_CodeSignature`.
#
# --keepParent: the zip holds the bundle under its own name, "Dibs.app", which is the name
# install.sh looks for inside it and the cask's `app` installs.
ditto -c -k --norsrc --noextattr --keepParent "$APP" "$OUT/$ZIP_ASSET"
if unzip -Z1 "$OUT/$ZIP_ASSET" | grep -Eq '(^|/)\._'; then
  die "$ZIP_ASSET carries AppleDouble ._ entries; plain unzip would break the signature."
fi
mkdir "$SCRATCH/zip"
ditto -x -k "$OUT/$ZIP_ASSET" "$SCRATCH/zip"
verify "$SCRATCH/zip/$APP_NAME" "the app inside $ZIP_ASSET"
# The copy install.sh and the cask install: its file names, its Info.plist and its binaries' strings,
# less the literals and frozen constants it has to carry (scripts/check-name.mjs says which).
node scripts/check-name.mjs --bundle "$SCRATCH/zip/$APP_NAME" ||
  die "the app inside $ZIP_ASSET: an earlier name is in the build (above). Nothing was published."
# And the way a user without ditto would unpack it.
mkdir "$SCRATCH/unzip"
unzip -q "$OUT/$ZIP_ASSET" -d "$SCRATCH/unzip"
verify "$SCRATCH/unzip/$APP_NAME" "the app inside $ZIP_ASSET, unpacked with plain unzip"

step "Checking that frameworks newer than macOS 13 are weak-linked"
# FoundationModels and Translation (the Swift bridge, 0.3.0) exist only on newer macOS. Linked
# strongly, dyld refuses to start the app on every Mac without them — before any of its code runs,
# so there is no log and no crash report. Inactive until either is linked (weak-links.mjs).
WEAK_FRAMEWORKS="FoundationModels Translation"
# shellcheck disable=SC2086 # a fixed list of names without spaces, split on purpose
otool -arch all -l "$SCRATCH/zip/$APP_NAME/Contents/MacOS/$(/usr/libexec/PlistBuddy -c 'Print :CFBundleExecutable' "$SCRATCH/zip/$APP_NAME/Contents/Info.plist")" | node scripts/lib/weak-links.mjs - $WEAK_FRAMEWORKS ||
  die "a framework newer than macOS 13 is linked strongly (above). Link it with -weak_framework."

step "Smoke-launching the app from $ZIP_ASSET, in a scratch folder"
# The copy install.sh and the cask install, started for real: it must reach "clipboard capture
# started" and quit. HOME is a scratch home, so the owner's history, settings and login item are
# never touched (scripts/lib/smoke-launch.sh says why each matters).
mkdir "$SCRATCH/smoke"
ditto -x -k "$OUT/$ZIP_ASSET" "$SCRATCH/smoke"
mkdir "$SCRATCH/smoke-run"
t0=$SECONDS
smoke_launch "$SCRATCH/smoke/$APP_NAME" "$SCRATCH/smoke-run" ||
  die "the app from $ZIP_ASSET did not start capturing (above). Nothing was published."
timed "smoke launch" "$((SECONDS - t0))"

step "Verifying the disk image"
cp "$DMG_BUILT" "$OUT/$DMG_ASSET"
hdiutil verify -quiet "$OUT/$DMG_ASSET" || die "hdiutil cannot verify $OUT/$DMG_ASSET."
mkdir "$SCRATCH/dmg"
hdiutil attach -quiet -nobrowse -readonly -noautoopen -mountpoint "$SCRATCH/dmg" "$OUT/$DMG_ASSET" ||
  die "could not mount $OUT/$DMG_ASSET to check it."
MOUNTED="$SCRATCH/dmg"
verify "$SCRATCH/dmg/$APP_NAME" "the app on the disk image"
hdiutil detach -quiet "$MOUNTED"
MOUNTED=""

# ── 5. Write the release ───────────────────────────────────────────────────────────────────────
step "Writing the release files"
cp "$TARBALL" "$OUT/$TARBALL_ASSET"
cp "$TARBALL.sig" "$OUT/$SIG_ASSET"
manifest latest-json "$VERSION" "$BASE" "$OUT/$SIG_ASSET" "$(date -u +%Y-%m-%dT%H:%M:%SZ)" ${NOTES:+"$NOTES"} >"$OUT/latest.json"
manifest installer scripts/install.sh "$BASE" "$SIGNER_SHA1" >"$OUT/install.sh"
chmod 755 "$OUT/install.sh"
ZIP_SHA="$(shasum -a 256 "$OUT/$ZIP_ASSET" | awk '{ print $1 }')"
# The cask is not a release asset: it is committed to the tap (the same repository), so it is
# written beside the assets and left out of SHA256SUMS.
manifest cask packaging/homebrew/Casks/dibs.rb "$VERSION" "$ZIP_SHA" "$BASE" >"$OUT/dibs.rb"
ASSETS="$(manifest assets)"
# shellcheck disable=SC2086 # ASSETS is a fixed list of names without spaces, split on purpose.
(cd "$OUT" && shasum -a 256 $ASSETS >SHA256SUMS)

# ── 6. Sizes (roadmap step 9: "write the size down") ──────────────────────────────────────────
step "Sizes"
executable="$APP/Contents/MacOS/$(/usr/libexec/PlistBuddy -c 'Print :CFBundleExecutable' "$APP/Contents/Info.plist")"
{
  printf '%s %s (%s), built %s\n\n' "$PRODUCT" "$VERSION" "$COMMIT" "$(date -u +%Y-%m-%dT%H:%M:%SZ)"
  for name in "$DMG_ASSET" "$ZIP_ASSET" "$TARBALL_ASSET"; do
    printf '  %-34s %10s  (%s bytes)\n' "$name" "$(human "$(bytes "$OUT/$name")")" "$(bytes "$OUT/$name")"
  done
  app_kb="$(du -sk "$APP" | awk '{ print $1 }')"
  printf '  %-34s %10s\n' "$APP_NAME on disk" "$(human $((app_kb * 1024)))"
  printf '  %-34s %10s  (%s bytes)\n' "executable, universal" "$(human "$(bytes "$executable")")" "$(bytes "$executable")"
  for arch in arm64 x86_64; do
    lipo "$executable" -thin "$arch" -output "$SCRATCH/slice-$arch"
    printf '  %-34s %10s  (%s bytes)\n' "executable, $arch slice" "$(human "$(bytes "$SCRATCH/slice-$arch")")" "$(bytes "$SCRATCH/slice-$arch")"
  done
} | tee "$OUT/SIZES.txt"

# ── 7. What to run next. Printed, never run. ───────────────────────────────────────────────────
REPO="${BASE#https://github.com/}"
step "Done. $PRODUCT $VERSION is in $OUT. Nothing has been published."
if [ "$REPO" != "$BASE" ]; then
  cat <<EOF

To publish (this script never does):

  # 1. As a DRAFT first. The moment a release is published and marked latest, every installed
  #    copy's next check fetches latest.json and then the tarball, so every asset has to be up
  #    before it is visible.
  gh release create $TAG --repo $REPO --draft --title "$PRODUCT $VERSION" \\
    ${NOTES:+--notes-file "$NOTES" }\\
    $(for a in $ASSETS SHA256SUMS; do printf '"%s" ' "$OUT/$a"; done)

  # 2. Then publish it as latest.
  gh release edit $TAG --repo $REPO --draft=false --latest

  # 3. The Homebrew tap is the same repository: commit the rendered cask to Casks/dibs.rb.
  cp "$OUT/dibs.rb" <checkout of $REPO>/Casks/dibs.rb   # then commit and push there

  # 4. Tag the source it came from, in this repository.
  git tag -a $TAG -m "$PRODUCT $VERSION" $COMMIT

  # 5. Bump [package] version in src-tauri/Cargo.toml and "version" in package.json for the next one.
EOF
else
  say "The base $BASE is not on GitHub, so there is no gh command to print. Upload the files in $OUT named in SHA256SUMS, and SHA256SUMS itself, to $BASE/releases/download/$TAG/, and make $BASE/releases/latest/download/ serve the same files."
fi
