#!/usr/bin/env bash
# THE HARNESS. Eight experiments, two to four containers each, one shared volume per experiment.
#
#   ./experiments/sync-container/run.sh            # everything, about 90 seconds after the build
#   ./experiments/sync-container/run.sh converge   # one experiment by name
#
# WHAT THIS PROVES AND WHAT IT DOES NOT — the short version; the long version is in README.md and a
# condensed version is printed at the end of every run, on purpose, so a green log cannot be quoted
# without it:
#   * There is NO sync code in Dibs. 21 specs, all `missing`, zero lines. Everything below runs
#     against an executable MODEL of the design written from those specs. A green run says the TEST
#     APPROACH works and these cases are reachable without a GUI and without macOS. It says nothing
#     about Dibs's sync, because Dibs has none.
#   * A shared Docker volume is a faithful model of a `LocalFolder` TRANSPORT and no model at all of
#     the iCloud DAEMON. Everything iCloud-specific is out of reach here and is listed at the end.
#
# The repository is mounted READ-ONLY in every container. Nothing in this script writes to the repo.

set -uo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO="$(cd "$HERE/../.." && pwd)"
IMAGE="dibs-sync-model:local"
AS_USER="1000:1000"
DEV_A="dev-a-0000000a"
DEV_B="dev-b-0000000b"
DEV_C="dev-c-0000000c"

ran=0
failed=0
declare -a RESULTS=()

note() { printf '\n\033[1m== %s\033[0m\n' "$*"; }
record() { # record <name> <exit code>
  ran=$((ran + 1))
  if [ "$2" -eq 0 ]; then
    RESULTS+=("PASS  $1")
  else
    RESULTS+=("FAIL  $1  (exit $2)")
    failed=$((failed + 1))
  fi
}

dkr() { # dkr <volume> <args...>   — one short-lived container, repo read-only, non-root
  local vol="$1"; shift
  docker run --rm --user "$AS_USER" -v "$vol:/nest" -v "$REPO:/repo:ro" "$IMAGE" "$@"
}

dkr_bg() { # dkr_bg <name> <volume> <args...>
  local name="$1"; local vol="$2"; shift 2
  docker rm -f "$name" >/dev/null 2>&1
  docker run -d --name "$name" --user "$AS_USER" -v "$vol:/nest" -v "$REPO:/repo:ro" "$IMAGE" "$@" >/dev/null
}

wait_for() { # wait_for <name> -> prints its log, returns its exit code
  local code
  code="$(docker wait "$1" 2>/dev/null)"
  docker logs "$1" 2>&1 | sed 's/^/    /'
  docker rm -f "$1" >/dev/null 2>&1
  return "${code:-1}"
}

fresh_volume() {
  docker volume rm -f "$1" >/dev/null 2>&1
  docker volume create "$1" >/dev/null
}

# --------------------------------------------------------------------------------------------
build() {
  note "BUILD  the image, which runs the model's unit tier as part of the build"
  docker build -q -t "$IMAGE" "$HERE" >/dev/null
  local code=$?
  if [ $code -ne 0 ]; then
    echo "    the image did not build — nothing below can run"
    record "build" $code
    return $code
  fi
  echo "    $IMAGE built"
  # Re-run the unit tier so the counts land in this log rather than only in the build cache.
  docker run --rm -v "$REPO:/repo:ro" --entrypoint cargo "$IMAGE" test --offline 2>&1 \
    | grep -E 'running|test result' | sed 's/^/    /'
  record "build+unit-tier" 0
}

provenance() {
  note "PROVENANCE  what repository the model was measured against, and that the mount refuses writes"
  fresh_volume dibs-nest-prov
  dkr dibs-nest-prov provenance --repo /repo | sed 's/^/    /'
  record "provenance" ${PIPESTATUS[0]}
  dkr dibs-nest-prov layout --device "$DEV_A" | sed 's/^/    /'
  docker volume rm -f dibs-nest-prov >/dev/null
}

# EXPERIMENT 2 in the brief's numbering: diverge, then converge.
converge() {
  note "EXPERIMENT 1  DIVERGE AND CONVERGE — two devices write concurrently, a third process asserts"
  local vol=dibs-nest-converge
  fresh_volume "$vol"

  echo "  phase 1: device A and device B write at the same time, neither having seen the other"
  dkr_bg mag-dev-a "$vol" device --nest /nest --device "$DEV_A" --role a --phase 1
  dkr_bg mag-dev-b "$vol" device --nest /nest --device "$DEV_B" --role b --phase 1
  wait_for mag-dev-a; local a=$?
  wait_for mag-dev-b; local b=$?
  record "converge.write-phase-1" $(( a + b ))

  echo "  phase 1: the observer, which wrote nothing, reads the whole Nest"
  dkr "$vol" observe --nest /nest --phase 1 | sed 's/^/    /'
  record "converge.observe-phase-1 (half-written record, 2 devices)" ${PIPESTATUS[0]}

  echo "  phase 2: the rest of A's half-written record arrives, and device C rejoins after a month"
  dkr "$vol" device --nest /nest --device "$DEV_A" --role a --phase 2 | sed 's/^/    /'
  dkr "$vol" device --nest /nest --device "$DEV_C" --role c --phase 2 | sed 's/^/    /'

  echo "  phase 2: the observer again"
  dkr "$vol" observe --nest /nest --phase 2 | sed 's/^/    /'
  record "converge.observe-phase-2 (completed record, stale rejoiner, 3 devices)" ${PIPESTATUS[0]}
  docker volume rm -f "$vol" >/dev/null
}

# EXPERIMENT 3a: is rename atomic on the shared volume, as another process sees it?
rename_atomic() {
  note "EXPERIMENT 2  IS rename(2) ATOMIC ON THE SHARED VOLUME — DIBS-M58 criterion 3"
  local vol=dibs-nest-rename
  fresh_volume "$vol"
  dkr_bg mag-watch "$vol" fs rename-watcher --nest /nest --device "$DEV_A" --seconds 10 --expect-bytes 4194304
  sleep 1
  dkr "$vol" fs rename-writer --nest /nest --device "$DEV_A" --delay-ms 20 | sed 's/^/    /'
  wait_for mag-watch
  record "fs.rename-atomic" $?
  docker volume rm -f "$vol" >/dev/null
}

# EXPERIMENT 3b: what does a reader see in the middle of an append?
midwrite() {
  note "EXPERIMENT 3  WHAT A READER SEES MID-APPEND — DIBS-496 criterion 9, through a real filesystem"
  local vol=dibs-nest-midwrite
  fresh_volume "$vol"
  dkr_bg mag-read "$vol" fs midwrite-reader --nest /nest --device "$DEV_A" --seconds 6
  sleep 1
  dkr "$vol" fs midwrite-writer --nest /nest --device "$DEV_A" --pause-ms 1500 | sed 's/^/    /'
  wait_for mag-read
  record "fs.midwrite-reader" $?
  docker volume rm -f "$vol" >/dev/null
}

# EXPERIMENT 3c: SIGKILL in the middle of a publish.
killmidwrite() {
  note "EXPERIMENT 4  SIGKILL MID-PUBLISH — DIBS-M58 criteria 4 and 5"
  local vol=dibs-nest-kill
  fresh_volume "$vol"
  echo "  a device writes a log first, so 'the reader returns what it returned before' means something"
  dkr "$vol" device --nest /nest --device "$DEV_B" --role b --phase 1 | sed 's/^/    /'
  local before
  before="$(dkr "$vol" dump --nest /nest | awk '/record\(s\) from/ {print $1}')"
  echo "  the Nest holds $before record(s) before the killed publish"
  dkr_bg mag-kill "$vol" fs kill-writer --nest /nest --device "$DEV_B"
  sleep 2
  docker kill -s KILL mag-kill >/dev/null
  docker rm -f mag-kill >/dev/null
  dkr "$vol" fs kill-check --nest /nest --device "$DEV_B" --expect-records "${before:-0}" | sed 's/^/    /'
  record "fs.kill-mid-publish" ${PIPESTATUS[0]}
  docker volume rm -f "$vol" >/dev/null
}

# EXPERIMENT 3d: case sensitivity, in the container AND on this host.
case_probe() {
  note "EXPERIMENT 5  CASE SENSITIVITY — the one filesystem property a container gets WRONG"
  local vol=dibs-nest-case
  fresh_volume "$vol"
  dkr "$vol" fs case --nest /nest | sed 's/^/    /'
  record "fs.case-in-container" ${PIPESTATUS[0]}
  docker volume rm -f "$vol" >/dev/null
  echo "  and the same probe on THIS macOS host, outside any container:"
  local hostdir
  hostdir="$(mktemp -d)"
  printf 'upper' > "$hostdir/AA.age"
  printf 'lower' > "$hostdir/aa.age"
  local entries
  entries="$(ls -1 "$hostdir" | tr '\n' ' ')"
  local aa
  aa="$(cat "$hostdir/AA.age")"
  echo "    host entries: $entries   AA.age holds: $aa"
  if [ "$(ls -1 "$hostdir" | wc -l | tr -d ' ')" = "1" ]; then
    echo "    HOST IS CASE-INSENSITIVE: one object, two names, and the first write's bytes are gone."
    echo "    A container CANNOT reproduce this, so lowercase-only naming must be a LINT, not a test."
  else
    echo "    host is case-sensitive (an unusual macOS volume) — note it, because the default is not."
  fi
  rm -rf "$hostdir"
}

# EXPERIMENT 7: the one object two devices write.
registry() {
  note "EXPERIMENT 7  THE ONE OBJECT TWO DEVICES WRITE — meta/devices.json.age"
  echo "  DIBS-M56 criterion 5 marks meta/ as the one writable prefix on which a second writer is"
  echo "  possible; DIBS-M69:50-51 calls it 'the one shared-write path in the whole design'. Three"
  echo "  shapes, 8 registrations per device, two devices, one volume each."
  for mode in naive cap per-device; do
    local vol="dibs-nest-reg-$mode"
    fresh_volume "$vol"
    dkr_bg "mag-reg-a-$mode" "$vol" registry --nest /nest --device "$DEV_A" --mode "$mode" --rounds 8 --window-ms 40
    dkr_bg "mag-reg-b-$mode" "$vol" registry --nest /nest --device "$DEV_B" --mode "$mode" --rounds 8 --window-ms 40
    wait_for "mag-reg-a-$mode"
    wait_for "mag-reg-b-$mode"
    dkr "$vol" registry-check --nest /nest --mode "$mode" --expected 16 | sed 's/^/    /'
    local code=${PIPESTATUS[0]}
    if [ "$mode" = "per-device" ]; then
      record "registry.$mode (must not lose a write)" "$code"
    else
      # A lost write here is the FINDING, not a harness failure. It is recorded as a measurement.
      if [ "$code" -ne 0 ]; then
        RESULTS+=("MEASURED  registry.$mode lost registrations — expected, and it is the finding")
      else
        RESULTS+=("MEASURED  registry.$mode lost none in this run — the race window did not open")
      fi
      ran=$((ran + 1))
    fi
    docker volume rm -f "$vol" >/dev/null
  done
}

# EXPERIMENT 8: reordered visibility between FILES, which a container reproduces exactly.
reorder() {
  note "EXPERIMENT 6  REORDERED VISIBILITY — the one daemon behaviour a container CAN model"
  local vol=dibs-nest-reorder
  fresh_volume "$vol"
  dkr "$vol" fs reorder --nest /nest --device "$DEV_A" --order 3,1,2 | sed 's/^/    /'
  record "fs.reorder" ${PIPESTATUS[0]}
  docker volume rm -f "$vol" >/dev/null
}

chunkprobe() {
  note "EXPERIMENT 8  WHAT age'S 64 KiB CHUNK DOES TO DIBS-M57 CRITERION 7"
  local vol=dibs-nest-chunk
  fresh_volume "$vol"
  dkr "$vol" chunk-probe --nest /nest | sed 's/^/    /'
  record "chunk-probe" ${PIPESTATUS[0]}
  docker volume rm -f "$vol" >/dev/null
}

limits() {
  cat <<'EOF'

================================================================================
WHAT A GREEN RUN ABOVE DOES NOT PROVE. Read this before quoting any of it.
================================================================================
1. IT IS NOT A TEST OF DIBS. There is no sync code: all 21 specs in
   30-capabilities/sync/ are `missing` and src-tauri/src/sync/ does not exist.
   Everything above ran against a MODEL of the design.
2. IT SAYS NOTHING ABOUT iCLOUD DRIVE. A shared Docker volume is a local
   filesystem. It cannot produce: a partially DOWNLOADED file, a zero-byte stub,
   a `.icloud` placeholder, an NSFileVersion conflict copy that `read_dir` cannot
   see, an evicted ("Optimise Mac Storage") object that reads short, or a
   daemon-manufactured `log-000042 2.age`. The reader is written to survive all
   of those and NONE of them was provoked here.
   ONE EXCEPTION, and it is a real one: reordered visibility BETWEEN FILES is
   fully reproducible, because "segment 3 appears before segment 1" is just a
   rename order (experiment 6). What is still unmeasured is whether iCloud
   actually does it, and how often.
   (iCloud Drive is not even enabled on this machine: ~/Library/Mobile Documents
   does not exist.)
3. IT SAYS NOTHING ABOUT THE CRYPTO. Nothing above is encrypted. `age` is not yet
   a dependency of src-tauri. chunk.rs models ONE property of the encryption
   layer — the 64 KiB chunk boundary — because that property decides whether an
   acceptance criterion is satisfiable. It models no cipher and no key exchange.
4. IT SAYS NOTHING ABOUT THE KEYCHAIN, a real global hotkey, a phone, code
   signing, TCC, or the recovery-phrase screen a human has to read.
5. CASE SENSITIVITY IS BACKWARDS IN HERE. The container filesystem is
   case-sensitive; a default APFS volume is not. Experiment 5 measures both.
6. THE MODEL'S MERGE IS NOT THE PRODUCT'S MERGE. Where the specs leave a rule
   undefined the model picks one and SAYS SO in its output — a pin above a
   tombstone, a flavour conflict, the alias namespace. Those lines are gaps in
   the specification, not results.
================================================================================
EOF
}

main() {
  local which="${1:-all}"
  echo "harness: $HERE"
  echo "repo (mounted read-only at /repo): $REPO"
  docker version --format '    docker server {{.Server.Version}} {{.Server.Os}}/{{.Server.Arch}}' 2>/dev/null
  build || exit 1
  case "$which" in
    all)
      provenance; converge; rename_atomic; midwrite; killmidwrite; case_probe; reorder; registry; chunkprobe ;;
    converge) converge ;;
    rename) rename_atomic ;;
    midwrite) midwrite ;;
    kill) killmidwrite ;;
    case) case_probe ;;
    reorder) reorder ;;
    registry) registry ;;
    chunk) chunkprobe ;;
    provenance) provenance ;;
    *) echo "unknown experiment: $which"; exit 2 ;;
  esac

  note "SUMMARY"
  for r in "${RESULTS[@]}"; do echo "  $r"; done
  echo "  ---"
  echo "  $ran step(s), $failed failed"
  limits
  [ "$failed" -eq 0 ]
}

main "$@"
