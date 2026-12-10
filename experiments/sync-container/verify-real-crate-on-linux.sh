#!/usr/bin/env bash
# THE SLOW, SEPARATE JOB: does the REAL src-tauri crate build and pass its Rust gate on Linux?
#
# This is not part of run.sh. run.sh measures the sync design against a model and takes seconds;
# this takes minutes and answers a different question — whether the container lane could one day
# host the REAL `src-tauri/src/sync/*` tests when they exist. If it can, no crate extraction is
# needed and the specs' PROPOSED test paths stay where they are.
#
#   ./experiments/sync-container/verify-real-crate-on-linux.sh
#
# THREE THINGS THAT COST TIME IF YOU GET THEM WRONG, all measured rather than assumed:
#
#  1. A READ-ONLY BIND MOUNT CANNOT BE BUILT IN. tauri-build writes into the SOURCE tree, so a `:ro`
#     mount fails the build script with "Read-only file system (os error 30)" right after
#     `cargo:PERMISSION_FILES_PATH=...` — that exact failure was measured by an earlier probe rather
#     than by this script, and the corroboration you can check in one command is that the generated
#     output is in the repo and gitignored: `src-tauri/gen/schemas` exists on disk and `.gitignore:13`
#     is `src-tauri/gen/`. The repo-safe method is therefore: mount `:ro`, then `tar | tar` the tree
#     into a container-local directory and build there. That is what this script does, and it is why
#     the repo is never written to — verified after every run with `git status --porcelain`.
#  2. THE WHOLE REPO IS NEEDED, not just src-tauri. `src-tauri/tests/ipc_contract.rs:37` reads
#     `src/ipc/mock.ts`, and its own self-check at `:338` fails loudly if the scanner finds nothing.
#  3. RUN AS A NON-ROOT USER. `store::recovery::tests::a_read_only_directory_produces_an_error...`
#     chmods a directory to 0o500 and expects the open to fail. Root bypasses that, so the test
#     FAILS as root and PASSES as uid 1000.
#
# TWO ONE-LINE PATCHES ARE APPLIED TO THE CONTAINER COPY ONLY, never to the repo:
#   * src-tauri/src/actions/appicon.rs — `a_real_installed_application_reaches_the_wire_as_a_png_data_url`
#     references `crate::platform::macos::MacBundles`, which does not exist on Linux.
#   * src-tauri/src/hotkeys/mod.rs — `an_equivalent_chord_written_differently_still_routes` binds
#     `Command+Shift+M` and fires `CmdOrCtrl+Shift+M`. Those are the same chord on macOS and
#     DIFFERENT chords on Linux, where `CmdOrCtrl` is Ctrl. That is a genuine platform semantic, not
#     an oversight, so gating it loses nothing: the macOS lane still runs it.

set -uo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO="$(cd "$HERE/../.." && pwd)"
IMAGE="${IMAGE:-rust:1.90-slim-bookworm}"

echo "repo (read-only): $REPO"
echo "image:            $IMAGE"
echo

docker run --rm -v "$REPO:/repo:ro" "$IMAGE" bash -euo pipefail -c '
  echo "--- apt: the eleven packages a tauri 2 crate needs on Linux ---"
  export DEBIAN_FRONTEND=noninteractive
  apt-get update -qq
  apt-get install -y -qq build-essential pkg-config cmake clang \
    libwebkit2gtk-4.1-dev libgtk-3-dev libsoup-3.0-dev libjavascriptcoregtk-4.1-dev \
    librsvg2-dev libssl-dev libayatana-appindicator3-dev libxdo-dev >/dev/null
  echo "    installed"

  echo "--- copying the worktree out of the read-only mount (tauri-build writes into the source tree) ---"
  useradd -u 1000 -m runner
  mkdir -p /work
  tar -C /repo -cf - \
      --exclude=./node_modules --exclude=./src-tauri/target --exclude=./.git \
      --exclude=./.playwright-mcp --exclude=./dist/assets . | tar -C /work -xf -
  chown -R runner:runner /work
  echo "    copied $(du -sh /work | cut -f1)"

  echo "--- the two cfg patches, on the CONTAINER COPY only ---"
  sed -i "s|^    fn a_real_installed_application_reaches_the_wire_as_a_png_data_url|    #[cfg(target_os = \"macos\")]\n    fn a_real_installed_application_reaches_the_wire_as_a_png_data_url|" /work/src-tauri/src/actions/appicon.rs
  sed -i "s|^    fn an_equivalent_chord_written_differently_still_routes|    #[cfg(target_os = \"macos\")]\n    fn an_equivalent_chord_written_differently_still_routes|" /work/src-tauri/src/hotkeys/mod.rs
  grep -n -B1 "fn a_real_installed_application_reaches_the_wire_as_a_png_data_url" /work/src-tauri/src/actions/appicon.rs | tail -3
  grep -n -B1 "fn an_equivalent_chord_written_differently_still_routes" /work/src-tauri/src/hotkeys/mod.rs | tail -3

  echo "--- cargo check --lib, as uid 1000 ---"
  su runner -c "cd /work/src-tauri && CARGO_TARGET_DIR=/work/ctarget cargo check --locked --lib -j 2 2>&1 | tail -5"

  echo "--- cargo test, as uid 1000, -j 2 ---"
  # THE PIPELINE USED TO SWALLOW THE VERDICT. This was written as
  #   su runner -c "... cargo test ... | grep -E ... | tail -40"
  # and `su` returns the status of the INNER shell, which is dash, which has no pipefail — so the
  # status was `tail`s, which is always 0. The lane therefore printed `exit=0` and
  # "the repository is unchanged" over a run in which a target had FAILED, with the failure visible
  # only to a reader who read the filtered lines carefully. That is the same false-green shape the
  # engine lane was carrying, so it is closed the same way: the output goes to a file, the verdict is
  # computed from it, and the lane exits non-zero when a target failed — which is what `cargo test`
  # itself does.
  su runner -c "cd /work/src-tauri && CARGO_TARGET_DIR=/work/ctarget cargo test --locked -j 2 --no-fail-fast > /work/test.log 2>&1; true"
  grep -E "^(test result|running|error|warning: unused)" /work/test.log | tail -40
  failed_targets=$(( $(grep -cE "^test result: FAILED" /work/test.log) ))
  if [ "$failed_targets" -eq 0 ]; then
    echo "    VERDICT: every target passed on Linux"
  else
    echo "    VERDICT: $failed_targets target(s) FAILED on Linux, and these are the tests:"
    grep -E "FAILED$" /work/test.log | grep -vE "^test result" | sed "s/^/        /"
  fi

  echo "--- the #[ignore] census, which is a free positive control for the lane ---"
  # COMPUTED, NOT WRITTEN DOWN. The hard-coded expectation here read "3 on Linux, 15 on macOS" and
  # went stale the moment the sync wave added four env-driven phases to
  # tests/sync_two_device_container.rs — so a reader hit a number that disagreed with the prose
  # directly above a line telling them that any disagreement is a real signal. The counts are now
  # derived from the tree on every run, and the prose says only WHY they differ.
  # NO SINGLE QUOTE MAY APPEAR BELOW. This whole docker command is one single-quoted argument in
  # the outer script, so writing `tr -d` with a single-quoted space CLOSES it: the outer shell then
  # splits the command at that space and `bash -c` receives a TRUNCATED script. That is exactly what
  # happened here, and the error was `-c: line 38: unexpected EOF while looking for matching )`.
  # Because `set -e` exits silently, the only visible symptom was this census printing its header
  # and then nothing at all. An arithmetic expansion strips the padding wc emits and needs no tr.
  total=$(( $(grep -rnE "^[[:space:]]*#\[ignore" /work/src-tauri/src /work/src-tauri/tests | wc -l) ))
  macos=$(( $(grep -rnE "^[[:space:]]*#\[ignore" /work/src-tauri/src/platform/macos | wc -l) ))
  echo "    attributes in the tree: $total, of which $macos are inside platform/macos"
  echo "    so a macOS run should report $total ignored and a Linux run $((total - macos)),"
  echo "    because platform/macos is cfg-ed out and its tests are never compiled here."
  echo "    Either number disagreeing with the test-result lines above is a real signal."

  # The LAST command in this block, so the lane exits non-zero when a target failed.
  [ "$failed_targets" -eq 0 ]
'
code=$?
echo
echo "exit=$code"
echo "the repository was mounted read-only and is unchanged; the build happened in /work inside the container."
exit $code
