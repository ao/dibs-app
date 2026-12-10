#!/usr/bin/env bash
# Install Dibs. The one command a tester runs:
#
#   curl -fsSL https://github.com/ao/dibs-homebrew-tap/releases/latest/download/install.sh | bash
#
# Every update after this one arrives through Dibs itself — About → Check for updates, or the
# banner it shows when a new version exists — so this runs once per Mac.
#
# This installs 0.5.1 and later: the bundle and release asset share one basename, "Dibs.app"
# inside "Dibs.zip". An older DIBS_VERSION is refused by the signature check below, which names
# the certificate it found. Every path remains quoted because the install directory is
# user-selectable and may contain spaces.
#
# ── Why a script and not "download the DMG" ──────────────────────────────────────────────────
# Dibs is signed with a self-signed identity ("Dibs Signing") and is not notarised, because that
# needs a paid Apple Developer ID. Gatekeeper rejects such an app — but only a copy carrying the
# `com.apple.quarantine` flag, and only apps that opt in set that flag: browsers, Mail, AirDrop,
# Homebrew. `curl` does not. So a copy fetched here opens normally, where the same file
# downloaded in Safari would be refused. docs/distribution.md has the whole argument and the
# other two routes.
#
# ── What it does, in this order, and why the order is the point ──────────────────────────────
#   1. checks this Mac runs a macOS the app supports                     (nothing touched yet)
#   2. works out which release it is installing                       (nothing touched yet)
#   3. picks the install directory — where a copy of this app (bundle id com.ataiva.dibs, or a
#      0.5.0's, which had the id before it) already is, and never where only something else of
#      that name is — and refuses if the "Dibs.app" already there is not this app: an unrelated
#      app is never moved                                               (nothing touched yet)
#   4. asks AppKit which copies of the app are running, by either id; a failure to ask is a
#      refusal, never "none are running"                              (nothing touched yet)
#   5. downloads the app and the release's SHA256SUMS — from one release, its tag resolved once —
#      into a temp dir                                                  (nothing touched yet)
#   6. VERIFIES THE CHECKSUM, then the signature against the full designated requirement —
#      identifier AND certificate — not the certificate's name. A download is accepted under
#      com.ataiva.dibs alone, never a 0.5.0's id                       (nothing touched yet)
#   7. stages the new app beside the old one, moves the old one aside, renames the new one in —
#      each step reversed if the next one fails — and only then moves the old one to the Trash.
#      The running copy keeps running.
#   8. only once the new copy is in place, quits the old one gracefully — never kill -9 — and
#      opens the new one, then prints the one step no script can do: granting Accessibility.
# So a failure at any step leaves a working copy running, and says where every copy is.
# Never sudo: /Applications if this account can write there, else ~/Applications.
#
# ── Settings (environment) ───────────────────────────────────────────────────────────────────
#   DIBS_VERSION=0.5.1    install that release instead of the latest
#   DIBS_INSTALL_DIR=…    install there instead of choosing /Applications or ~/Applications
#   DIBS_NO_LAUNCH=1      install, but neither quit a running copy nor open the new one —
#                              the running copy stays the previous version until it is reopened
#   DIBS_BASE=…           where releases live. The default below is rewritten by
#                              scripts/release.sh from tauri.conf.json, so a published copy
#                              always points at the repository that published it.
#
# Written for /bin/bash 3.2, which is what macOS runs for `| bash`: no arrays under `set -u`,
# no `${var,,}`, no `mapfile`. Everything runs inside `main`, called on the last line, so a
# download cut off half-way through this file executes nothing.
set -euo pipefail

DIBS_BASE="${DIBS_BASE:-https://github.com/ao/dibs-homebrew-tap}"
DIBS_VERSION="${DIBS_VERSION:-}"
DIBS_INSTALL_DIR="${DIBS_INSTALL_DIR:-}"
DIBS_NO_LAUNCH="${DIBS_NO_LAUNCH:-}"
# The bundle's LSMinimumSystemVersion (tauri.conf.json → bundle.macOS.minimumSystemVersion).
DIBS_MIN_MACOS="13.0"
# The code-signing identity every release is signed with. Accessibility is granted per
# signature, so a copy signed by anything else would install fine and silently lose paste-back.
DIBS_SIGNER="Dibs Signing"
DIBS_BUNDLE_ID="com.ataiva.dibs"
# The bridge from 0.5.0 (src-tauri/src/bridge_0_5_0.rs, which 0.5.2 deletes, and this line and its
# uses with it): a 0.5.0 Dibs.app is this app under the bundle id it had before 0.5.1, so the copy
# already installed and a running one are recognised by that id too (`is_our_id`,
# `running_copies`). A download never is: what this installs is 0.5.1 or later.
BRIDGE_0_5_0_BUNDLE_ID="dev.magpie.app" # bridge-0.5.0: a 0.5.0 Dibs.app carries the id before 0.5.1
# The certificate itself — its SHA-1, lowercase, as a designated requirement spells it. The name
# alone is not enough: a "Dibs Signing" recreated on another Mac has the same name and a different
# key. Rendered in by scripts/release.sh from its SIGNER_SHA1; the in-app updater and release.sh's
# own gate pin the same requirement.
DIBS_SIGNER_LEAF="be2dfd508ea2a77e14d90cfb75b23f9d42abce7f"
DIBS_REQUIREMENT="identifier \"$DIBS_BUNDLE_ID\" and certificate leaf = H\"$DIBS_SIGNER_LEAF\""
# The bundle is tauri.conf.json's productName, and the zip is release-manifest.mjs's asset name,
# which shares the bundle's basename.
NEW_APP="Dibs.app"
NEW_ZIP="Dibs.zip"

say() { printf '%s\n' "$*"; }
step() { printf '\n==> %s\n' "$*"; }
die() {
  printf '\ndibs install: %s\n' "$*" >&2
  exit 1
}

# version_at_least 13.4.1 13.0 → true. Numeric per component, missing components are 0.
version_at_least() {
  local have="$1" want="$2" h1 h2 h3 w1 w2 w3
  IFS=. read -r h1 h2 h3 <<EOF
$have
EOF
  IFS=. read -r w1 w2 w3 <<EOF
$want
EOF
  h1=${h1:-0} h2=${h2:-0} h3=${h3:-0} w1=${w1:-0} w2=${w2:-0} w3=${w3:-0}
  [ "$h1" -gt "$w1" ] && return 0
  [ "$h1" -lt "$w1" ] && return 1
  [ "$h2" -gt "$w2" ] && return 0
  [ "$h2" -lt "$w2" ] && return 1
  [ "$h3" -ge "$w3" ]
}

fetch() {
  # `=https,file`: https for real releases, file:// so a release can be tried from disk before
  # it is published (DIBS_BASE=file:///path/to/artifacts). Redirects stay on curl's default
  # protocol list, which excludes file.
  curl -fsSL --proto '=https,file' --tlsv1.2 --retry 2 -o "$2" "$1" ||
    die "could not download $1"
}

osa() { /usr/bin/osascript "$@"; }

# Where the release's files are: one release, pinned, so the app and its checksums come from the
# same one. DIBS_VERSION names it. Otherwise GitHub's `latest` is resolved once, here, to the tag
# it redirects to: fetching each file through `latest` was two redirects, and a release published
# between them paired one release's zip with the next one's SHA256SUMS. A base with no
# redirect to read — a release on disk (`file://`), or a request that failed — keeps `latest`, and
# the download right after it says what is wrong. The tag is only ever put back under DIBS_BASE,
# and only if it looks like one, so the redirect cannot send the download anywhere else.
release_download() {
  if [ -n "${DIBS_VERSION:-}" ]; then
    printf '%s/releases/download/v%s\n' "$DIBS_BASE" "${DIBS_VERSION#v}"
    return 0
  fi
  local redirect tag
  redirect="$(curl -fsS --proto '=https,file' --tlsv1.2 --retry 2 -o /dev/null -w '%{redirect_url}' \
    "$DIBS_BASE/releases/latest/download/SHA256SUMS" 2>/dev/null)" || redirect=""
  case "$redirect" in
    */releases/download/*/SHA256SUMS)
      tag="${redirect%/SHA256SUMS}"
      tag="${tag##*/}"
      case "$tag" in
        "" | *[!A-Za-z0-9._-]*) ;;
        *)
          printf '%s/releases/download/%s\n' "$DIBS_BASE" "$tag"
          return 0
          ;;
      esac
      ;;
  esac
  printf '%s/releases/latest/download\n' "$DIBS_BASE"
}

# Running copies of the app as "pid<TAB>bundle path" lines, from AppKit rather than `ps`, so a
# dev build or a second copy elsewhere is reported by where it actually lives. Split on the tab,
# never on spaces: a user-selected parent folder may contain them. Asked for by both ids: a 0.5.0
# running from the path being replaced has to be quit like any other copy, and one running
# elsewhere holds the hotkeys like any other.
#
# Its failure is the caller's to handle, and the caller refuses: this used to end in `|| true`,
# which turned "could not ask" into "nothing is running" — and a copy running from the very path
# being replaced would then never be quit.
running_copies() {
  osa -l JavaScript -e "
    ObjC.import('AppKit');
    var out = [];
    ['$DIBS_BUNDLE_ID', '$BRIDGE_0_5_0_BUNDLE_ID'].forEach(function (id) {
      var apps = \$.NSRunningApplication.runningApplicationsWithBundleIdentifier(id);
      for (var i = 0; i < apps.count; i++) {
        var a = apps.objectAtIndex(i);
        out.push(a.processIdentifier + '\t' + ObjC.unwrap(a.bundleURL.path));
      }
    });
    out.join('\n');"
}

# A directory, resolved: symlinks followed, no trailing slash. AppKit reports running copies by
# resolved path, so the target has to be spelled the same way to be recognised.
resolved_dir() { (cd "$1" 2>/dev/null && pwd -P); }

# The bundle identifier of the app at $1, or nothing.
bundle_id() {
  /usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$1/Contents/Info.plist" 2>/dev/null || true
}

# Whether $1 is a bundle id this app has had: $DIBS_BUNDLE_ID, or $BRIDGE_0_5_0_BUNDLE_ID, a
# 0.5.0's. Only for a copy already installed: a download is checked against $DIBS_BUNDLE_ID alone.
is_our_id() {
  [ "$1" = "$DIBS_BUNDLE_ID" ] || [ "$1" = "$BRIDGE_0_5_0_BUNDLE_ID" ]
}

# Whether $1 is a copy of this app: a real bundle, not a link, whose identifier is one this app
# has had (`is_our_id`). Its name says nothing: macOS's volumes are case-insensitive by default,
# so a path in /Applications may be another app's of the same name in another case; and a link's
# identifier is its target's, which the moves below would not touch.
is_ours() {
  [ -d "$1" ] && [ ! -L "$1" ] && is_our_id "$(bundle_id "$1")"
}

# Where to install, given the system's Applications folder ($1) and the user's ($2):
# DIBS_INSTALL_DIR when it is set; else the folder that holds a copy of this app, because
# replacing it in place keeps the Dock, Login Items and anything else that points at that path;
# else $1 if this account can write there, else $2. Only a copy of this app decides (`is_ours`):
# another app at that path once did, so a standard account with an unrelated app in /Applications
# was sent to a folder it cannot write, and refused.
install_dir() {
  if [ -n "${DIBS_INSTALL_DIR:-}" ]; then
    printf '%s\n' "$DIBS_INSTALL_DIR"
  elif is_ours "$1/$NEW_APP"; then
    printf '%s\n' "$1"
  elif is_ours "$2/$NEW_APP"; then
    printf '%s\n' "$2"
  elif [ -w "$1" ]; then
    printf '%s\n' "$1"
  else
    printf '%s\n' "$2"
  fi
}

# Ask one process to quit the way the menu bar's Quit does — AppKit's terminate, addressed by
# pid, so the app's own shutdown runs. Then wait. Never a signal: SIGTERM runs no destructors in
# this app, and SIGKILL could land mid-write.
quit_and_wait() {
  local pid="$1" waited=0
  /usr/bin/osascript -l JavaScript -e "
    ObjC.import('AppKit');
    var a = \$.NSRunningApplication.runningApplicationWithProcessIdentifier($pid);
    a.isNil() ? false : a.terminate();" >/dev/null 2>&1 || true
  while kill -0 "$pid" 2>/dev/null; do
    waited=$((waited + 1))
    [ "$waited" -gt 50 ] && return 1
    sleep 0.2
  done
  return 0
}

# Move a bundle to the Trash through NSFileManager, so Finder's Put Back works and no Apple
# Event to Finder (and no Automation permission prompt) is involved.
#
# Both out-parameters are null. Measured on macOS 26.7.1: passing a JXA `Ref()` for either the
# resulting URL or the error makes osascript segfault (exit 139) as soon as NSFileManager writes
# to it — on failure *and* on success — so the reason for a refusal cannot be read back, and
# this script never relies on knowing where in the Trash a copy went.
trash() {
  osa -l JavaScript - "$1" <<'JXA' >/dev/null
ObjC.import('Foundation');
function run(argv) {
  var ok = $.NSFileManager.defaultManager.trashItemAtURLResultingItemURLError(
    $.NSURL.fileURLWithPath(argv[0]), null, null);
  if (!ok) throw new Error('refused');
  return 'trashed';
}
JXA
}

main() {
  [ "$(uname -s)" = "Darwin" ] || die "Dibs is a macOS app; this is $(uname -s)."

  step "Checking this Mac"
  local macos
  macos="$(sw_vers -productVersion)"
  version_at_least "$macos" "$DIBS_MIN_MACOS" ||
    die "Dibs needs macOS $DIBS_MIN_MACOS or later; this Mac runs $macos."
  say "macOS $macos — supported (needs $DIBS_MIN_MACOS or later)."

  local download app zip product
  download="$(release_download)"
  app="$NEW_APP"
  zip="$NEW_ZIP"
  product="${app%.app}"

  # Where it goes. An existing copy of this app decides — replacing it in place keeps the Dock,
  # Login Items and anything else that points at that path — and otherwise /Applications if this
  # account can write there, else ~/Applications (`install_dir`). Never sudo: a script piped into
  # bash asking for an administrator password is exactly what a user should refuse.
  local dest_choice dest
  dest_choice="$(install_dir "/Applications" "$HOME/Applications")"
  # Resolved now, before anything else reads it: the comparison with running copies below, and
  # every message, use this spelling.
  if [ -d "$dest_choice" ]; then
    dest="$(resolved_dir "$dest_choice")" || die "could not read $dest_choice. Nothing was changed."
  else
    dest="$dest_choice"
  fi
  local target="${dest%/}/$app"

  # Only this app is ever replaced. Something else that happens to be called "Dibs.app" is
  # the user's, and this script does not move it, rename it or trash it — nor a symlink of that
  # name, whose target the identity check below would read and the moves would not touch. A
  # 0.5.0 is this app (`is_our_id`), and is replaced; its Accessibility switch, granted to the
  # certificate before 0.5.1, does not carry over, which the last step says.
  [ ! -L "$target" ] ||
    die "$target is a symbolic link, not an app. This script only ever replaces a real $app, so it has not touched the link or what it points to. Nothing was changed."
  local replacing_0_5_0=""
  if [ -e "$target" ]; then
    local existing_id
    existing_id="$(bundle_id "$target")"
    is_our_id "$existing_id" ||
      die "$target is not $product (its bundle identifier is '${existing_id:-unreadable}'). This script only ever replaces a copy of $product, so it has not touched it. Nothing was changed. Move that app elsewhere, or install somewhere else with DIBS_INSTALL_DIR=…"
    if [ "$existing_id" = "$BRIDGE_0_5_0_BUNDLE_ID" ]; then replacing_0_5_0=1; fi
  fi
  # Every running copy, asked for before anything is downloaded or moved. A failure to ask is a
  # refusal: carrying on as if none were running could replace the bundle under a running copy
  # without ever quitting it.
  local copies
  copies="$(running_copies)" ||
    die "could not ask macOS which copies of $product are running (osascript failed, above). Nothing was changed."
  local replacing="" others="" line pid path resolved tab
  tab="$(printf '\t')"
  while IFS= read -r line; do
    [ -n "$line" ] || continue
    pid="${line%%"$tab"*}"
    path="${line#*"$tab"}"
    resolved="$(resolved_dir "$path" || printf '%s' "$path")"
    if [ "$resolved" = "$target" ]; then
      replacing="$replacing $pid"
    else
      others="$others  pid $pid  $path
"
    fi
  done <<EOF
$copies
EOF

  # Global, not `local`: the EXIT trap runs after `main` has returned, when a local is gone and
  # `set -u` would turn the cleanup itself into an error. Our own temp dir and nothing else.
  DIBS_TMP="$(mktemp -d -t dibs-install)"
  trap 'rm -rf "$DIBS_TMP"' EXIT
  local tmp="$DIBS_TMP"

  step "Downloading from $download"
  fetch "$download/$zip" "$tmp/$zip"
  fetch "$download/SHA256SUMS" "$tmp/SHA256SUMS"

  step "Verifying the download"
  local expected actual
  expected="$(awk -v z="$zip" '$2 == z || $2 == "*" z { print $1 }' "$tmp/SHA256SUMS")"
  [ -n "$expected" ] || die "SHA256SUMS has no line for $zip — this is not a release of $product."
  actual="$(shasum -a 256 "$tmp/$zip" | awk '{ print $1 }')"
  [ "$actual" = "$expected" ] ||
    die "checksum mismatch for $zip (expected $expected, got $actual). Nothing was changed."
  say "SHA-256 matches the release: $actual"

  ditto -x -k "$tmp/$zip" "$tmp/unpacked" || die "could not unpack $zip. Nothing was changed."
  local staged="$tmp/unpacked/$app"
  [ -d "$staged" ] || die "$zip does not contain $app. Nothing was changed."

  codesign --verify --deep --strict "$staged" 2>/dev/null ||
    die "the downloaded $app's code signature is not valid. Nothing was changed."
  local authority identifier
  authority="$(codesign -dvv "$staged" 2>&1 | sed -n 's/^Authority=//p' | head -n 1)"
  identifier="$(codesign -dv "$staged" 2>&1 | sed -n 's/^Identifier=//p')"
  [ "$identifier" = "$DIBS_BUNDLE_ID" ] ||
    die "the download is '$identifier', not $DIBS_BUNDLE_ID. Nothing was changed."
  # The designated requirement, whole: what macOS stored when the user granted Accessibility.
  # `-R` and `=…` are two arguments; `-R=…` would hand codesign a syntax error.
  codesign --verify --deep --strict -R "=$DIBS_REQUIREMENT" "$staged" 2>/dev/null ||
    die "the download is signed by '${authority:-nobody (ad-hoc)}', not by the $DIBS_SIGNER certificate every installed copy trusts ($DIBS_SIGNER_LEAF). Installing it would silently switch off paste-back, because macOS grants Accessibility per signature. Nothing was changed."
  say "Signed by $authority, certificate $DIBS_SIGNER_LEAF ($identifier)."

  mkdir -p "$dest" || die "could not create $dest. Nothing was changed."
  dest="$(resolved_dir "$dest")" || die "could not read $dest. Nothing was changed."
  target="$dest/$app"
  if [ ! -w "$dest" ]; then
    [ -e "$target" ] ||
      die "$dest is not writable by this account, and this script never uses sudo. Install somewhere it can write with DIBS_INSTALL_DIR=…, or ask an administrator to. Nothing was changed."
    die "$dest is not writable by this account, and this script never uses sudo. Move $target to the Trash yourself (or ask an administrator to), then run this again. Nothing was changed."
  fi

  # The replacement, as renames that can each be undone — and the running copy, if any, keeps
  # running until the new one is in place.
  #   a. stage the new app beside the target, so the final step is a rename on one volume;
  #   b. move the old one aside;
  #   c. rename the new one in (on failure, the old one goes back);
  #   d. move the old one to the Trash — the only step that cannot be undone from here, which
  #      is why it comes after the new copy is safely in place.
  local work="$dest/.dibs-install-$$"
  step "Installing to $target"
  mkdir "$work" || die "could not create $work. Nothing was changed."
  if ! mv "$staged" "$work/new.app"; then
    rm -rf "$work"
    die "could not copy the new $product into $dest. Nothing was changed."
  fi
  if [ -e "$target" ] && ! mv "$target" "$work/previous.app" 2>/dev/null; then
    rm -rf "$work/new.app" && rmdir "$work"
    die "macOS would not let this script move $target. If it says Terminal is not allowed to modify apps, allow it in System Settings → Privacy & Security → App Management, or drag $product to the Trash yourself, then run this again. Nothing was changed: the old copy is still at $target${replacing:+, and still running}."
  fi
  if ! mv "$work/new.app" "$target"; then
    local back=1
    if [ -e "$work/previous.app" ]; then mv "$work/previous.app" "$target" || back=0; fi
    if [ "$back" = 1 ]; then
      rm -rf "$work"
      die "could not move the new $product into place. The old copy is back where it was${replacing:+ and still running}. Nothing was changed."
    fi
    die "could not move the new $product into place, and could not put the old copy back either. It is in $work${replacing:+ (and still running from there)}; the new one is at $work/new.app. Move the one you want to $target to finish."
  fi
  local version
  version="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "$target/Contents/Info.plist" 2>/dev/null || echo '?')"
  say "$product $version installed."
  local previous="$work/previous.app"
  if [ -e "$previous" ]; then
    if trash "$previous"; then
      say "The previous copy is in the Trash — Finder's Put Back restores it."
    else
      say "macOS would not move the previous copy to the Trash; it is at $previous. Drag it to the Trash when you like."
    fi
  fi
  rmdir "$work" 2>/dev/null || true
  # Only now is the old copy asked to quit — it has been running from its moved bundle while
  # the new one went in. If it will not quit, the new one is installed and the user is told
  # exactly that, rather than left with neither. With DIBS_NO_LAUNCH nothing would reopen it,
  # so it is not quit at all: quitting and not opening is how a user ends up with no copy running.
  if [ -n "$replacing" ] && [ -n "${DIBS_NO_LAUNCH:-}" ]; then
    say "The copy that is running is still the previous version: DIBS_NO_LAUNCH is set, so it was neither quit nor reopened. Quit it and open $target to switch."
  else
    for pid in $replacing; do
      step "Quitting the previous copy (pid $pid)"
      quit_and_wait "$pid" ||
        die "$product $version is installed at $target, but the previous copy (pid $pid) did not quit within 10 seconds and is still running. Quit it from its menu bar icon, then open $target."
      say "Quit."
    done
  fi

  if [ -n "$others" ]; then
    printf '\nAnother copy of %s is still running, and it holds the hotkeys:\n%s' "$product" "$others"
    say "Not opening the new one beside it. Quit that one, then open $target."
  elif [ -n "${DIBS_NO_LAUNCH:-}" ]; then
    say "Not opening it (DIBS_NO_LAUNCH is set)."
  else
    open "$target" || say "Could not open it automatically — open $target yourself."
  fi

  local carries="If an earlier copy with this same signature already had the switch on, it carries over."
  [ -z "$replacing_0_5_0" ] ||
    carries="The copy this replaced was 0.5.0, signed by the certificate before 0.5.1, so its switch does not carry over: switch $product on again."
  cat <<EOF

One step left, and no script can do it for you: let $product paste.

  System Settings → Privacy & Security → Accessibility → switch on $product

  (open "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility"
   opens that pane.) Until then $product copies but cannot paste for you, and says so.
  $carries

Updates arrive in $product itself from now on: it checks shortly after it starts and once a
day, and installs nothing until you choose "Restart to update". Settings → General → "Check
for updates automatically" turns the checks off.
EOF
}

main "$@"
