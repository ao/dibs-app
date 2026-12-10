#!/usr/bin/env bash
# scripts/target-budget.sh — Dibs's Rust build directories: how big they are, and the rules that
# keep them from filling the disk (docs/superpowers/AGENTS.md, "Build directories and disk").
#
#   scripts/target-budget.sh report              every target directory on this machine: size, last
#                                                build, what the policy says to do with it; free space
#   scripts/target-budget.sh guard [GB]          exit 1 if the disk has less than GB free (the Mac: 30,
#                                                EC2: 20)
#   scripts/target-budget.sh cargo ARGS...       cargo ARGS in the one shared target directory, as
#                                                every Mac build must run (below)
#   scripts/target-budget.sh sweep [TARGET]      delete what no build of the last days used
#   scripts/target-budget.sh prune [--apply]     EC2: delete the targets of trees idle for two days,
#                                                then the least recently built until 40 GB are free;
#                                                orphaned fuzz copies. The Mac: list what to delete.
#
# `cargo` (the Mac's one way to build):
#   1. refuses below the disk guard, so a stream hands back instead of filling the disk;
#   2. takes the shared target's lock for the WHOLE command, test runs included: cargo's own lock is
#      released once compiling ends, so without it another tree's build could replace a test binary
#      between this one's build and its run, and this run would test the other tree's code;
#   3. takes a machine-wide build slot ($DIBS_SCRATCH/streams/build-slot), at background priority unless
#      DIBS_OWNER_WAITING=1;
#   4. builds with CARGO_TARGET_DIR=$DIBS_MAC_TARGET_DIR ($DIBS_SCRATCH/mac-build/target)
#      and CARGO_INCREMENTAL=0;
#   5. records what the build used — cargo's own artifact list, from its JSON messages, which it
#      turns on (diagnostics still render as usual) — and sweeps the units no recorded build of the
#      last 7 days used (scripts/lib/target-sweep.mjs).
#   Run it from the worktree whose code you mean to build, exactly as you would run cargo there.
#   DIBS_SWEEP=dry reports what the sweep would delete; DIBS_SWEEP=0 skips it.
#   DIBS_INCREMENTAL=1 keeps incremental state, for a stream rebuilding macOS-only code again and
#   again. The library test binary took 212 s with incremental state (2026-10-28) and 436 s without
#   (2026-10-29), both at background priority; the state is about 1.2 GB, and the sweep deletes it an
#   hour after the last build that used it.
#
# What sharing costs: build.rs names this checkout's paths absolutely (tests/build_identity.rs says
# why), and clippy compiles it with clippy-driver, so after a build from another worktree, or a clippy
# run, the next build re-runs build.rs and recompiles dibs in full. Measured 2026-10-29, background
# priority: the library test binary, 7m 16s. Dependencies are never rebuilt.
#
# Bash 3.2 (the Mac's).
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
SWEEP="$ROOT/scripts/lib/target-sweep.mjs"
OS="$(uname -s)"
# Where this machine keeps the shared build state: DIBS_SCRATCH, else the maintainer's own layout
# (scripts/maintainer-paths.sh, which the public tree leaves out), else ${XDG_CACHE_HOME:-~/.cache}/dibs.
# shellcheck source=/dev/null
[ -f "$ROOT/scripts/maintainer-paths.sh" ] && . "$ROOT/scripts/maintainer-paths.sh"
SCRATCH="${DIBS_SCRATCH:-${XDG_CACHE_HOME:-$HOME/.cache}/dibs}"
MAC_TARGET="${DIBS_MAC_TARGET_DIR:-$SCRATCH/mac-build/target}"
SLOT="${DIBS_BUILD_SLOT:-$SCRATCH/streams/build-slot}"
if [ "$OS" = Darwin ]; then
  GUARD_GB="${DIBS_MIN_FREE_GB:-30}"
  SWEEP_DAYS="${DIBS_SWEEP_DAYS:-7}"
else
  GUARD_GB="${DIBS_MIN_FREE_GB:-20}"
  SWEEP_DAYS="${DIBS_SWEEP_DAYS:-2}"
fi
IDLE_HOURS="${DIBS_TARGET_IDLE_HOURS:-48}"
PRUNE_TO_GB="${DIBS_PRUNE_TO_GB:-40}"
# The size past which a single target is reset rather than swept: a shared target after the changes
# of 2026-10-29 is 3–5 GB.
RESET_GB="${DIBS_TARGET_RESET_GB:-10}"

die() {
  printf 'target-budget: %s\n' "$*" >&2
  exit 1
}

free_gb() { df -Pk "${1:-$HOME}" | awk 'NR == 2 { printf "%d", $4 / 1048576 }'; }
size_kb() { du -sk "$1/" 2>/dev/null | awk '{ print $1 }'; }
human() { awk -v k="$1" 'BEGIN { if (k >= 1048576) printf "%.1fG", k / 1048576; else printf "%dM", k / 1024 }'; }

# The last time cargo wrote into a target, as the newest directory in it: rustc writes each output as
# a new file and renames it into place, and cargo re-links a binary it copies up, so every rebuilt
# unit moves the time of the directory it lands in. Six levels reach every layout: deps/ and
# .fingerprint/<unit>/ under debug/ or <triple>/release/, and nightly's build/<pkg>/<hash>/.
# 0 when nothing is there.
last_build() {
  local t="$1"
  if [ "$OS" = Darwin ]; then
    find "$t" -maxdepth 6 -type d -exec stat -f %m {} + 2>/dev/null | sort -n | tail -n 1 | grep . || echo 0
  else
    find "$t" -maxdepth 6 -type d -printf '%T@\n' 2>/dev/null | sort -n | tail -n 1 | cut -d. -f1 | grep . || echo 0
  fi
}
ago() {
  local s=$(($(date +%s) - $1))
  if [ "$1" -eq 0 ]; then echo "never"; elif [ $s -ge 86400 ]; then echo "$((s / 86400))d ago"; else echo "$((s / 3600))h ago"; fi
}

# Run "$@" holding an exclusive lock on FILE (lockf on macOS, flock on Linux), waiting for it.
locked() {
  local file="$1"
  shift
  if [ "$OS" = Darwin ]; then lockf -k "$file" "$@"; else flock "$file" "$@"; fi
}

# ── report ─────────────────────────────────────────────────────────────────────────────────────

targets_here() {
  if [ "$OS" = Darwin ]; then
    local repo="${DIBS_MAIN_CHECKOUT:-$ROOT}" w
    echo "shared|$MAC_TARGET"
    [ -e "$repo/src-tauri/target" ] && echo "owner|$repo/src-tauri/target"
    for w in "$SCRATCH"/worktrees/*; do
      [ -e "$w/src-tauri/target" ] || continue
      [ -L "$w/src-tauri/target" ] && continue
      echo "worktree|$w/src-tauri/target"
    done
    for w in "$SCRATCH"/targets/*; do [ -d "$w" ] && echo "stream|$w"; done
    [ -d "$SCRATCH/cargo-seed" ] && echo "seed|$SCRATCH/cargo-seed"
  else
    local w
    for w in "$HOME"/work/*; do
      [ -d "$w/src-tauri/target" ] && echo "tree|$w/src-tauri/target"
      [ -d "$w/src-tauri/fuzz/target" ] && echo "tree-fuzz|$w/src-tauri/fuzz/target"
    done
    # A fuzz home's own target; fuzz-gate.sh's homes (one per tree, deleted when its gate ends) link
    # the shared one, and are listed whole (an orphan of a killed gate holds corpus copies and
    # libFuzzer's job directories). Its `.lock` beside it is a file, and is not listed.
    for w in "$HOME"/dibs-fuzz "$HOME"/dibs-fuzz-*; do
      case "$w" in "$HOME"/dibs-fuzz-gate.*) [ -d "$w" ] && echo "fuzz-home|$w"; continue ;; esac
      [ -d "$w/target" ] && [ ! -L "$w/target" ] && echo "fuzz|$w/target"
    done
    for w in "$HOME"/dibs-fuzz/bin/* "$HOME"/dibs-fuzz/tmp/*; do [ -d "$w" ] && echo "fuzz-copy|$w"; done
    for w in /tmp/libFuzzerTemp.*; do [ -d "$w" ] && echo "fuzz-tmp|$w"; done
  fi
}

advice() { # role path kb last
  local role="$1" path="$2" kb="$3" last="$4" now
  now=$(date +%s)
  case "$role" in
    stream | seed) echo "DELETE: per-stream Mac targets are retired; the orchestrator runs: rm -rf $path" ;;
    worktree)
      [ "$kb" -lt 102400 ] && return 0
      case "$path" in
        */s-integrate/*) echo "release worktree: keep; scripts/release.sh drops dibs's last release build" ;;
        *) echo "DELETE when the stream has reported: Mac builds go to the shared target" ;;
      esac
      ;;
    shared | owner)
      [ "$kb" -gt $((RESET_GB * 1048576)) ] && echo "over ${RESET_GB} GB: sweep, or delete it and let the next build fill it"
      ;;
    tree | tree-fuzz | fuzz)
      if [ "$last" -gt 0 ] && [ $((now - last)) -gt $((IDLE_HOURS * 3600)) ]; then echo "idle over ${IDLE_HOURS}h: prune deletes it"
      elif [ "$kb" -gt $((RESET_GB * 1048576)) ]; then echo "over ${RESET_GB} GB: prune resets it when idle"; fi
      ;;
    fuzz-copy | fuzz-tmp) echo "a fuzz run's copy: prune deletes it once its process is gone" ;;
    fuzz-home) echo "a fuzz-gate.sh home its gate did not delete: prune deletes it 12h after its last write" ;;
  esac
}

report() {
  local line role path kb last total=0
  printf '%-8s %-10s %-10s %s\n' SIZE "LAST BUILD" ROLE PATH
  while IFS='|' read -r role path; do
    [ -e "$path" ] || continue
    kb="$(size_kb "$path")"
    kb="${kb:-0}"
    # A worktree's src-tauri/target that holds only build.rs's build number is not a target.
    [ "$role" = worktree ] && [ "$kb" -lt 102400 ] && continue
    total=$((total + kb))
    last="$(last_build "$path")"
    printf '%-8s %-10s %-10s %s\n' "$(human "$kb")" "$(ago "$last")" "$role" "$path"
    line="$(advice "$role" "$path" "$kb" "$last")"
    [ -n "$line" ] && printf '%30s %s\n' '' "$line"
  done < <(targets_here)
  printf '%-8s total (du counts APFS clones in full, so this can exceed what deleting frees)\n' "$(human "$total")"
  echo "free: $(free_gb) GB on $(df -P "$HOME" | awk 'NR == 2 { print $6 }'); the build guard is $GUARD_GB GB"
}

# ── guard ──────────────────────────────────────────────────────────────────────────────────────

guard() {
  local need="${1:-$GUARD_GB}" have
  have="$(free_gb)"
  if [ "$have" -lt "$need" ]; then
    echo "target-budget: $have GB free, under the $need GB guard. Do not build; hand back, and say so." >&2
    echo "  scripts/target-budget.sh report  shows what is taking the space." >&2
    return 1
  fi
}

# ── cargo, in the shared target ────────────────────────────────────────────────────────────────

# The command with cargo's JSON messages turned on, which are the list of the units it used:
# `--message-format=json-render-diagnostics` before any `--`, so diagnostics still render on stderr as
# they always do. Not a second, `--no-run` replay afterwards: under `cargo clippy` the build script is
# compiled by clippy-driver, so a clippy command and any other command recompile build.rs in turn,
# re-run it, and recompile dibs (measured: a replay cost 23 s of checking and 61 s of building).
with_json() {
  local a seen=0
  for a in "$@"; do
    if [ $seen = 0 ] && [ "$a" = -- ]; then printf '%s\n' --message-format=json-render-diagnostics; seen=1; fi
    printf '%s\n' "$a"
  done
  [ $seen = 1 ] || printf '%s\n' --message-format=json-render-diagnostics
}
subcommand() {
  local a
  for a in "$@"; do
    case "$a" in --) return ;; +* | -*) ;; *) echo "$a"; return ;; esac
  done
}

inner() { # runs holding the target lock and a build slot
  export CARGO_TARGET_DIR="$TARGET"
  if [ "${DIBS_INCREMENTAL:-0}" = 1 ]; then export CARGO_INCREMENTAL=1; else export CARGO_INCREMENTAL=0; fi
  local sub rc tmp json=0 a
  sub="$(subcommand "$@")"
  for a in "$@"; do case "$a" in --message-format*) json=1 ;; esac; done
  tmp="$(mktemp "${TMPDIR:-/tmp}/target-budget.XXXXXX")"
  case "$sub" in
    test | clippy | build | check)
      if [ $json = 1 ]; then
        # The caller reads cargo's JSON on stdout itself; keep a copy.
        cargo "$@" | tee "$tmp"
        rc=${PIPESTATUS[0]}
      else
        local args=() line
        while IFS= read -r line; do args+=("$line"); done < <(with_json "$@")
        # cargo's messages to the record, everything else (a test run's output) through, a line at a
        # time so it still streams.
        cargo "${args[@]}" | awk -v f="$tmp" '/^\{"reason":/ { print > f; next } { print; fflush() }'
        rc=${PIPESTATUS[0]}
      fi
      if [ $rc = 0 ] && [ -s "$tmp" ]; then
        node "$SWEEP" record "$TARGET" "$sub" "$tmp" >&2 || true
        case "${DIBS_SWEEP:-1}" in
          0) ;;
          dry) node "$SWEEP" sweep "$TARGET" --days "$SWEEP_DAYS" --require clippy,test --dry-run >&2 || true ;;
          *) node "$SWEEP" sweep "$TARGET" --days "$SWEEP_DAYS" --require clippy,test >&2 || true ;;
        esac
      fi
      ;;
    *)
      cargo "$@"
      rc=$?
      ;;
  esac
  rm -f "$tmp"
  return $rc
}

run_cargo() {
  [ $# -gt 0 ] || die "usage: $0 cargo ARGS..."
  # On EC2 each tree builds in its own target, through scripts/ec2/builder.sh.
  [ "$OS" = Darwin ] || [ -n "${DIBS_SHARED_TARGET:-}" ] || die "cargo: the shared target is the Mac's; on EC2 use scripts/ec2/builder.sh"
  TARGET="${DIBS_SHARED_TARGET:-$MAC_TARGET}"
  guard || exit 3
  mkdir -p "$TARGET"
  [ -f "$TARGET/CACHEDIR.TAG" ] ||
    printf 'Signature: 8a477f597d28d172789f06886806bc55\n# cargo target directory, shared (scripts/target-budget.sh)\n' >"$TARGET/CACHEDIR.TAG"
  local run=()
  [ -x "$SLOT" ] && run=("$SLOT")
  if [ "$OS" = Darwin ] && [ "${DIBS_OWNER_WAITING:-0}" != 1 ]; then run=(${run[@]+"${run[@]}"} taskpolicy -b); fi
  echo "target-budget: cargo $* — in $TARGET, waiting for its lock and a build slot" >&2
  DIBS_TB_TARGET="$TARGET" locked "$TARGET.lock" ${run[@]+"${run[@]}"} bash "$ROOT/scripts/target-budget.sh" __inner "$@"
}

# ── sweep ──────────────────────────────────────────────────────────────────────────────────────

sweep() {
  local t=""
  case "${1:-}" in "" | -*) ;; *) t="$1"; shift ;; esac
  if [ -z "$t" ]; then
    if [ "$OS" = Darwin ]; then t="$MAC_TARGET"; else t="$PWD/src-tauri/target"; fi
  fi
  [ -d "$t" ] || die "no target directory at $t"
  locked "$t.lock" node "$SWEEP" sweep "$t" --days "$SWEEP_DAYS" --require clippy,test "$@"
}

# ── prune ──────────────────────────────────────────────────────────────────────────────────────

# Delete a tree's target unless a cargo is building in it now (it holds the lock on .cargo-lock).
drop_target() {
  local t="$1" lock="$1/debug/.cargo-lock"
  if [ -f "$lock" ] && command -v flock >/dev/null; then
    flock -n "$lock" rm -rf "$t" || { echo "  skipped (a build holds it): $t"; return 1; }
  else
    rm -rf "$t"
  fi
}

pid_alive() { [ -n "$1" ] && kill -0 "$1" 2>/dev/null; }

prune() {
  local apply=0 here now t last role
  [ "${1:-}" = --apply ] && apply=1
  if [ "$OS" = Darwin ]; then
    echo "target-budget: on the Mac nothing is deleted from here (agents may not); the orchestrator runs:"
    while IFS='|' read -r role t; do
      case "$role" in
        stream | seed) echo "  rm -rf $t" ;;
        worktree)
          [ "$(size_kb "$t")" -lt 102400 ] && continue
          case "$t" in */s-integrate/*) ;; *) echo "  rm -rf $t   # once its stream has reported" ;; esac
          ;;
      esac
    done < <(targets_here)
    return 0
  fi
  here="$(cd "${DIBS_TREE_DIR:-$PWD}" && pwd)"
  now=$(date +%s)
  # Sizes only for what goes: du over every tree's target would cost a minute of disk on every run.
  say_do() {
    local kb
    kb="$(size_kb "$1")"
    if [ $apply = 1 ]; then echo "  delete $(human "${kb:-0}") $1"; "${@:2}"; else echo "  would delete $(human "${kb:-0}") $1"; fi
  }
  echo "target-budget: prune ($([ $apply = 1 ] && echo applying || echo 'dry run; --apply deletes')), idle over ${IDLE_HOURS}h"
  local list="" line
  while IFS='|' read -r role t; do
    case "$t" in "$here"/*) continue ;; esac
    case "$role" in
      tree | tree-fuzz | fuzz)
        last="$(last_build "$t")"
        # 0 is "could not tell", which is never taken for idle.
        if [ "$last" -gt 0 ] && [ $((now - last)) -gt $((IDLE_HOURS * 3600)) ]; then
          say_do "$t" drop_target "$t"
        else
          list="$list$last|$t"$'\n'
        fi
        ;;
      fuzz-copy)
        pid_alive "$(basename "$t")" || say_do "$t" rm -rf "$t"
        ;;
      fuzz-home)
        last="$(last_build "$t")"
        [ "$last" -gt 0 ] && [ $((now - last)) -gt 43200 ] && say_do "$t" rm -rf "$t"
        ;;
      fuzz-tmp)
        # libFuzzer's fork mode names its directory after the parent: FuzzWithFork<pid>.dir.
        line="$(basename "$t" | sed -n 's/.*FuzzWithFork\([0-9][0-9]*\)\.dir$/\1/p')"
        pid_alive "$line" || say_do "$t" rm -rf "$t"
        ;;
    esac
  done < <(targets_here)
  # Then, while the disk is short, the least recently built of the rest, but none built in the last 6 hours.
  if [ "$(free_gb)" -lt "$PRUNE_TO_GB" ]; then
    echo "  $(free_gb) GB free, under $PRUNE_TO_GB GB: the least recently built targets next"
    printf '%s' "$list" | sort -n | while IFS='|' read -r last t; do
      [ -n "$t" ] || continue
      [ "$(free_gb)" -lt "$PRUNE_TO_GB" ] || break
      [ $((now - last)) -gt 21600 ] || break
      say_do "$t" drop_target "$t"
    done
  fi
  echo "  free: $(free_gb) GB"
}

case "${1:-}" in
  report) report ;;
  guard) shift; guard "$@" ;;
  cargo) shift; run_cargo "$@" ;;
  __inner) shift; TARGET="$DIBS_TB_TARGET"; inner "$@" ;;
  sweep) shift; sweep "$@" ;;
  prune) shift; prune "$@" ;;
  *) sed -n '2,13p' "$0" | sed 's/^# \{0,1\}//'; exit 2 ;;
esac
