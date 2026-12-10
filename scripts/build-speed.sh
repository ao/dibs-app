#!/usr/bin/env bash
# scripts/build-speed.sh WHAT... — measure Dibs's build times on the EC2 Linux builder.
#
#   scripts/ec2/builder.sh run --head "bash scripts/build-speed.sh profiles parallel noop sccache"
#
# Prints one tab-separated line per measurement (`what  config  seconds  bytes`) and keeps them in
# ~/build-speed/results.tsv. docs/superpowers/build-speed-2026-10-28.md holds what was measured.
#
#   profiles   the release profile as it is (lto = true, codegen-units = 1) against thin LTO with
#              codegen-units = 16, set through CARGO_PROFILE_RELEASE_*: a cold build of each, then
#              two rebuilds with nothing changed (when this was measured build.rs recompiled the
#              dibs crate every time; it now re-runs only when an input changed, and a release
#              always changes one, dist/), and the stripped binary's size.
#   parallel   two release builds of one profile, one after the other and then at once, each in its
#              own target directory — the shape release.sh now gives the two architectures.
#   noop       `cargo test --no-run` twice with nothing changed: what a gate command costs when it has
#              nothing to do (48 s each while build.rs moved the build number on every command).
#   sccache    a cold `cargo test --no-run` in a fresh target directory, without sccache, then with
#              it twice (filling the cache, then from it, in a second fresh directory).
#
# The release builds are pinned to DIBS_SPEED_CPUS cores (default 12, the M3 Pro's count) with
# taskset, at DIBS_SPEED_JOBS jobs (default 2, release.sh's CARGO_BUILD_JOBS), so the shape of the
# Mac's release build is what is timed; the absolute times are the builder's, not the Mac's. The
# dev-profile ones (noop, sccache) use the whole host, as `builder.sh gates` does. The release builds
# carry the `tauri/custom-protocol` feature and the built frontend, as `tauri build` gives them.
set -uo pipefail
cd "$(dirname "$0")/.."
[ -f ~/.cargo/env ] && . ~/.cargo/env
export CARGO_TERM_COLOR=never

CPUS="${DIBS_SPEED_CPUS:-12}"
JOBS="${DIBS_SPEED_JOBS:-2}"
work="$HOME/build-speed"
mkdir -p "$work"
results="$work/results.tsv"
pin=(taskset -c "0-$((CPUS - 1))")
MANIFEST=src-tauri/Cargo.toml

note() { printf '%s\t%s\t%s\t%s\n' "$1" "$2" "$3" "${4:-}" | tee -a "$results"; }
timed() { # timed WHAT CONFIG COMMAND... — note the seconds the command took
  local what="$1" config="$2" t0 t1
  shift 2
  t0=$(date +%s.%N)
  "$@" >"$work/last.log" 2>&1 || { echo "FAILED: $what $config (see $work/last.log)" >&2; tail -n 20 "$work/last.log" >&2; return 1; }
  t1=$(date +%s.%N)
  LAST=$(awk -v a="$t0" -v b="$t1" 'BEGIN { printf "%.1f", b - a }')
  note "$what" "$config" "$LAST" "${BYTES:-}"
}

release_env() { # release_env CONFIG — the profile, as environment
  case "$1" in
    fat) echo "CARGO_PROFILE_RELEASE_LTO=true CARGO_PROFILE_RELEASE_CODEGEN_UNITS=1" ;;
    thin) echo "CARGO_PROFILE_RELEASE_LTO=thin CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16" ;;
  esac
}
release_build() { # release_build CONFIG TARGET_DIR [JOBS]
  # Every time: `builder.sh run` from this tree's name, mid-measurement, re-syncs it with
  # rsync --delete and takes the built dist/ with it (it happened, 2026-10-28).
  frontend
  # shellcheck disable=SC2046 # the profile variables, split on purpose
  env $(release_env "$1") CARGO_TARGET_DIR="$2" CARGO_BUILD_JOBS="${3:-$JOBS}" \
    "${pin[@]}" cargo build --release --manifest-path "$MANIFEST" --features tauri/custom-protocol
}

frontend() { [ -f dist/index.html ] || npm run build >"$work/frontend.log" 2>&1 </dev/null; }

echo "host: $(nproc) cpus; pinned to $CPUS with taskset; CARGO_BUILD_JOBS=$JOBS; load $(cut -d' ' -f1-3 /proc/loadavg)" >&2
for what in "$@"; do
  case "$what" in
    profiles)
      frontend
      for config in fat thin; do
        dir="$work/release-$config"
        rm -rf "$dir"
        # Cold at every pinned core: at -j 2 a cold build of ~620 crates takes most of an hour, and a
        # cold build happens once per profile change, not once per release.
        BYTES="" timed "cold release build, -j $CPUS" "$config" release_build "$config" "$dir" "$CPUS" || continue
        bin="$dir/release/dibs"
        BYTES="$(stat -c %s "$bin")"
        note "binary size, stripped" "$config" "-" "$BYTES"
        for n in 1 2; do BYTES="" timed "release rebuild, nothing changed, -j $JOBS ($n)" "$config" release_build "$config" "$dir"; done
        BYTES="" timed "release rebuild, nothing changed, -j $CPUS" "$config" release_build "$config" "$dir" "$CPUS"
      done
      ;;
    parallel)
      frontend
      a="$work/release-fat" b="$work/release-fat-2"
      [ -x "$a/release/dibs" ] || release_build fat "$a" >/dev/null 2>&1
      rm -rf "$b"
      cp -a "$a" "$b"
      both_serial() { release_build fat "$a" && release_build fat "$b"; }
      both_parallel() {
        local pa pb sa=0 sb=0
        release_build fat "$a" & pa=$!
        release_build fat "$b" >"$work/second.log" 2>&1 & pb=$!
        wait "$pa" || sa=$?
        wait "$pb" || sb=$?
        [ "$sa" -eq 0 ] && [ "$sb" -eq 0 ]
      }
      BYTES="" timed "two release rebuilds, one after the other" fat both_serial
      BYTES="" timed "two release rebuilds, at once" fat both_parallel
      ;;
    noop)
      dir="$work/dev"
      BYTES="" timed "cargo test --no-run (warms the target)" dev env CARGO_TARGET_DIR="$dir" cargo test --no-run --manifest-path "$MANIFEST"
      for n in 1 2; do
        BYTES="" timed "cargo test --no-run, nothing changed ($n)" dev env CARGO_TARGET_DIR="$dir" cargo test --no-run --manifest-path "$MANIFEST"
      done
      ;;
    sccache)
      if ! command -v sccache >/dev/null; then
        echo "installing sccache (cargo install --locked)" >&2
        cargo install sccache --locked >"$work/sccache-install.log" 2>&1 || { echo "could not install sccache" >&2; continue; }
      fi
      export SCCACHE_DIR="$work/sccache-cache"
      rm -rf "$SCCACHE_DIR" "$work/dev-cold" "$work/dev-fill" "$work/dev-hit"
      sccache --stop-server >/dev/null 2>&1 || true
      BYTES="" timed "cold cargo test --no-run, no sccache" dev env CARGO_TARGET_DIR="$work/dev-cold" cargo test --no-run --manifest-path "$MANIFEST"
      BYTES="" timed "cold cargo test --no-run, sccache filling" dev env RUSTC_WRAPPER=sccache CARGO_TARGET_DIR="$work/dev-fill" cargo test --no-run --manifest-path "$MANIFEST"
      sccache --zero-stats >/dev/null
      BYTES="" timed "cold cargo test --no-run, sccache warm" dev env RUSTC_WRAPPER=sccache CARGO_TARGET_DIR="$work/dev-hit" cargo test --no-run --manifest-path "$MANIFEST"
      sccache --show-stats | sed 's/^/  sccache: /' >&2
      rm -rf "$work/dev-cold" "$work/dev-fill" "$work/dev-hit"
      ;;
    *) echo "unknown measurement '$what'" >&2; exit 2 ;;
  esac
done
