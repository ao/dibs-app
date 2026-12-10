#!/usr/bin/env bash
# Tier 1 — the Gherkin suite over `npm run dev:web`, in a browser.
#
#   npm run test:web                       the whole suite
#   npm run test:web -- --grep 'DIBS-066'   one capability
#   npm run test:web -- --headed           watch it happen
#
# Regenerating one baseline is deliberately awkward, and that is
# 40-validation/screenshot-policy.md §10.2: a command that refreshes every image
# is the mechanism by which a suite stops being evidence, so this runner has no
# --update-all. Name each capture:
#
#   DIBS_BASELINE=DIBS-066--one-hit-row npm run test:web -- --update-snapshots
#
# Why this wrapper exists rather than a bare `npx playwright test`: the summary
# below. strategy.md §7.7 requires the three pending tags to be reported
# separately from a pass, because "a suite that reports 240 passing while 90 are
# skipped is a suite nobody reads twice" — and Playwright's list reporter prints
# one "skipped" count with no reason attached. It also echoes every capture's
# `not-proof-of`, so a green screenshot is never read as more than it is
# (screenshot-policy §8).
set -uo pipefail

cd "$(dirname "$0")/.."

RESULTS=tmp-tier1/results.json

# `-j 2` (cargo) and `--maxWorkers=2` (vitest) are mandatory on this machine
# (AGENTS.md §4). The browser tier is the exception, and the flag it wants is
# neither of those: `workers: 2` is pinned in playwright.config.ts, `--maxWorkers`
# is not a Playwright option at all, and `--workers` on top of the config is the
# one thing not to do here. So: run this bare.
#
#   npm run test:web                     correct
#   npm run test:web --maxWorkers=2      harmless — npm eats the flag itself
#   npm run test:web -- --maxWorkers=2   Playwright exits `unknown option` and runs NOTHING
#
# The summary below is read by people and by agents, so the last of those must not
# be able to print one. Deleting the report first is what makes that true: the file
# is written by the run, so if it is absent afterwards the run did not report, and
# the check below says so instead of parsing the previous run's numbers. Before
# this line existed, that invocation printed a complete, plausible, entirely stale
# summary — exit 1, and a stream nearly reported a fabricated baseline from it.
rm -f "$RESULTS"

npx playwright test --config playwright.config.ts "$@"
STATUS=$?

if [ ! -f "$RESULTS" ]; then
  echo
  echo "no $RESULTS — the run did not get as far as reporting." >&2
  exit "${STATUS:-1}"
fi

node --input-type=module -e '
import { readFileSync } from "node:fs";
const report = JSON.parse(readFileSync("tmp-tier1/results.json", "utf8"));
const tests = [];
const walk = (suite) => {
  for (const spec of suite.specs ?? []) for (const test of spec.tests ?? []) tests.push({ title: spec.title, test });
  for (const child of suite.suites ?? []) walk(child);
};
for (const suite of report.suites ?? []) walk(suite);

const bucket = { passed: [], failed: [], "pending-harness": [], "pending-fixture": [], "fails-today": [] };
const notProofOf = [];
for (const { title, test } of tests) {
  const result = test.results?.[test.results.length - 1] ?? {};
  const annotations = [...(test.annotations ?? []), ...(result.annotations ?? [])];
  const tags = annotations.filter((a) => a.type === "tag").map((a) => a.description);
  for (const a of annotations) {
    if (a.type === "not-proof-of") notProofOf.push(a.description);
  }
  if (test.status === "skipped" || result.status === "skipped") {
    const pending = annotations.find((a) => a.type === "pending");
    const which = tags.includes("@pending-fixture") ? "pending-fixture" : "pending-harness";
    bucket[which].push([title, (pending?.description ?? "").replace(/^@\S+:\s*/, "")]);
    continue;
  }
  if (result.status !== "passed") { bucket.failed.push([title, result.error?.message?.split("\n")[0] ?? ""]); continue; }
  if (tags.includes("@fails-today")) {
    const why = annotations.find((a) => a.type === "fails-today");
    bucket["fails-today"].push([title, (why?.description ?? "").split(" — ").slice(1).join(" — ")]);
    continue;
  }
  bucket.passed.push([title, ""]);
}

const line = (label, rows) => {
  console.log(`  ${String(rows.length).padStart(3)}  ${label}`);
  for (const [title, note] of rows) {
    console.log(`       · ${title}`);
    if (note) console.log(`         ${note.length > 150 ? note.slice(0, 150) + "…" : note}`);
  }
};
console.log("");
console.log("── Tier 1 ─────────────────────────────────────────────────────────────────────");
line("passed — runnable today, green", bucket.passed);
line("FAILED", bucket.failed);
line("@fails-today — red on purpose; the capability is `partial` and this is the fix\x27s spec", bucket["fails-today"]);
line("@pending-fixture — needs a fixture that does not exist", bucket["pending-fixture"]);
line("@pending-harness — needs a named src/ipc/mock.ts change", bucket["pending-harness"]);
if (notProofOf.length > 0) {
  console.log("");
  console.log("  what the green captures do NOT establish (screenshot-policy.md §8):");
  for (const entry of [...new Set(notProofOf)]) console.log(`       · ${entry}`);
}
console.log("───────────────────────────────────────────────────────────────────────────────");
if (bucket.failed.length > 0) process.exit(1);
'
SUMMARY=$?

# A red suite is red whichever half noticed.
if [ "$STATUS" -ne 0 ] || [ "$SUMMARY" -ne 0 ]; then exit 1; fi
exit 0
