#!/usr/bin/env bash
# scripts/chaos.sh [--known] — the chaos suites (src-tauri/tests/chaos_*.rs) at full strength.
#
# Meant for the EC2 Linux builder, never this Mac (heavy, and it fills a filesystem):
#
#   scripts/ec2/builder.sh run "scripts/chaos.sh"            # scaled up, plus the ignored halves
#   scripts/ec2/builder.sh run "scripts/chaos.sh --known"    # also the known defects, expected red
#   scripts/ec2/builder.sh run "DIBS_CHAOS_SEED=123 scripts/chaos.sh"   # replay a failure
#
# The ordinary `cargo test` already runs every fast chaos test at a small scale. This turns the
# knobs up — hundreds of SIGKILLs instead of eight, hundreds of damage shapes, a ten-second
# clipboard storm — and runs the `#[ignore]`d tests, which need the builder's 16 MB tmpfs at
# /mnt/tiny (the disk-full tests) or measure the process itself (resident memory). Every random
# choice is seeded and the seed printed as `[chaos] …: DIBS_CHAOS_SEED=<n>`; set it to replay.
#
# The disk-full tests run one at a time: the tmpfs is one filesystem, shared with any other
# stream on the host, and each test fills all of it for a moment. They clean up after
# themselves even when they fail, and name their directories `dibs-chaos-*`.
set -euo pipefail
cd "$(dirname "$0")/../src-tauri"
[ -f ~/.cargo/env ] && . ~/.cargo/env

export DIBS_CHAOS_KILLS="${DIBS_CHAOS_KILLS:-200}"
export DIBS_CHAOS_DAMAGE="${DIBS_CHAOS_DAMAGE:-300}"
export DIBS_CHAOS_STORM_MS="${DIBS_CHAOS_STORM_MS:-10000}"
export DIBS_CHAOS_OWN_WRITES="${DIBS_CHAOS_OWN_WRITES:-1000}"
export DIBS_CHAOS_ON_DEVICE_TURNS="${DIBS_CHAOS_ON_DEVICE_TURNS:-400}"
# r030's file browsing: rounds of folders deleted mid-browse and random paths (20 and 300 in the
# ordinary run; one knob for both, so each runs 1,000 here).
export DIBS_CHAOS_FILES="${DIBS_CHAOS_FILES:-1000}"
tiny="${DIBS_CHAOS_TINY:-/mnt/tiny}"
if [ -d "$tiny" ] && [ -w "$tiny" ]; then
  export DIBS_CHAOS_TINY="$tiny"
else
  echo "no writable small filesystem at $tiny: the disk-full tests will say so and skip" >&2
fi

# chaos_files, chaos_shortcuts and chaos_eventkit are r030's (0.3.0): the file system under the
# field, fake `shortcuts` binaries that hang, flood and lie, and an EventKit store that hangs,
# refuses and revokes. chaos_shortcuts' `#[ignore]`d tests drive this Mac's own /usr/bin/shortcuts
# and are compiled only on macOS, so on the Linux builder the second step has none of them.
# chaos_boards is 0.4.0's: boards and snippets when the store misbehaves underneath them.
suites=(--test chaos_store --test chaos_clipboard --test chaos_settings --test chaos_time
        --test chaos_network --test chaos_updates --test chaos_on_device
        --test chaos_files --test chaos_shortcuts --test chaos_eventkit
        --test chaos_boards)
fail=0
step() {
  local name="$1"; shift
  local t0=$SECONDS
  echo "==== $name"
  if "$@"; then echo "==== $name: ok ($((SECONDS - t0))s)"; else echo "==== $name: FAILED ($((SECONDS - t0))s)"; fail=1; fi
}

step "the chaos suites, scaled up" cargo test "${suites[@]}" -- --nocapture
# `chaos_store_child` is the SIGKILL test's other half, which only does anything as a child.
# The known defects are left to `--known` below.
step "disk full, a second volume, resident memory" \
  cargo test "${suites[@]}" -- --ignored --test-threads=1 --nocapture \
  --skip chaos_store_child --skip undo_after_the_clock_went_back \
  --skip a_data_directory_deleted_while_running
if [ "${1:-}" = --known ]; then
  # Expected to fail until fixed; see docs/superpowers/chaos-native-checklist.md, "Found on
  # Linux and not fixed". Reported, never counted against the run.
  echo "==== known defects (expected to fail)"
  cargo test --test chaos_time -- --ignored --exact undo_after_the_clock_went_back_puts_back_the_delete_the_user_just_made || true
  cargo test --test chaos_store -- --ignored --exact a_data_directory_deleted_while_running_does_not_take_the_copies_made_after_it || true
fi
exit $fail
