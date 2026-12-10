#!/usr/bin/env bash
# Build Dibs's fuzz targets and run them — several at once, each for a fixed time.
#
#   src-tauri/fuzz/run.sh list                          the targets
#   src-tauri/fuzz/run.sh build                         build them all (nightly, cargo-fuzz)
#   src-tauri/fuzz/run.sh fuzz SECONDS FORKS [T...]     fuzz each T (default: all) for SECONDS with
#                                                       FORKS processes, every target at once
#   src-tauri/fuzz/run.sh repro T FILE...               run T on saved inputs: a crash, a regression
#   src-tauri/fuzz/run.sh tmin T FILE                   minimise a crashing input to FILE.min
#   src-tauri/fuzz/run.sh stats [T...]                  the last status line of each target's log
#
# On the EC2 builder, from a worktree: `scripts/ec2/builder.sh run "src-tauri/fuzz/run.sh fuzz 900 4"`.
#
# The build, the corpora, the crashes and the logs live in $DIBS_FUZZ_HOME (~/dibs-fuzz), not in
# the tree: `builder.sh run` replaces the tree on every upload, and a corpus is what makes the next
# run start where the last one stopped. Seeds come from `seeds/<target>/`, which is committed.
#
# No sanitizer (`-s none`): every target is safe Rust over safe dependencies, where AddressSanitizer
# finds nothing a panic does not, at several times the cost. Debug assertions and overflow checks
# are on in `Cargo.toml`'s profile, which says why they are not `cargo fuzz --debug-assertions`.
set -euo pipefail
cd "$(dirname "$0")"

home="${DIBS_FUZZ_HOME:-$HOME/dibs-fuzz}"
export CARGO_TARGET_DIR="$home/target"
build_flags=(-s none)
triple="$(rustc +nightly -vV | sed -n 's/^host: //p')"
bin="$CARGO_TARGET_DIR/$triple/release"

all_targets() { cargo +nightly fuzz list; }

# Inputs the decoders want whole images or several frames for are allowed to be longer; a store
# opened per execution (`search`) is kept short so the fuzzer spends its time on queries.
max_len() {
  case "$1" in
    thumbnail|screenshot_tiff) echo 65536 ;;
    eventstream|eventstream_roundtrip|ai_stream|sync_record|sync_segment|sync_payload|sync_lattice) echo 16384 ;;
    search) echo 1024 ;;
    *) echo 4096 ;;
  esac
}

# After a build, delete the builds it superseded. Nightly cargo keeps each unit in
# build/<package>/<hash>/, and a new hash — a version bump, a lock-file change, a new nightly — is a
# new ~200 MB copy of every target while the last one stays: 351 copies, 48 GB, on the builder on
# 2026-10-29. The current build of a target is the one its uplifted binary in $bin is a hard link
# of; every other dibs-fuzz unit is an old one. Old builds of the dibs library itself are those
# more than a day older than its newest. Nothing written in the last hour is touched, and nothing at
# all while another cargo holds the directory's lock (fuzz-gate.sh shares this target). Then, if the
# target is still over DIBS_FUZZ_TARGET_GB (15), it is deleted whole: the next build fills it.
sweep_build() {
  local b="$bin/build" d keep cutoff newest inodes
  [ -d "$b/dibs-fuzz" ] || return 0
  exec 9>>"$bin/.cargo-lock"
  if ! flock -n 9; then echo "fuzz: another build holds $bin, not sweeping" >&2; exec 9>&-; return 0; fi
  keep="$(find "$bin" -maxdepth 1 -type f -executable -printf '%i\n' | sort -u)"
  [ -n "$keep" ] || { exec 9>&-; return 0; }
  cutoff=$(($(date +%s) - 3600))
  for d in "$b"/dibs-fuzz/*/; do
    [ "$(find "$d" -newermt "@$cutoff" -print -quit)" ] && continue
    # Not `find | grep -q`: under pipefail, find's SIGPIPE when grep stops early fails the pipeline.
    inodes="$(find "$d" -maxdepth 2 -type f -printf '%i\n')"
    [ -n "$inodes" ] && grep -qxF "$keep" <<<"$inodes" && continue
    rm -rf "$d"
  done
  for b in "$bin/build/dibs" "$CARGO_TARGET_DIR/release/build/dibs"; do
    [ -d "$b" ] || continue
    newest="$(find "$b" -type f -printf '%T@\n' | sort -n | tail -n 1 | cut -d. -f1)"
    [ -n "$newest" ] || continue
    for d in "$b"/*/; do
      [ "$(find "$d" -newermt "@$((newest - 86400))" -print -quit)" ] || rm -rf "$d"
    done
  done
  exec 9>&-
  # The real directory: in fuzz-gate.sh's home, target/ is a link to the shared one.
  local real kb limit=$((${DIBS_FUZZ_TARGET_GB:-15} * 1048576))
  real="$(readlink -f "$CARGO_TARGET_DIR")"
  kb="$(du -sk "$real" | cut -f1)"
  if [ "$kb" -gt "$limit" ]; then
    echo "fuzz: $real is $((kb / 1048576)) GB after the sweep, over ${DIBS_FUZZ_TARGET_GB:-15}; deleting it" >&2
    rm -rf "$real" && mkdir -p "$real"
    cargo +nightly fuzz build "${build_flags[@]}"
  fi
}
build() { cargo +nightly fuzz build "${build_flags[@]}" && sweep_build; }

stats() {
  for t in "$@"; do
    local log="$home/logs/$t.log" line
    line="$(grep -aE '^#[0-9]+' "$log" 2>/dev/null | tail -1 || true)"
    printf '%-22s %s\n' "$t" "${line:-no status line in $log}"
    find "$home/artifacts/$t" -maxdepth 1 -type f \( -name 'crash-*' -o -name 'timeout-*' -o -name 'oom-*' -o -name 'slow-unit-*' \) \
      -printf '    %f (%s bytes)\n' 2>/dev/null | sort | head -20
  done
}

case "${1:-}" in
  list) all_targets ;;
  build) build ;;
  fuzz)
    shift
    seconds="$1" forks="$2"
    shift 2
    [ $# -gt 0 ] || set -- $(all_targets)
    build
    mkdir -p "$home/logs"
    # Hard links, run from a directory of their own, so a build started while this runs — a repro,
    # the next round — replaces the binaries in target/ without touching the ones fuzzing: the linker
    # writes a new file and cargo links it into place, so the old inode stays the running one's.
    # They were copies, ~200 MB a target and 5.5 GB a round, and a killed round left them behind.
    # libFuzzer's fork mode puts its per-job corpora under TMPDIR (1.6 GB each, seen in /tmp): here
    # too, under the run's own directory, so the trap takes them with the links.
    run_bin="$home/bin/$$"
    run_tmp="$home/tmp/$$"
    mkdir -p "$run_bin" "$run_tmp"
    trap 'rm -rf "$run_bin" "$run_tmp"' EXIT
    for t in "$@"; do ln -f "$bin/$t" "$run_bin/$t" 2>/dev/null || cp "$bin/$t" "$run_bin/"; done
    export TMPDIR="$run_tmp"
    for t in "$@"; do
      mkdir -p "$home/corpus/$t" "$home/artifacts/$t"
      seeds=()
      [ -d "seeds/$t" ] && seeds=("seeds/$t")
      # Fork mode, ignoring what it finds, so one crash does not end a target's run: every distinct
      # crash, timeout and OOM is kept in artifacts/<target>/ for `repro` and `tmin`.
      "$run_bin/$t" "$home/corpus/$t" "${seeds[@]}" -fork="$forks" -max_total_time="$seconds" \
        -ignore_crashes=1 -ignore_timeouts=1 -ignore_ooms=1 -timeout=10 -rss_limit_mb=2048 \
        -max_len="$(max_len "$t")" -artifact_prefix="$home/artifacts/$t/" -print_final_stats=1 \
        > "$home/logs/$t.log" 2>&1 &
    done
    wait || true
    rm -rf "$run_bin" "$run_tmp"
    stats "$@"
    ;;
  repro)
    shift
    t="$1"
    shift
    "$bin/$t" -runs=1 "$@"
    ;;
  tmin)
    t="$2" file="$3"
    "$bin/$t" -minimize_crash=1 -max_total_time=120 -exact_artifact_path="$file.min" "$file"
    ;;
  stats)
    shift
    [ $# -gt 0 ] || set -- $(all_targets)
    stats "$@"
    ;;
  *)
    sed -n '2,10p' "$0" | sed 's/^# \{0,1\}//'
    exit 2
    ;;
esac
