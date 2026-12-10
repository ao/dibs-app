#!/usr/bin/env bash
# scripts/release-gate.sh — everything a release has to pass, earned by one commit.
#
#   bash scripts/release-gate.sh                              # from a clean tree, on the Mac
#   DIBS_OWNER_WAITING=1 bash scripts/release-gate.sh       # the Mac's builds at normal priority
#   DIBS_GATE_BASELINE=v0.2.1 bash scripts/release-gate.sh  # compare with that baseline
#   DIBS_GATE_FANOUT=1 bash scripts/release-gate.sh         # every step at once (below); opt-in
#   DIBS_BUILDER=docker:dibs-gate bash scripts/release-gate.sh  # the EC2 steps in a container here
#
# Where "EC2" is written below, DIBS_BUILDER=docker:NAME puts the same step, the same command, in a
# container on this Mac instead (scripts/container/local-builder.sh: the admin's VPC Block Public
# Access closed the builders on 2026-11-21). Serial only: the fan-out's builders are EC2's. The stamp
# records which builder ran the Linux steps.
#
# On success it writes release/v<version>/GATE-PASSED, naming the commit; scripts/release.sh
# refuses to run without one for HEAD. A stamp already there is deleted first, so a gate that
# fails leaves none. The first step that fails stops the gate. Each step's output is in
# release/v<version>/gate/.
#
# The steps, cheapest to fail first:
#   1. the EC2 gates (`scripts/ec2/builder.sh gates --head`): clippy -D warnings, cargo test, tsc,
#      vitest, the contracts gate (the bindings and src/fixtures/*.json, compared with what Rust
#      writes, from a copy taken before anything regenerated them), the name check
#      (scripts/check-name.mjs, over the whole tree), and the licence check
#      (`scripts/oss/licences.mjs --check`: the inventory matches the lock files, and every
#      shipped dependency's licence can ship);
#   2. the record (`scripts/baseline-record.sh` on EC2, at HEAD): every Rust and vitest test by
#      name, tier 1 per scenario, the chaos suites at full strength, the fuzz target list, and the
#      website screenshot spec — and then
#   3. `scripts/baseline-compare.mjs compare` against baselines/<baseline>/, with
#      baselines/allowlist.json: a test or scenario that passed there must pass here; and every
#      suite the record ran must have exited 0;
#   4. a fuzz pass, DIBS_GATE_FUZZ_SECONDS (300) per target, over the targets touched since the
#      baseline's commit (`scripts/lib/fuzz-touched.mjs`; DIBS_GATE_FUZZ_ALL=1 for every one), on
#      EC2 (`scripts/fuzz-gate.sh`), failing on any crash, timeout or out-of-memory;
#   4b. sync's deep convergence runs on EC2 (`tests/sync_convergence.rs`' three `…_deep` tests):
#      400,000 resume-point partitions, 100,000 worlds of 3-5 Macs, and 100,000 more with every Mac
#      pruning what it erased — bounded by those fixed counts and fixed seeds, never a clock — and
#      all three must run and pass;
#   5. on this Mac, through the machine-wide build slot: `cargo clippy --all-targets -D warnings`,
#      then the library tests only macOS has — the Mac's `--list` less the Linux record's
#      (`scripts/lib/mac-only-tests.mjs`), at least DIBS_GATE_MAC_MIN (40) of them, one thread.
#
# The fan-out, DIBS_GATE_FANOUT=1. The serial order above is the default; this is opt-in. The
# same steps, the same commands and the same checks, started at once rather than one after another:
#   - the EC2 gates, the record, the fuzz pass and each of the three deep runs on a pool builder of
#     its own (scripts/ec2/pool.sh, `g-<worktree>-<step>`), not the shared builder. Each deep run is
#     one proptest runner on one thread, yet on builders of their own they took 323, 1,527 and
#     1,580 s, and the serial gate's one process running all three took 2,477 s (2026-10-30, the
#     same commit, c7i.8xlarge): the deep runs are the fan-out's longest step, and splitting them
#     takes about 11 minutes off it. DIBS_GATE_DEEP_SPLIT=1 runs them together on one builder:
#     two builders and about $0.43 a run fewer, for those 11 minutes;
#   - the Mac's clippy, then its test build and list, here at the same time; the run of the
#     macOS-only tests waits for the record, whose Linux list it subtracts, and so does the compare
#     (and, with DIBS_GATE_FUZZ_ALL=1, the fuzz pass, which takes its targets from the record);
#   - the verdict is the serial gate's. The steps are judged in the serial order: the gate fails at
#     the first step in that order that failed, as soon as every step before it has passed, and stops
#     the rest. So it names the step the serial gate would have stopped at; its logs are the serial
#     gate's gate/<n>-<step>.log, numbered the same way; and its stamp is the serial gate's line for
#     line (`steps=` in the serial order), passed_at aside. What it adds is gate/fan/ (every step's
#     own log and seconds) and gate/fanout.txt (the wall time, each step's, and each builder's cost);
#   - each builder is terminated when its step ends (DIBS_GATE_KEEP_POOL=1 leaves a passing gate's
#     builders to their 30-minute idle watchdog, for a re-run on warm targets), and every one still
#     up when the gate fails or is interrupted.
# It needs as many pool builders as it has EC2 steps (six; four with DIBS_GATE_DEEP_SPLIT=1) under
# DIBS_POOL_MAX; a launch past the cap waits for a builder to go (scripts/ec2/pool.sh).
#
# The Mac's builds use one persistent target directory, DIBS_MAC_TARGET_DIR
# ($DIBS_SCRATCH/mac-build/target, as scripts/target-budget.sh resolves it), so no worktree pays for a
# cold one. They run under
# `taskpolicy -b` (background priority) unless DIBS_OWNER_WAITING=1 says the owner is waiting.
#
# What it never does: build or sign the release, push, or touch an installed copy. The smoke
# launch and the weak-link check need the signed universal build, so they are release.sh's.
#
# Bash 3.2.
set -euo pipefail
cd "$(dirname "$0")/.."
ROOT="$PWD"

die() {
  printf '\nrelease-gate: %s\n' "$*" >&2
  exit 1
}
say() { printf '%s\n' "$*"; }

[ "$(uname -s)" = Darwin ] || die "the gate's last step runs on macOS; this is $(uname -s)."
command -v cargo >/dev/null 2>&1 || PATH="/opt/homebrew/opt/rustup/bin:$PATH"
for tool in git node cargo aws; do command -v "$tool" >/dev/null 2>&1 || die "'$tool' is not on PATH."; done

dirty="$(git status --porcelain)"
[ -z "$dirty" ] || die "the tree has uncommitted changes; a gate passed over them would vouch for no commit:
$(printf '%s\n' "$dirty" | head -n 20)"
SHA="$(git rev-parse HEAD)"
VERSION="$(node scripts/lib/release-manifest.mjs version src-tauri/Cargo.toml package.json src-tauri/tauri.conf.json)" ||
  die "the version is not in one place (above)."
printf '%s' "$VERSION" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+([-+][0-9A-Za-z.]+)?$' || die "version '$VERSION' is not a plain semantic version."
TAG="v$VERSION"
OUT="$ROOT/release/$TAG"
GATE="$OUT/gate"
[ ! -e "$OUT/SHA256SUMS" ] || die "$TAG was already cut ($OUT/SHA256SUMS exists)."

# The newest baseline older than this version, unless one is named.
BASE="${DIBS_GATE_BASELINE:-$(node -e '
const [tag, dirs] = [process.argv[1], process.argv.slice(2)];
const key = (t) => t.replace(/^v/, "").split(/[.+-]/).slice(0, 3).map(Number);
const older = (a, b) => { const [x, y] = [key(a), key(b)]; for (let i = 0; i < 3; i++) if (x[i] !== y[i]) return x[i] < y[i]; return false; };
const found = dirs.map((d) => d.replace(/\/$/, "").split("/").pop()).filter((t) => /^v\d+\.\d+\.\d+/.test(t) && older(t, tag));
found.sort((a, b) => (older(a, b) ? -1 : older(b, a) ? 1 : 0));
if (found.length) console.log(found[found.length - 1]);' "$TAG" baselines/*/)}"
[ -n "$BASE" ] && [ -f "baselines/$BASE/meta.json" ] || die "no baseline older than $TAG under baselines/ (record one with scripts/baseline-record.sh)."
BASE_COMMIT="$(node -e 'console.log(require(process.argv[1]).commit)' "$ROOT/baselines/$BASE/meta.json")"
git cat-file -e "$BASE_COMMIT^{commit}" 2>/dev/null || die "the baseline's commit $BASE_COMMIT is not in this repository."
ALLOW="baselines/allowlist.json"

rm -f "$OUT/GATE-PASSED"
rm -rf "$GATE"
mkdir -p "$GATE"
say "release-gate: Dibs $VERSION at $SHA, against baseline $BASE ($BASE_COMMIT). Logs: $GATE"

n=0
passed_steps=""
# step NAME COMMAND... — run it, its output to gate/<n>-<name>.log; stop the gate if it fails.
step() {
  local name="$1"
  shift
  n=$((n + 1))
  local log="$GATE/$n-$name.log" t0=$SECONDS
  printf '\n==> %s. %s\n' "$n" "$name"
  if "$@" >"$log" 2>&1; then
    printf '    ok (%ss)\n' "$((SECONDS - t0))"
    passed_steps="$passed_steps $name"
  else
    printf '    FAILED (%ss); the last lines of %s:\n' "$((SECONDS - t0))" "$log" >&2
    tail -n 30 "$log" | sed 's/^/    /' >&2
    die "step $n, $name, failed. No stamp was written."
  fi
}

# ── the steps ──────────────────────────────────────────────────────────────────────────────────
# Each step is one function (or one command), the same in the serial gate and in the fan-out, so the
# two run the same commands and judge them by the same checks.

# 1. the EC2 gates: `scripts/ec2/builder.sh gates --head`.

# 2–3. the record, and the comparison with the baseline.
record() {
  scripts/ec2/builder.sh run --head "DIBS_RECORD_COMMIT=$SHA bash scripts/baseline-record.sh tmp-gate-run" &&
    rm -rf tmp-gate-run &&
    scripts/ec2/builder.sh pull tmp-gate-run >/dev/null &&
    mv tmp-gate-run "$GATE/run"
}
compare() {
  node scripts/baseline-compare.mjs compare "baselines/$BASE" "$GATE/run" --allow "$ALLOW" || return 1
  # Every suite the record ran must have exited 0 as well: a suite can fail in a way that names no
  # test (tier1.sh exits 1 when Playwright did; chaos.sh when a step did).
  node -e '
const meta = require(process.argv[1]);
const bad = Object.entries(meta.suites).filter(([, s]) => s.exit !== 0);
for (const [name, s] of bad) console.log(`suite ${name} exited ${s.exit}`);
process.exit(bad.length ? 1 : 0);' "$GATE/run/meta.json"
}

# 4. fuzz the touched targets.
FUZZ_SECONDS="${DIBS_GATE_FUZZ_SECONDS:-300}"
# The targets: those touched since the baseline's commit, or, with DIBS_GATE_FUZZ_ALL=1, every one
# the record listed (so that list needs the record).
fuzz_targets() {
  if [ "${DIBS_GATE_FUZZ_ALL:-0}" = 1 ]; then
    node -e 'console.log(Object.keys(require(process.argv[1]).tests).join(" "))' "$GATE/run/fuzz.json"
  else
    node scripts/lib/fuzz-touched.mjs "$BASE_COMMIT" HEAD
  fi
}
fuzz() {
  if scripts/ec2/builder.sh run --head "bash scripts/fuzz-gate.sh $FUZZ_SECONDS $touched"; then return 0; fi
  # A finding leaves tmp-fuzz-gate/ in the builder's tree; a build that failed leaves nothing.
  rm -rf tmp-fuzz-gate
  if scripts/ec2/builder.sh pull tmp-fuzz-gate >/dev/null 2>&1 && [ -d tmp-fuzz-gate ]; then
    mv tmp-fuzz-gate "$GATE/fuzz-findings"
    echo "the inputs it found are in $GATE/fuzz-findings"
  fi
  return 1
}

# 4b. sync's deep convergence runs.
# The ordinary `cargo test` runs these properties at ~1/100 of the cases; 0.4.0 ships only when the
# convergence proof passes (the plan), so the release runs them whole. Bounded by count: each test
# fixes its case count and seed in tests/sync_convergence.rs. A positive control, as the Mac step
# has: all three must be reported run and passed, so a renamed test cannot pass by running nothing.
SYNC_DEEP=(
  the_history_does_not_depend_on_where_the_resume_points_fell_deep
  three_to_five_macs_converge_whatever_the_delivery_restarts_and_clocks_deep
  three_to_five_macs_that_prune_converge_on_the_same_history_and_keep_no_erased_text_deep
)
sync_deep() {
  scripts/ec2/builder.sh run --head \
    "cd src-tauri && cargo test --test sync_convergence -- --ignored --exact ${SYNC_DEEP[*]}" \
    >"$GATE/sync-deep.txt" 2>&1 || { cat "$GATE/sync-deep.txt"; return 1; }
  cat "$GATE/sync-deep.txt"
  local name
  for name in "${SYNC_DEEP[@]}"; do
    grep -q "^test $name \.\.\. ok\$" "$GATE/sync-deep.txt" || { echo "did not pass: $name" >&2; return 1; }
  done
  grep -q "test result: ok\. ${#SYNC_DEEP[@]} passed; 0 failed" "$GATE/sync-deep.txt" ||
    { echo "expected ${#SYNC_DEEP[@]} deep runs to pass, and only them" >&2; return 1; }
}

# 5. the Mac: clippy, and the tests only macOS has.
# The shared build state's folder, as scripts/target-budget.sh finds it: DIBS_SCRATCH, else the
# maintainer's own layout (scripts/maintainer-paths.sh, left out of the public tree), else
# ${XDG_CACHE_HOME:-~/.cache}/dibs.
# shellcheck source=/dev/null
[ -f "$ROOT/scripts/maintainer-paths.sh" ] && . "$ROOT/scripts/maintainer-paths.sh"
SCRATCH="${DIBS_SCRATCH:-${XDG_CACHE_HOME:-$HOME/.cache}/dibs}"
MAC_TARGET="${DIBS_MAC_TARGET_DIR:-$SCRATCH/mac-build/target}"
SLOT="${DIBS_BUILD_SLOT:-$SCRATCH/streams/build-slot}"
# `mac cargo ARGS` is scripts/target-budget.sh's `cargo`: the disk guard, the shared target's lock for
# the whole command, the build slot, background priority unless DIBS_OWNER_WAITING=1, no incremental
# state, and a sweep of what no recent build used (docs/superpowers/AGENTS.md, "Build directories").
mac() {
  shift
  DIBS_MAC_TARGET_DIR="$MAC_TARGET" DIBS_BUILD_SLOT="$SLOT" bash scripts/target-budget.sh cargo "$@"
}
# From src-tauri, with CARGO_MANIFEST_DIR, as `cargo test` runs it.
lib_tests() { (cd src-tauri && CARGO_MANIFEST_DIR="$PWD" "$MAC_BIN" "$@"); }
# The macOS library tests, in two halves: the build and the list, which need nothing from Linux, and
# the run, which subtracts the Linux record's list. The serial gate runs one after the other; the
# fan-out builds while the record runs.
mac_tests_build() {
  # One build, then the test binary itself for the list and for the run. `cargo test` twice used to
  # compile twice, because build.rs moved the build number on every cargo command (212 s at
  # background priority, measured, for a run whose tests take 3 s). It now re-runs only when an
  # input changed, so a second `cargo test` would be fresh; one build is still the simpler shape.
  mac cargo test --manifest-path src-tauri/Cargo.toml --lib --no-run --message-format=json >"$GATE/mac-build.json" || return 1
  MAC_BIN="$(node -e '
const lines = require("fs").readFileSync(process.argv[1], "utf8").split("\n").filter((l) => l.startsWith("{"));
const hits = lines.map((l) => JSON.parse(l))
  .filter((m) => m.reason === "compiler-artifact" && m.profile?.test && m.target?.name === "dibs_lib" && m.executable);
if (hits.length !== 1) { console.error(`expected one library test binary, found ${hits.length}`); process.exit(1); }
console.log(hits[0].executable);' "$GATE/mac-build.json")" || return 1
  # Run a link of it the gate owns. The target's lock ends with the build, and the shared target is
  # every worktree's: another one's build could replace the binary at that path before it runs here.
  ln -f "$MAC_BIN" "$GATE/mac-lib-tests" 2>/dev/null || cp "$MAC_BIN" "$GATE/mac-lib-tests" || return 1
  MAC_BIN="$GATE/mac-lib-tests"
  lib_tests --list >"$GATE/mac-list.txt" || return 1
}
mac_tests_run() {
  MAC_BIN="$GATE/mac-lib-tests"
  node scripts/lib/mac-only-tests.mjs "$GATE/mac-list.txt" "$GATE/run/rust.json" >"$GATE/mac-only.txt" || return 1
  local count min="${DIBS_GATE_MAC_MIN:-40}"
  count="$(grep -c . "$GATE/mac-only.txt" || true)"
  echo "$count library tests are macOS-only (gate/mac-only.txt)"
  # A positive control, as the CI macOS lane has: a list that came out short means the subtraction
  # went wrong, and running it would pass by testing nothing.
  [ "$count" -ge "$min" ] || { echo "fewer than $min: the Mac's share of the suite is missing" >&2; return 1; }
  # shellcheck disable=SC2046 # one name per line, none with spaces
  # The header is cargo's: the parser below reads a binary's results under its "Running" line.
  {
    echo "     Running unittests src/lib.rs ($MAC_BIN)"
    lib_tests --exact --test-threads=1 $(cat "$GATE/mac-only.txt")
  } >"$GATE/mac-tests-output.txt" 2>&1
  local status=$?
  cat "$GATE/mac-tests-output.txt"
  [ "$status" -eq 0 ] || return 1
  # Every name ran: passed, or ignored by its own #[ignore]. None failed, none went missing.
  node --input-type=module -e '
import { readFileSync } from "node:fs";
import { parseCargoTest } from "./scripts/baseline-compare.mjs";
const want = readFileSync(process.argv[1], "utf8").split("\n").filter(Boolean);
const { tests, problems } = parseCargoTest(readFileSync(process.argv[2], "utf8"));
const got = new Map(Object.entries(tests).map(([id, s]) => [id.replace(/^src\/lib\.rs \| /, ""), s]));
const missing = want.filter((name) => !got.has(name));
const failed = want.filter((name) => got.get(name) === "failed");
for (const p of problems) console.log(`parse: ${p}`);
for (const m of missing) console.log(`did not run: ${m}`);
for (const f of failed) console.log(`FAILED: ${f}`);
const counts = {}; for (const name of want) counts[got.get(name)] = (counts[got.get(name)] ?? 0) + 1;
console.log(`macOS-only tests: ${JSON.stringify(counts)}`);
process.exit(problems.length || missing.length || failed.length ? 1 : 0);' "$GATE/mac-only.txt" "$GATE/mac-tests-output.txt"
}
mac_tests() { mac_tests_build && mac_tests_run; }

# ── the fan-out (DIBS_GATE_FANOUT=1) ─────────────────────────────────────────────────────────
# Every step starts at once (each EC2 step on a pool builder of its own, the Mac's on this Mac), as
# far as what it reads allows, and the verdict is taken in the serial order: see the header.
FAN="$GATE/fan"
FAN_ORDER="ec2-gates record compare fuzz sync-deep mac-clippy mac-tests"
FAN_PIDS=""
FAN_MEMBERS=""
DEEP_SPLIT="${DIBS_GATE_DEEP_SPLIT:-3}"

# fan_job STEP MEMBER COMMAND... — COMMAND in the background, on pool builder MEMBER ("" for this
# Mac); its output in fan/STEP.log, its seconds in fan/STEP.s, and its exit status in fan/STEP.rc,
# written last, so that the file says the step has ended. A builder is terminated as soon as its own
# step has ended (DIBS_GATE_KEEP_POOL=1 leaves it to its idle watchdog), and what it cost is noted
# first (fan/cost.txt).
fan_job() {
  local step="$1" member="$2"
  shift 2
  [ -z "$member" ] || FAN_MEMBERS="$FAN_MEMBERS $member"
  (
    if [ -n "$member" ]; then export DIBS_BUILDER="pool:$member"; else unset DIBS_BUILDER; fi
    t0=$SECONDS
    echo "$(date -u +%Y-%m-%dT%H:%M:%SZ) start" >"$FAN/$step.log"
    if "$@" >>"$FAN/$step.log" 2>&1; then rc=0; else rc=$?; fi
    echo "$((SECONDS - t0))" >"$FAN/$step.s"
    if [ -n "$member" ]; then
      bash scripts/ec2/pool.sh cost "$member" >>"$FAN/cost.txt" 2>/dev/null || true
      [ "${DIBS_GATE_KEEP_POOL:-0}" = 1 ] || bash scripts/ec2/pool.sh down "$member" >/dev/null 2>&1 || true
    fi
    echo "$rc" >"$FAN/$step.rc.tmp" && mv "$FAN/$step.rc.tmp" "$FAN/$step.rc"
  ) &
  FAN_PIDS="$FAN_PIDS $!"
}
fan_wait() { while [ ! -f "$FAN/$1.rc" ]; do sleep 3; done; }
# fan_after STEP COMMAND... — COMMAND once STEP has ended, and only if it passed.
fan_after() {
  local s="$1"
  shift
  fan_wait "$s"
  [ "$(cat "$FAN/$s.rc")" = 0 ] || { echo "not run: $s failed"; return 1; }
  "$@"
}
# One deep run on a builder of its own, held to the same positive control as all three together:
# its name reported passed, and only it run.
sync_deep_one() {
  local name="$1" out="$FAN/sync-deep-$1.txt"
  scripts/ec2/builder.sh run --head \
    "cd src-tauri && cargo test --test sync_convergence -- --ignored --exact $name" >"$out" 2>&1 || { cat "$out"; return 1; }
  cat "$out"
  grep -q "^test $name \.\.\. ok\$" "$out" || { echo "did not pass: $name" >&2; return 1; }
  grep -q "test result: ok\. 1 passed; 0 failed" "$out" || { echo "expected $name to pass, and only it" >&2; return 1; }
}
fan_fuzz_all() {
  touched="$(fuzz_targets)" || return 1
  printf '%s\n' "${touched:-(none)}" >"$GATE/fuzz-targets.txt"
  if [ -z "$touched" ]; then : >"$FAN/fuzz.absent"; echo "no target to fuzz"; return 0; fi
  fuzz
}
fan_mac_tests() {
  # After the Mac's clippy, as in the serial gate: both build in the one shared target, under its lock.
  fan_wait mac-clippy
  mac_tests_build || return 1
  fan_after record mac_tests_run
}
# A step's state: pending, pass, fail, or absent (a fuzz pass with nothing to fuzz).
fan_state() {
  local i rc pending=0
  if [ "$1" = sync-deep ] && [ "$DEEP_SPLIT" = 3 ]; then
    for i in 1 2 3; do
      if [ -f "$FAN/sync-deep-$i.rc" ]; then
        [ "$(cat "$FAN/sync-deep-$i.rc")" = 0 ] || { echo fail; return; }
      else
        pending=1
      fi
    done
    if [ $pending = 1 ]; then echo pending; else echo pass; fi
    return
  fi
  if [ "$1" = fuzz ] && [ "${DIBS_GATE_FUZZ_ALL:-0}" != 1 ] && [ -z "$touched" ]; then echo absent; return; fi
  [ -f "$FAN/$1.rc" ] || { echo pending; return; }
  if [ "$1" = fuzz ] && [ -f "$FAN/fuzz.absent" ]; then echo absent; return; fi
  rc="$(cat "$FAN/$1.rc")"
  if [ "$rc" = 0 ]; then echo pass; else echo fail; fi
}
fan_seconds() {
  local i s max=0
  if [ "$1" = sync-deep ] && [ "$DEEP_SPLIT" = 3 ]; then
    for i in 1 2 3; do
      s="$(cat "$FAN/sync-deep-$i.s" 2>/dev/null || echo 0)"
      if [ "$s" -gt $max ]; then max=$s; fi
    done
    echo $max
  else
    cat "$FAN/$1.s" 2>/dev/null || echo "?"
  fi
}
# A step's output, as the serial gate's gate/<n>-<step>.log holds it.
fan_log() {
  local i
  if [ "$1" = sync-deep ] && [ "$DEEP_SPLIT" = 3 ]; then
    : >"$GATE/sync-deep.txt"
    for i in 1 2 3; do
      cat "$FAN/sync-deep-$i.log" 2>/dev/null || true
      if [ -f "$FAN/sync-deep-${SYNC_DEEP[$((i - 1))]}.txt" ]; then
        cat "$FAN/sync-deep-${SYNC_DEEP[$((i - 1))]}.txt" >>"$GATE/sync-deep.txt"
      fi
    done
  else
    cat "$FAN/$1.log" 2>/dev/null || true
  fi
}
fan_kill_tree() {
  local c
  for c in $(pgrep -P "$1" 2>/dev/null); do fan_kill_tree "$c"; done
  kill "$1" 2>/dev/null || true
}
# Stop whatever still runs, and terminate the builders still up (whatever DIBS_GATE_KEEP_POOL says
# when the gate is cut short: a step stopped half-way leaves nothing worth keeping).
fan_stop() {
  local p
  for p in $FAN_PIDS; do fan_kill_tree "$p"; done
  # shellcheck disable=SC2086
  [ -z "$FAN_MEMBERS" ] || bash scripts/ec2/pool.sh down $FAN_MEMBERS >/dev/null 2>&1 || true
}

fanout() {
  mkdir -p "$FAN"
  case "$DEEP_SPLIT" in 1 | 3) ;; *) die "DIBS_GATE_DEEP_SPLIT is 1 (the deep runs together, on one builder) or 3 (each on its own)." ;; esac
  local tree prefix t0=$SECONDS s st verdict all printed=" " i
  tree="$(basename "$ROOT" | tr '[:upper:]' '[:lower:]' | tr -c 'a-z0-9\n' '-' | cut -c1-28 | sed 's/-*$//')"
  prefix="g-$tree"
  trap 'fan_stop' EXIT
  trap 'fan_stop; exit 130' INT TERM
  say ""
  say "==> fan-out: the EC2 steps on pool builders $prefix-*, the Mac's here, all at once (gate/fan/)"
  fan_job ec2-gates "$prefix-gates" scripts/ec2/builder.sh gates --head
  fan_job record "$prefix-record" record
  fan_job compare "" fan_after record compare
  if [ "${DIBS_GATE_FUZZ_ALL:-0}" = 1 ]; then
    fan_job fuzz "$prefix-fuzz" fan_after record fan_fuzz_all
  else
    touched="$(fuzz_targets)"
    printf '%s\n' "${touched:-(none)}" >"$GATE/fuzz-targets.txt"
    if [ -n "$touched" ]; then
      fan_job fuzz "$prefix-fuzz" fuzz
    else
      say "==> fuzz: no target is touched since $BASE ($BASE_COMMIT); nothing to fuzz"
    fi
  fi
  if [ "$DEEP_SPLIT" = 3 ]; then
    for i in 1 2 3; do fan_job "sync-deep-$i" "$prefix-deep$i" sync_deep_one "${SYNC_DEEP[$((i - 1))]}"; done
  else
    fan_job sync-deep "$prefix-deep" sync_deep
  fi
  fan_job mac-clippy "" mac cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings
  fan_job mac-tests "" fan_mac_tests

  while :; do
    for s in $FAN_ORDER; do
      st="$(fan_state "$s")"
      case "$st" in pass | fail) ;; *) continue ;; esac
      case "$printed" in *" $s "*) continue ;; esac
      printed="$printed$s "
      say "    $s: $([ "$st" = pass ] && echo ok || echo FAILED) ($(fan_seconds "$s")s; $((SECONDS - t0))s into the gate)"
    done
    # The verdict, in the serial order: the first step that failed once every step before it passed.
    verdict=""
    all=1
    for s in $FAN_ORDER; do
      st="$(fan_state "$s")"
      case "$st" in
        pass | absent) ;;
        pending) all=0; break ;;
        fail) verdict="$s"; break ;;
      esac
    done
    [ -z "$verdict" ] && [ $all = 0 ] || break
    sleep 5
  done

  # The serial gate's numbering and logs, for the steps it would have run.
  n=0
  passed_steps=""
  {
    echo "fan-out at $SHA: wall $((SECONDS - t0))s, deep runs split $DEEP_SPLIT way(s)"
    for s in $FAN_ORDER; do echo "$s $(fan_state "$s") $(fan_seconds "$s")s"; done
  } >"$GATE/fanout.txt"
  for s in $FAN_ORDER; do
    st="$(fan_state "$s")"
    [ "$st" != absent ] || continue
    n=$((n + 1))
    fan_log "$s" >"$GATE/$n-$s.log"
    printf '\n==> %s. %s\n' "$n" "$s"
    if [ "$s" = "$verdict" ]; then
      fan_stop
      printf '    FAILED (%ss); the last lines of %s:\n' "$(fan_seconds "$s")" "$GATE/$n-$s.log" >&2
      tail -n 30 "$GATE/$n-$s.log" | sed 's/^/    /' >&2
      die "step $n, $s, failed. No stamp was written."
    fi
    printf '    ok (%ss)\n' "$(fan_seconds "$s")"
    passed_steps="$passed_steps $s"
  done
  wait
  # A passing gate's builders have each gone with their step, or are kept on purpose: nothing to stop.
  trap - EXIT INT TERM
  [ -f "$FAN/cost.txt" ] && cat "$FAN/cost.txt" >>"$GATE/fanout.txt"
  touched="$(cat "$GATE/fuzz-targets.txt")"
  [ "$touched" != "(none)" ] || touched=""
  say ""
  say "==> fan-out: every step passed, in $((SECONDS - t0))s"
}

touched=""
if [ "${DIBS_GATE_FANOUT:-0}" = 1 ]; then
  case "${DIBS_BUILDER:-}" in
    docker:*) die "the fan-out launches EC2 pool builders; with DIBS_BUILDER=$DIBS_BUILDER run the serial gate." ;;
  esac
  fanout
else
  # ── the serial gate (the default) ──
  step ec2-gates scripts/ec2/builder.sh gates --head
  step record record
  step compare compare
  touched="$(fuzz_targets)"
  printf '%s\n' "${touched:-(none)}" >"$GATE/fuzz-targets.txt"
  if [ -n "$touched" ]; then
    step fuzz fuzz
  else
    say ""
    say "==> fuzz: no target is touched since $BASE ($BASE_COMMIT); nothing to fuzz"
  fi
  step sync-deep sync_deep
  step mac-clippy mac cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings
  step mac-tests mac_tests
fi

# ── the stamp ──────────────────────────────────────────────────────────────────────────────────
[ "$(git rev-parse HEAD)" = "$SHA" ] || die "HEAD moved while the gate ran ($SHA → $(git rev-parse HEAD)); no stamp."
[ -z "$(git status --porcelain)" ] || die "the tree changed while the gate ran; no stamp."
{
  echo "commit=$SHA"
  echo "tree=$(git rev-parse "HEAD^{tree}")"
  echo "version=$VERSION"
  echo "baseline=$BASE"
  echo "fuzzed=${touched:-none}"
  echo "fuzz_seconds=$FUZZ_SECONDS"
  echo "mac_min=${DIBS_GATE_MAC_MIN:-40}"
  echo "linux_builder=${DIBS_BUILDER:-shared}"
  echo "steps=$(echo "$passed_steps" | sed 's/^ //')"
  echo "passed_at=$(date -u +%Y-%m-%dT%H:%M:%SZ)"
} >"$OUT/GATE-PASSED"
say ""
say "release-gate: PASSED. $OUT/GATE-PASSED:"
sed 's/^/  /' "$OUT/GATE-PASSED"
