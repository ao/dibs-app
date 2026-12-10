#!/usr/bin/env bash
# scripts/baseline-record.sh OUT [SUITE...] — run the suites and record every test's name and result.
#
# Runs on the EC2 Linux builder, in a tree `scripts/ec2/builder.sh` has synced, never on the Mac:
#
#   scripts/ec2/builder.sh run --head "DIBS_RECORD_COMMIT=$(git rev-parse HEAD) scripts/baseline-record.sh tmp-baseline"
#   scripts/ec2/builder.sh pull tmp-baseline
#
# SUITE is any of rust vitest tier1 chaos fuzz screenshots; the default is all six. For each:
#
#   OUT/raw/<suite>.log        everything the suite printed
#   OUT/raw/<suite>.exit       its exit status
#   OUT/raw/<suite>.seconds    how long it took
#   OUT/raw/vitest.json, tier1.json, screenshots.json   the JSON reporters' own files
#   OUT/<suite>.json           every test's id and status, written by `baseline-compare.mjs normalize`
#   OUT/meta.json              the commit, the host and the tool versions
#
# A failing suite is recorded, not fatal: what failed is the point of the record, and
# `baseline-compare.mjs compare` is what decides. The exit status is 0 when every suite was run and
# normalised, and 1 when one could not be (a suite that printed nothing parseable, or tier 1 refused
# because another tree's dev server holds its port).
#
# Why each command is the way it is:
#   rust    `cargo test --no-fail-fast`, not the gates' plain `cargo test`: without it cargo stops at
#           the first failing test binary, and every test in the binaries after it goes unrecorded.
#           Not `--quiet`, which prints dots instead of names.
#   vitest  `--maxWorkers=2`, as the gates and AGENTS.md require, plus the JSON reporter.
#   tier1   `scripts/tier1.sh`, whose `tmp-tier1/results.json` is copied. playwright.config.ts has
#           `reuseExistingServer: true` on port 1425, so on a host other trees share, a dev server
#           already on that port would be another tree's — and tier 1 would test it. Refused instead.
#   chaos   `scripts/chaos.sh`, at its full strength.
#   fuzz    the target list (`src-tauri/fuzz/run.sh list`) and each target's corpus size on this host.
#   screenshots  the website spec (`npm run screenshots`) under `screenshots/linux-fonts.sh`, as a smoke
#           test: it asserts that every page renders, not any pixel.
set -uo pipefail
cd "$(dirname "$0")/.."
[ -f ~/.cargo/env ] && . ~/.cargo/env
export CARGO_TERM_COLOR=never CI=1

out="${1:?usage: $0 OUT [rust|vitest|tier1|chaos|fuzz|screenshots]...}"
shift
[ $# -gt 0 ] || set -- rust vitest tier1 chaos fuzz screenshots
for suite in "$@"; do
  case "$suite" in rust | vitest | tier1 | chaos | fuzz | screenshots) ;; *)
    echo "unknown suite '$suite'" >&2
    exit 2
    ;;
  esac
done

root="$PWD"
mkdir -p "$out/raw"
out="$(cd "$out" && pwd)"
status=0

port_busy() { ss -Hltn "sport = :$1" 2>/dev/null | grep -q .; }

record() {
  local suite="$1"
  shift
  local t0=$SECONDS rc
  echo "==> $suite: $*" >&2
  "$@" >"$out/raw/$suite.log" 2>&1
  rc=$?
  echo "$rc" >"$out/raw/$suite.exit"
  echo "$((SECONDS - t0))" >"$out/raw/$suite.seconds"
  echo "==> $suite: exit $rc after $((SECONDS - t0))s" >&2
}

for suite in "$@"; do
  case "$suite" in
    rust)
      record rust cargo test --manifest-path src-tauri/Cargo.toml --no-fail-fast
      ;;
    vitest)
      rm -f "$out/raw/vitest.json"
      record vitest npx vitest run --maxWorkers=2 --reporter=default --reporter=json \
        --outputFile.json="$out/raw/vitest.json"
      ;;
    tier1)
      if port_busy 1425; then
        echo "port 1425 is in use on this host; tier 1 would reuse that server, which may be another tree's" \
          >"$out/raw/tier1.log"
        echo 1 >"$out/raw/tier1.exit"
        echo "==> tier1: REFUSED, port 1425 is in use" >&2
        rm -f "$out/raw/tier1.json"
        status=1
        continue
      fi
      record tier1 scripts/tier1.sh
      rm -f "$out/raw/tier1.json"
      [ -f tmp-tier1/results.json ] && cp tmp-tier1/results.json "$out/raw/tier1.json"
      ;;
    chaos)
      record chaos scripts/chaos.sh
      ;;
    fuzz)
      fuzz_list() {
        local home="${DIBS_FUZZ_HOME:-$HOME/dibs-fuzz}" t
        # `cargo fuzz list` reads the manifest only; it builds nothing.
        (cd src-tauri/fuzz && cargo +nightly fuzz list) | while read -r t; do
          [ -n "$t" ] || continue
          printf '%s\t%s\n' "$t" "$(find "$home/corpus/$t" -maxdepth 1 -type f 2>/dev/null | wc -l | tr -d ' ')"
        done
      }
      record fuzz fuzz_list
      ;;
    screenshots)
      rm -f "$out/raw/screenshots.json"
      PLAYWRIGHT_JSON_OUTPUT_NAME="$out/raw/screenshots.json" \
        record screenshots screenshots/linux-fonts.sh npx playwright test -c playwright.screenshots.config.ts \
        --reporter=list,json
      ;;
  esac
done

{
  printf '{\n'
  printf '  "commit": "%s",\n' "${DIBS_RECORD_COMMIT:-unknown}"
  printf '  "recorded_at": "%s",\n' "$(date -u +%Y-%m-%dT%H:%M:%SZ)"
  printf '  "host": "%s",\n' "$(uname -srm) · $(nproc) cpus"
  printf '  "rustc": "%s",\n' "$(rustc -V 2>/dev/null)"
  printf '  "node": "%s",\n' "$(node --version 2>/dev/null)"
  printf '  "suites": {'
  sep=""
  for suite in "$@"; do
    printf '%s\n    "%s": { "exit": %s, "seconds": %s }' "$sep" "$suite" \
      "$(cat "$out/raw/$suite.exit" 2>/dev/null || echo null)" "$(cat "$out/raw/$suite.seconds" 2>/dev/null || echo null)"
    sep=","
  done
  printf '\n  }\n}\n'
} >"$out/meta.json"

node scripts/baseline-compare.mjs normalize "$out/raw" "$out" --root "$root" "$@" || status=1
exit "$status"
