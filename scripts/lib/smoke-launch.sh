# Sourced by scripts/release.sh. Functions only — sourcing this runs nothing.
#
# running_copy_pid <bundle id> [<executable name>…]
#
# The pid of a running copy of the app, or nothing (and status 1). A copy is found two ways, and
# either is enough. First by bundle id, through AppKit, as install.sh's running_copies does: that
# finds every copy whatever its executable is called. Then by executable name, for when AppKit
# cannot be asked. The names default to DIBS_RUNNING_NAMES, else "Dibs" (tauri.conf.json's
# mainBinaryName; 0.5.0's executable is also `Dibs`, so a running 0.5.0 is refused too). An empty bundle id skips the AppKit question (the stand-in apps in the tests have none).
running_copy_pid() {
  local id="$1" pid name
  shift
  # shellcheck disable=SC2086 # a fixed list of names without spaces, split on purpose
  [ "$#" -gt 0 ] || set -- ${DIBS_RUNNING_NAMES:-Dibs}
  if [ -n "$id" ]; then
    pid="$(osascript -l JavaScript -e "
      ObjC.import('AppKit');
      var apps = \$.NSRunningApplication.runningApplicationsWithBundleIdentifier('$id');
      apps.count > 0 ? String(apps.objectAtIndex(0).processIdentifier) : '';" 2>/dev/null || true)"
    case "$pid" in '' | *[!0-9]*) ;; *) printf '%s\n' "$pid"; return 0 ;; esac
  fi
  for name in "$@"; do
    pid="$(pgrep -x "$name" | head -n 1 || true)"
    [ -z "$pid" ] || { printf '%s\n' "$pid"; return 0; }
  done
  return 1
}

# smoke_launch <app> <scratch>
#
# Start the app the way it will be started, from a folder that is not /Applications, and wait for
# "clipboard capture started" in its log: the line lib.rs writes once the poller is running, which
# is after the database is open and migrated, the settings are read and the plugins are up. Then
# quit it. Every check before this one looks at the bundle; this is the one that runs it.
#
# HOME is <scratch>/home for the launch. The app finds its database, settings, log and login item
# from HOME, so the launch starts from nothing and cannot:
#   - migrate the owner's dibs.db before they have chosen to install this build (an older
#     installed copy would then run against a newer database);
#   - record their clipboard into their history while it runs;
#   - touch their login item.
# Its log is therefore "<scratch>/home/Library/Logs/Dibs/dibs.log", not
# "~/Library/Logs/Dibs/" (src-tauri/src/diagnostics.rs names the folder after the product).
# Both paths stay quoted because the scratch directory is caller-provided and may contain spaces.
#
# It refuses while a copy of the app is running. The single-instance socket is
# /tmp/<identifier>_si.sock, whatever HOME says, so a running copy would be told about this launch
# and, this copy being at least as new, would hand over to it — quitting the owner's copy for one
# in a folder that is about to be deleted. Quit Dibs first.
#
# DIBS_SMOKE_TIMEOUT (seconds, default 60) bounds the wait. One "ok:" line on success; on
# failure the reason and the log's last lines on stderr, and return 1. Bash 3.2.
smoke_launch() {
  local app="$1" scratch="$2" timeout="${DIBS_SMOKE_TIMEOUT:-60}"
  local name exe id home log pid running ticks waited forced status line
  _smoke_fail() {
    printf 'FAIL: smoke launch of %s: %s\n' "$app" "$1" >&2
    if [ -f "$log" ]; then
      printf '  the last lines of %s:\n' "$log" >&2
      tail -n 15 "$log" | sed 's/^/    /' >&2
    fi
  }

  name="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleExecutable' "$app/Contents/Info.plist" 2>/dev/null || true)"
  id="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$app/Contents/Info.plist" 2>/dev/null || true)"
  exe="$app/Contents/MacOS/$name"
  log="$scratch/home/Library/Logs/Dibs/dibs.log"
  [ -n "$name" ] && [ -x "$exe" ] || { _smoke_fail "no executable in the bundle"; return 1; }

  # By the candidate's bundle id, its own executable name, and the default running names
  # (running_copy_pid, above).
  # shellcheck disable=SC2086 # a fixed list of names without spaces, split on purpose
  running="$(running_copy_pid "$id" "$name" ${DIBS_RUNNING_NAMES:-Dibs} || true)"
  if [ -n "$running" ]; then
    _smoke_fail "a copy of Dibs is running (pid $running). It would take this launch as a request to hand over to this copy. Quit Dibs (menu bar icon → Quit) and run this again."
    return 1
  fi

  home="$scratch/home"
  mkdir -p "$home"
  # RUST_LOG unset: one that parses replaces the app's shipped log filter (diagnostics.rs), and
  # RUST_LOG=warn in the caller's shell would hide the very line this waits for.
  env -u RUST_LOG HOME="$home" "$exe" >"$scratch/stdout.log" 2>&1 &
  pid=$!
  # Stopped mid-launch — a Ctrl-C, a kill — the app goes too. A non-interactive bash starts a
  # background job with SIGINT ignored, so it would otherwise outlive the release in a folder the
  # release's cleanup is about to delete, holding the single-instance socket.
  _smoke_pid=$pid
  trap 'kill -KILL "$_smoke_pid" 2>/dev/null; trap - INT TERM HUP; exit 130' INT TERM HUP

  ticks=0
  while ! grep -q 'clipboard capture started' "$log" 2>/dev/null; do
    if ! kill -0 "$pid" 2>/dev/null; then
      wait "$pid"
      status=$?
      trap - INT TERM HUP
      _smoke_fail "it exited (status $status) before \"clipboard capture started\""
      return 1
    fi
    if [ "$ticks" -ge $((timeout * 10)) ]; then
      { kill -KILL "$pid" && wait "$pid"; } 2>/dev/null
      trap - INT TERM HUP
      _smoke_fail "no \"clipboard capture started\" within $timeout s"
      return 1
    fi
    sleep 0.1
    ticks=$((ticks + 1))
  done

  waited=$ticks
  # Quit it: SIGTERM, then SIGKILL if it is still there 10 s later. In one group with stderr closed
  # off: bash reports a job that a signal ended ("Terminated: 15") on its own stderr as soon as it
  # reaps it, mid-loop. The signal was ours, so the report is noise.
  forced=0
  {
    kill -TERM "$pid"
    ticks=0
    while kill -0 "$pid" && [ "$ticks" -lt 100 ]; do
      sleep 0.1
      ticks=$((ticks + 1))
    done
    if kill -0 "$pid"; then
      forced=1
      kill -KILL "$pid"
    fi
    wait "$pid"
  } 2>/dev/null
  trap - INT TERM HUP
  [ "$forced" = 0 ] || printf 'warning: %s did not quit on SIGTERM within 10 s; killed\n' "$name" >&2

  line="$(grep -m 1 'panicked' "$log" 2>/dev/null || true)"
  if [ -n "$line" ]; then
    _smoke_fail "it panicked: $line"
    return 1
  fi
  echo "ok: smoke launch — \"clipboard capture started\" after $((waited / 10)).$((waited % 10)) s, then quit (HOME=$home)"
}
