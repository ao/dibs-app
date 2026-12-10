#!/usr/bin/env bash
# scripts/fuzz-gate.sh SECONDS TARGET... — the release gate's fuzz pass. On the EC2 builder only:
#
#   scripts/ec2/builder.sh run --head "scripts/fuzz-gate.sh 300 calc structure"
#
# Fuzzes every TARGET at once for SECONDS with src-tauri/fuzz/run.sh, and exits 1 if any of them
# found anything: a crash, a timeout (a parser that hangs is a bug: every target asserts it
# answers promptly) or an out-of-memory. Slow units are reported by libFuzzer but are not findings.
#
# run.sh's own `fuzz` ignores what it finds, by design, so a long run keeps going past a crash; a
# gate cannot. So this runs it with a DIBS_FUZZ_HOME of its own:
#   - target/ is a link to the shared ~/dibs-fuzz/target, so the nightly build stays warm;
#   - corpus/<t> starts as a copy of the shared corpus, so the pass starts where the long runs left
#     off, and what it adds is copied back (never overwriting) when it is done;
#   - artifacts/ is empty, so anything in it afterwards was found by this pass and no other.
# A finding is copied into the tree as tmp-fuzz-gate/ for `scripts/ec2/builder.sh pull`.
#
# The home is ~/dibs-fuzz-gate.<tree>, the same path on every run in a tree: removed and made
# afresh at the start of a run, deleted by the trap at its end. So the home of a gate killed before
# its trap — corpus copies, and libFuzzer's job directories under tmp/, 1.6 GB each — is cleared by
# the next gate in that tree, where a new `mktemp -d` home every run left it beside the next one
# until `scripts/target-budget.sh prune` (12 hours after its last write). Two gates in one tree take
# turns (flock, where there is one: the builder; the Mac runs only the test).
#
# It is not a build cache, and the path never made a gate rebuild: cargo keeps what it reads under
# OUT_DIR relative to the target directory, so `<home>/target` at a new path led to the same fresh
# build (two mktemp-homed gates in a row compiled nothing, 2026-10-29). What does recompile dibs
# in a second fuzz build is a NEW OUT_DIR — a new tree, version or lock file — which
# `docs/superpowers/build-speed-2026-10-28.md` ("The fuzz gate's second build") measures.
#
# For fuzz-gate.test.mjs: DIBS_FUZZ_RUN replaces src-tauri/fuzz/run.sh, and DIBS_FUZZ_FINDINGS
# is where findings go (tmp-fuzz-gate/ in the tree).
set -euo pipefail
cd "$(dirname "$0")/.."
[ -f ~/.cargo/env ] && . ~/.cargo/env

seconds="${1:?usage: $0 SECONDS TARGET...}"
shift
if [ $# -eq 0 ]; then
  echo "fuzz-gate: no targets touched, nothing to fuzz"
  exit 0
fi

run="${DIBS_FUZZ_RUN:-src-tauri/fuzz/run.sh}"
findings="${DIBS_FUZZ_FINDINGS:-$PWD/tmp-fuzz-gate}"
shared="${DIBS_FUZZ_HOME:-$HOME/dibs-fuzz}"
home="$HOME/dibs-fuzz-gate.$(basename "$PWD")"
if command -v flock >/dev/null 2>&1; then
  exec 8>"$home.lock"
  flock -n 8 || { echo "fuzz-gate: another gate in this tree holds $home; waiting for it" >&2; flock 8; }
fi
rm -rf "$home"
trap 'rm -rf "$home"' EXIT
mkdir -p "$shared/target" "$shared/corpus" "$home/corpus"
# A pool builder (scripts/ec2/pool.sh) keeps no disk after it terminates, so its shared corpus is
# also kept in the build bucket, as one tar: merged in here, never overwriting a file, and written
# back below. The shared builder does not set this, and keeps its corpus on its disk as before.
# Never with a stand-in run.sh (DIBS_FUZZ_RUN): fuzz-gate.test.mjs runs this script with its own
# fake corpus and the environment it was given, and on a pool builder it once wrote that corpus over
# the pool's (2026-10-30).
corpus_s3=""
[ -n "${DIBS_FUZZ_RUN:-}" ] || corpus_s3="${DIBS_FUZZ_CORPUS_S3:-}"
if [ -n "$corpus_s3" ]; then
  aws s3 cp "$corpus_s3" - --only-show-errors 2>/dev/null | tar -x -C "$shared" --skip-old-files 2>/dev/null ||
    echo "fuzz-gate: no pool corpus at $corpus_s3 yet" >&2
fi
ln -s "$shared/target" "$home/target"
for t in "$@"; do
  if [ -d "$shared/corpus/$t" ]; then cp -a "$shared/corpus/$t" "$home/corpus/$t"; else mkdir -p "$home/corpus/$t"; fi
done

# Every target at once, the cores shared between them — or, with DIBS_FUZZ_BATCH=N, N at a time,
# each still for SECONDS. The local container gate (scripts/container/local-builder.sh) shares this
# Mac's memory, and 33 fuzzers at once on top of their build ran it out of memory on 2026-12-07; an
# EC2 builder has the memory for all of them, so the default is unchanged.
batch="${DIBS_FUZZ_BATCH:-$#}"
[ "$batch" -ge 1 ] 2>/dev/null || batch=$#
targets=("$@")
for ((at = 0; at < ${#targets[@]}; at += batch)); do
  set -- "${targets[@]:at:batch}"
  forks=$(($(nproc 2>/dev/null || getconf _NPROCESSORS_ONLN) / $#))
  [ "$forks" -ge 1 ] || forks=1
  echo "fuzz-gate: $# target(s) for ${seconds}s each, $forks process(es) each: $*"
  DIBS_FUZZ_HOME="$home" "$run" fuzz "$seconds" "$forks" "$@"
done
set -- "${targets[@]}"

for t in "$@"; do cp -an "$home/corpus/$t/." "$shared/corpus/$t/" 2>/dev/null || true; done
# What this pass added, back to the pool's copy. Two pool passes at once: the later write wins, and
# the other's additions stay only on its own builder. A corpus is a head start, never a verdict.
if [ -n "$corpus_s3" ]; then
  tar -C "$shared" -c corpus | aws s3 cp - "$corpus_s3" --only-show-errors ||
    echo "fuzz-gate: could not write the corpus back to $corpus_s3" >&2
fi

found="$(find "$home/artifacts" -type f \( -name 'crash-*' -o -name 'timeout-*' -o -name 'oom-*' \) | sort)"
if [ -n "$found" ]; then
  rm -rf "$findings"
  mkdir -p "$findings"
  cp -a "$home/artifacts/." "$findings/"
  cp -a "$home/logs" "$findings/logs"
  echo
  echo "fuzz-gate: FOUND $(printf '%s\n' "$found" | wc -l | tr -d ' ') input(s) — copied to $findings/:" >&2
  printf '%s\n' "$found" | sed "s|^$home/artifacts/|  |" >&2
  echo "Reproduce one with: src-tauri/fuzz/run.sh repro <target> <file>" >&2
  exit 1
fi

# Nothing found is only a pass if each target actually ran. run.sh waits on its fuzzers with
# `wait || true`, so one that died at its first input would leave no finding and no complaint.
# libFuzzer's fork mode writes a `#<runs>: cov: …` status line as it goes; a log without one ran
# nothing.
silent=""
for t in "$@"; do
  grep -aEq '^#[0-9]+: ' "$home/logs/$t.log" 2>/dev/null || silent="$silent $t"
done
if [ -n "$silent" ]; then
  for t in $silent; do
    echo "fuzz-gate: $t did not fuzz; the end of its log:" >&2
    tail -n 15 "$home/logs/$t.log" 2>/dev/null | sed 's/^/  /' >&2
  done
  exit 1
fi
echo "fuzz-gate: nothing found in $# target(s)"
