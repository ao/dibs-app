# Sourced by scripts/release.sh. Functions only — sourcing this runs nothing.
#
# `check_app` is the gate every artefact passes before release.sh prints a publish command: the
# .app the build produced, the copy unpacked from the updater tarball, the copy unpacked from the
# zip the installer downloads, and the copy on the disk image. Four copies because each is made by
# a different tool (the bundler, the bundler's tar, ditto, hdiutil), and a release is only as good
# as the copy a user actually receives. `release-checks.test.mjs` builds a bundle that fails each
# check for real.
#
# Bash 3.2, which is what /usr/bin/env bash finds on this Mac: no associative arrays, no `${x,,}`.

# check_app <app> <identity> <certificate SHA-1> <bundle id> <version> <arch>...
#
# One "ok:" line per property on stdout; on the first failure, the reason on stderr and return 1.
# Ordered cheapest and most structural first, so the reason given is the most basic thing wrong.
check_app() {
  local app="$1" identity="$2" sha1="$3" bundle_id="$4" version="$5"
  shift 5
  local plist="$app/Contents/Info.plist"

  _check_fail() {
    printf 'FAIL: %s: %s\n' "$app" "$1" >&2
    return 1
  }

  [ -f "$plist" ] || { _check_fail "not an app bundle (no Contents/Info.plist)"; return 1; }

  local got_id got_version executable
  got_id="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$plist" 2>/dev/null || true)"
  [ "$got_id" = "$bundle_id" ] ||
    { _check_fail "bundle identifier is '$got_id', not $bundle_id"; return 1; }
  echo "ok: identifier $got_id"

  # The updater offers a release when latest.json's version is newer than the running one. A
  # tarball holding a different version than latest.json announces would install, relaunch, and
  # be offered again on the next check, for ever.
  got_version="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "$plist" 2>/dev/null || true)"
  [ "$got_version" = "$version" ] ||
    { _check_fail "bundle version is '$got_version', but this release is $version"; return 1; }
  echo "ok: version $got_version"

  executable="$app/Contents/MacOS/$(/usr/libexec/PlistBuddy -c 'Print :CFBundleExecutable' "$plist" 2>/dev/null || true)"
  [ -f "$executable" ] || { _check_fail "no executable at $executable"; return 1; }
  local archs arch
  archs="$(lipo -archs "$executable" 2>/dev/null || true)"
  for arch in "$@"; do
    case " $archs " in
      *" $arch "*) ;;
      *)
        _check_fail "the executable is '${archs:-unreadable}' and has no $arch slice — an $( [ "$arch" = x86_64 ] && echo Intel || echo 'Apple silicon') Mac could not run this"
        return 1
        ;;
    esac
  done
  echo "ok: architectures $archs"

  local verify_out
  verify_out="$(codesign --verify --deep --strict "$app" 2>&1)" ||
    { _check_fail "the code signature does not verify: $verify_out"; return 1; }
  echo "ok: codesign --verify --deep --strict"

  # `--verify` accepts an ad-hoc signature — it is a valid signature, just not anyone's — so the
  # authority is checked separately. Ad-hoc is what `tauri build` produces without an identity,
  # and it installs and runs with paste-back silently gone.
  local details authority
  details="$(codesign -dvv "$app" 2>&1 || true)"
  if printf '%s\n' "$details" | grep -q '^Signature=adhoc'; then
    _check_fail "ad-hoc signed, not signed by '$identity'. It would install and run, and macOS would not carry the user's Accessibility grant over to it, so paste-back would stop with nothing on screen to say why"
    return 1
  fi
  authority="$(printf '%s\n' "$details" | sed -n 's/^Authority=//p' | head -n 1)"
  [ "$authority" = "$identity" ] ||
    { _check_fail "signed by '${authority:-nobody}', not '$identity'"; return 1; }
  echo "ok: signed by $authority"

  # The designated requirement is what TCC stored when the user granted Accessibility, and what
  # the in-app updater pins (`updates::macos::check_signer`). The certificate's name is
  # not enough: a "Dibs Signing" recreated on another Mac has the same name and a different key.
  local requirement want
  requirement="$(codesign -d -r- "$app" 2>&1 | sed -n 's/^designated => //p')"
  want="$(printf '%s' "$sha1" | tr '[:upper:]' '[:lower:]')"
  case "$requirement" in
    *"certificate leaf = H\"$want\""*) ;;
    *)
      _check_fail "its designated requirement is '${requirement:-none}', not the certificate $sha1 every installed copy was granted Accessibility under — they would all refuse it as an update"
      return 1
      ;;
  esac
  echo "ok: designated requirement $requirement"
}
