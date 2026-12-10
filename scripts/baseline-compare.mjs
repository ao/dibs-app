#!/usr/bin/env node
/**
 * baseline-compare.mjs — every test's id and status, recorded once per release and compared on
 * every run after it, so a test that used to pass cannot quietly stop existing.
 *
 *   node scripts/baseline-compare.mjs normalize RAW OUT --root ROOT [SUITE...]
 *       Read what `scripts/baseline-record.sh` left in RAW (cargo's output, the JSON reporters'
 *       files) and write OUT/<suite>.json: { suite, counts, tests: { id: status } }, ids sorted.
 *       Exit 1 if a suite's output could not be read in full.
 *
 *   node scripts/baseline-compare.mjs compare BASELINE RUN [--allow FILE] [--only a,b] [--known-failures]
 *       Compare RUN's <suite>.json files against BASELINE's. Exit 1 on any of:
 *         - a test that passed in the baseline and now fails;
 *         - a test that passed in the baseline and is missing, or no longer runs (ignored, skipped,
 *           pending, fails-today), unless the allowlist names it with a reason;
 *         - a suite whose test count dropped by more than the allowlist explains;
 *         - any failing test in the run (with --known-failures, one that also failed in the
 *           baseline is let through);
 *         - an allowlist entry with no reason, or one naming nothing in the baseline;
 *         - a suite the baseline has and the run does not.
 *
 * The allowlist, committed with the change that removes tests:
 *   { "removed": [ { "suite": "rust", "id": "src/lib.rs | old::test", "reason": "why it went" } ] }
 * An id ending in `*` matches every id it is a prefix of: a test file or module deleted whole.
 *
 * Statuses: passed, failed, ignored (Rust), skipped (vitest, Playwright), pending-fixture,
 * pending-harness and fails-today (tier 1's buckets, as scripts/tier1.sh prints them), present (a
 * fuzz target). `passed` and `present` are the passing ones.
 */
import { existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { join, relative } from 'node:path';
import { fileURLToPath } from 'node:url';

const PASSING = new Set(['passed', 'present']);
const SUITES = ['rust', 'vitest', 'tier1', 'chaos', 'fuzz', 'screenshots'];

/** `name`, then `name #2`, `name #3` for repeats — two tests may share a title, never an id. */
function adder(tests) {
  const seen = new Map();
  return (id, status) => {
    const n = (seen.get(id) ?? 0) + 1;
    seen.set(id, n);
    tests[n === 1 ? id : `${id} #${n}`] = status;
  };
}

// ── cargo test ────────────────────────────────────────────────────────────────────────────────

const RUNNING = /^\s*Running (?:unittests )?(\S+) \(/;
const DOC_TESTS = /^\s*Doc-tests (\S+)/;
const TEST_LINE = /^test (.+?) \.\.\. (.*)$/;
const RESULT = /^(ok|FAILED|ignored(?:, .*)?)$/;
const GLUED_RESULT = /\s(ok|FAILED)$/;
// libtest writes `ignored, <reason>` on the name's own line, but another test's stderr can land in
// the middle of it: `test a ... [chaos] ignored, fills a filesystem: …)random paths`, where a
// parallel test's `[chaos] random paths: …` was split around it (the container release gate,
// 2026-12-07). Read as ignored; the summary check below still catches a wrong guess.
const GLUED_IGNORED = /(?:^|\s)ignored, /;
// And the other way round: a test's stderr with no newline, then libtest's whole line after it —
// `[chaos] update-clock: DIBS_CHAOS_SEED=…test frecency_stays_… ... ok` (the container release
// gate, 2026-12-08). Only a complete result is taken from mid-line; anything less stays unread.
const GLUED_TEST_LINE = /test (\S+(?: - should panic)?) \.\.\. (ok|FAILED|ignored(?:, .*)?)$/;
// And the third shape (the container release gate, 2026-12-10): libtest's `test NAME ... ` printed,
// then a parallel test's stderr, then the result's own text, none of it at the end of the line:
// `[chaos] test NAME ... random pathsignored, fills a filesystem: …: DIBS_CHAOS_SEED=` with the
// seed on the next line. The name is certain; the result is not, so it stays unresolved and the
// section's summary decides it (settle, below) — never the text around it.
const GLUED_TEST_START = /test (\S+(?: - should panic)?) \.\.\. (.*)$/;
const SUMMARY = /^test result: (?:ok|FAILED)\. (\d+) passed; (\d+) failed; (\d+) ignored;/;
const STATUS = { ok: 'passed', FAILED: 'failed' };
const status = (word) => STATUS[word] ?? 'ignored';
// Failed beats passed beats ignored when one test is seen in two runs (chaos.sh runs each suite
// twice: once as is, then with --ignored).
const RANK = { failed: 3, passed: 2, ignored: 1 };

/**
 * libtest's human output. In a parallel run every result is one line, `test NAME ... RESULT`. In a
 * single-threaded `--nocapture` run (chaos.sh's second half) the name is printed when the test
 * starts and the result when it ends, with whatever the test printed in between — so a name with
 * no result is held until a line that is only a result arrives. Each binary's section is then
 * checked against its own `test result:` line; anything still unresolved is settled from the
 * `failures:` list, and a disagreement that remains is reported rather than guessed.
 */
export function parseCargoTest(text) {
  const tests = {};
  const problems = [];
  let section = null;

  const settle = () => {
    if (section === null) return;
    const { binary, results, pending, failures, summary } = section;
    if (summary === null) {
      // No summary, so nothing to settle a doubtful result against: doubtful counts as failed.
      for (const entry of results) if (entry[1] === 'unresolved') entry[1] = 'failed';
      if (pending !== null) results.push([pending, 'unfinished']);
      results.push(['<the binary did not finish>', 'failed']);
    } else {
      // A name whose result was glued to its own output, or never printed on a line of its own.
      if (pending !== null) results.push([pending, 'unresolved']);
      // The summary can explain the doubtful names without guessing about failure: with no failed
      // test anywhere (an empty `failures:` list and a `0 failed` summary), every doubtful name
      // passed or was ignored, and the summary's counts say how many of each. A name whose stray
      // text said `ignored` is the ignored one; with no such hint the split is ambiguous and is
      // left to the cross-check below to report. A failure is never read out of this.
      const doubtful = results.filter((entry) => entry[1] === 'unresolved');
      if (failures.size === 0 && summary.failed === 0 && doubtful.length > 0) {
        const settled = { passed: 0, ignored: 0 };
        for (const [, s] of results) if (s in settled) settled[s] += 1;
        const wantIgnored = summary.ignored - settled.ignored;
        const hinted = doubtful.filter((entry) => entry[2]);
        if (wantIgnored > 0 && (hinted.length >= wantIgnored || wantIgnored === doubtful.length)) {
          for (const entry of [...hinted, ...doubtful.filter((e) => !e[2])].slice(0, wantIgnored)) entry[1] = 'ignored';
        }
      }
      for (const entry of results) {
        if (entry[1] === 'unresolved') entry[1] = failures.has(entry[0]) ? 'failed' : 'passed';
      }
      const read = { passed: 0, failed: 0, ignored: 0 };
      for (const [, s] of results) if (s in read) read[s] += 1;
      if (read.passed !== summary.passed || read.failed !== summary.failed || read.ignored !== summary.ignored) {
        problems.push(
          `${binary}: read ${read.passed} passed, ${read.failed} failed, ${read.ignored} ignored; ` +
            `the summary says ${summary.passed} passed, ${summary.failed} failed, ${summary.ignored} ignored`,
        );
      }
    }
    const docs = binary.startsWith('doc-tests ');
    const local = {};
    const addLocal = adder(local);
    for (const [name, s] of results) {
      let id = name.replace(/ - should panic$/, '');
      if (docs) id = id.replace(/ \(line \d+\)/, '');
      addLocal(`${binary} | ${id}`, s === 'unfinished' ? 'failed' : s);
    }
    for (const [id, s] of Object.entries(local)) {
      if (!(id in tests) || RANK[s] > RANK[tests[id]]) tests[id] = s;
    }
    section = null;
  };

  const open = (binary) => {
    settle();
    section = { binary, results: [], pending: null, failures: new Set(), inFailures: false, summary: null };
  };

  for (const raw of text.split('\n')) {
    const line = raw.replace(/\r$/, '');
    let m;
    if ((m = RUNNING.exec(line))) {
      open(m[1]);
      continue;
    }
    if ((m = DOC_TESTS.exec(line))) {
      open(`doc-tests ${m[1]}`);
      continue;
    }
    if (section === null) continue;
    if ((m = SUMMARY.exec(line))) {
      section.summary = { passed: Number(m[1]), failed: Number(m[2]), ignored: Number(m[3]) };
      settle();
      continue;
    }
    if (line === 'failures:') {
      section.inFailures = true;
      section.failures.clear();
      continue;
    }
    if (section.inFailures) {
      const listed = /^ {4}(\S.*)$/.exec(line);
      if (listed) section.failures.add(listed[1]);
      continue;
    }
    const glued = TEST_LINE.test(line) || line.startsWith('test ') ? null : GLUED_TEST_LINE.exec(line) ?? GLUED_TEST_START.exec(line);
    if ((m = TEST_LINE.exec(line) ?? glued)) {
      // A new name while one is held: the held one's result was never on a line of its own.
      if (section.pending !== null) section.results.push([section.pending, 'unresolved']);
      section.pending = null;
      const [, name, rest] = m;
      if (RESULT.test(rest)) section.results.push([name, status(rest.split(',')[0])]);
      else if (glued && !GLUED_TEST_LINE.test(line)) section.results.push([name, 'unresolved', GLUED_IGNORED.test(rest)]);
      else if (GLUED_IGNORED.test(rest)) section.results.push([name, 'ignored']);
      else if (GLUED_RESULT.test(rest)) section.results.push([name, 'unresolved']);
      else section.pending = name;
      continue;
    }
    if (section.pending !== null) {
      if (RESULT.test(line.trim())) {
        section.results.push([section.pending, status(line.trim().split(',')[0])]);
        section.pending = null;
      } else if (GLUED_RESULT.test(line)) {
        section.results.push([section.pending, 'unresolved']);
        section.pending = null;
      }
    }
  }
  settle();
  if (Object.keys(tests).length === 0) problems.push('no test results in the output');
  return { tests, problems };
}

// ── vitest's JSON reporter ────────────────────────────────────────────────────────────────────

const VITEST = { passed: 'passed', failed: 'failed' };

export function parseVitestJson(json, root) {
  const tests = {};
  const add = adder(tests);
  const problems = [];
  for (const file of json.testResults ?? []) {
    const rel = relative(root, file.name);
    const results = file.assertionResults ?? [];
    if (results.length === 0 && file.status === 'failed') add(`${rel} | <the file did not run>`, 'failed');
    for (const a of results) {
      add(`${rel} | ${[...(a.ancestorTitles ?? []), a.title].join(' > ')}`, VITEST[a.status] ?? 'skipped');
    }
  }
  if (Object.keys(tests).length === 0) problems.push('no test results in the report');
  return { tests, problems };
}

// ── Playwright's JSON reporter: tier 1 and the website screenshots ────────────────────────────

/**
 * `flavour` is `tier1` for the BDD suite, whose scenarios are bucketed as scripts/tier1.sh buckets
 * them (pending-fixture / pending-harness / fails-today / failed / passed), or `plain`.
 */
export function parsePlaywrightJson(json, flavour) {
  const tests = {};
  const add = adder(tests);
  const problems = [];
  const walk = (suite, titles) => {
    for (const spec of suite.specs ?? []) {
      for (const test of spec.tests ?? []) {
        const result = test.results?.[test.results.length - 1] ?? {};
        const annotations = [...(test.annotations ?? []), ...(result.annotations ?? [])];
        const tags = annotations.filter((a) => a.type === 'tag').map((a) => a.description);
        let s;
        if (test.status === 'skipped' || result.status === 'skipped') {
          s = flavour === 'tier1' ? (tags.includes('@pending-fixture') ? 'pending-fixture' : 'pending-harness') : 'skipped';
        } else if (result.status !== 'passed') {
          s = 'failed';
        } else if (flavour === 'tier1' && tags.includes('@fails-today')) {
          s = 'fails-today';
        } else {
          s = 'passed';
        }
        const project = test.projectName ? ` [${test.projectName}]` : '';
        add(`${[...titles, spec.title].join(' | ')}${project}`, s);
      }
    }
    for (const child of suite.suites ?? []) walk(child, [...titles, child.title]);
  };
  // The top level is one suite per spec file; tier 1 has one file, so its name says nothing.
  for (const fileSuite of json.suites ?? []) walk(fileSuite, []);
  if ((json.errors ?? []).length > 0) add('<the run reported an error>', 'failed');
  if (Object.keys(tests).length === 0) problems.push('no test results in the report');
  return { tests, problems };
}

// ── the fuzz targets ──────────────────────────────────────────────────────────────────────────

/** `target<TAB>corpus files` per line, as baseline-record.sh writes it. */
export function parseFuzzList(text) {
  const tests = {};
  const corpus = {};
  for (const line of text.split('\n')) {
    const [name, count] = line.trim().split('\t');
    if (!name) continue;
    tests[name] = 'present';
    corpus[name] = Number(count ?? 0);
  }
  const problems = Object.keys(tests).length === 0 ? ['no fuzz targets listed'] : [];
  return { tests, corpus, problems };
}

// ── the comparison ────────────────────────────────────────────────────────────────────────────

function allowMatcher(entry) {
  const id = entry.id ?? '';
  return id.endsWith('*') ? (candidate) => candidate.startsWith(id.slice(0, -1)) : (candidate) => candidate === id;
}

/**
 * baseline and run: [{ suite, tests: { id: status } }]. allowlist: { removed: [{ suite, id, reason }] }.
 * Returns { ok, problems, added, excused, improved, warnings }.
 */
export function compareSuites(baseline, run, allowlist, { only = null, knownFailures = false } = {}) {
  const problems = [];
  const warnings = [];
  const added = [];
  const excused = [];
  const improved = [];
  const entries = (allowlist?.removed ?? []).map((entry) => ({ ...entry, matches: allowMatcher(entry), used: false }));
  const runBySuite = new Map(run.map((s) => [s.suite, s]));

  for (const entry of entries) {
    if (typeof entry.reason !== 'string' || entry.reason.trim() === '') {
      problems.push(`allowlist: ${entry.suite} "${entry.id}" gives no reason`);
    }
    const target = baseline.find((s) => s.suite === entry.suite);
    if (target === undefined || !Object.keys(target.tests).some(entry.matches)) {
      problems.push(`allowlist: ${entry.suite} "${entry.id}" names nothing in the baseline`);
    }
  }
  const allowed = (suiteName, id) => {
    const entry = entries.find((e) => e.suite === suiteName && e.matches(id) && typeof e.reason === 'string' && e.reason.trim() !== '');
    if (entry) entry.used = true;
    return entry;
  };

  for (const base of baseline) {
    if (only !== null && !only.includes(base.suite)) continue;
    const now = runBySuite.get(base.suite);
    if (now === undefined) {
      problems.push(`${base.suite}: the run has no results for this suite`);
      continue;
    }
    let explained = 0;
    for (const [id, was] of Object.entries(base.tests)) {
      const is = now.tests[id];
      if (is === undefined) {
        const entry = allowed(base.suite, id);
        if (entry) {
          explained += 1;
          excused.push({ suite: base.suite, id, reason: entry.reason });
        } else if (PASSING.has(was)) {
          problems.push(`${base.suite}: "${id}" passed in the baseline and is missing from the run`);
        }
        continue;
      }
      if (!PASSING.has(was)) {
        if (PASSING.has(is)) improved.push({ suite: base.suite, id, was, is });
        continue;
      }
      if (PASSING.has(is)) continue;
      if (is === 'failed') {
        problems.push(`${base.suite}: "${id}" passed in the baseline and now fails`);
        continue;
      }
      const entry = allowed(base.suite, id);
      if (entry) excused.push({ suite: base.suite, id, reason: entry.reason });
      else problems.push(`${base.suite}: "${id}" passed in the baseline and is now ${is}`);
    }
    for (const [id, is] of Object.entries(now.tests)) {
      const was = base.tests[id];
      if (was === undefined) added.push({ suite: base.suite, id, status: is });
      if (is !== 'failed' || (was !== undefined && PASSING.has(was))) continue;
      if (knownFailures && was === 'failed') {
        warnings.push(`${base.suite}: "${id}" fails, as it did in the baseline`);
        continue;
      }
      problems.push(`${base.suite}: "${id}" fails${was === undefined ? ' (not in the baseline)' : `, and was ${was} in the baseline`}`);
    }
    const before = Object.keys(base.tests).length;
    const after = Object.keys(now.tests).length;
    if (after < before && before - after > explained) {
      problems.push(
        `${base.suite}: ${after} tests, ${before - after} fewer than the baseline's ${before}, ` +
          `and the allowlist explains ${explained}`,
      );
    }
  }
  for (const entry of entries) {
    if (!entry.used && problems.every((p) => !p.includes(`"${entry.id}" names nothing`))) {
      warnings.push(`allowlist: ${entry.suite} "${entry.id}" excused nothing in this run (still present?)`);
    }
  }
  return { ok: problems.length === 0, problems, warnings, added, excused, improved };
}

// ── the command line ──────────────────────────────────────────────────────────────────────────

function counts(tests) {
  const out = {};
  for (const s of Object.values(tests)) out[s] = (out[s] ?? 0) + 1;
  return Object.fromEntries(Object.entries(out).sort(([a], [b]) => a.localeCompare(b)));
}

function sorted(tests) {
  return Object.fromEntries(Object.entries(tests).sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0)));
}

function readJson(path) {
  return JSON.parse(readFileSync(path, 'utf8'));
}

function normalize(rawDir, outDir, root, suites) {
  mkdirSync(outDir, { recursive: true });
  let failed = false;
  for (const name of suites) {
    let parsed;
    const raw = (file) => join(rawDir, file);
    try {
      if (name === 'rust' || name === 'chaos') parsed = parseCargoTest(readFileSync(raw(`${name}.log`), 'utf8'));
      else if (name === 'vitest') parsed = parseVitestJson(readJson(raw('vitest.json')), root);
      else if (name === 'tier1') parsed = parsePlaywrightJson(readJson(raw('tier1.json')), 'tier1');
      else if (name === 'screenshots') parsed = parsePlaywrightJson(readJson(raw('screenshots.json')), 'plain');
      else if (name === 'fuzz') parsed = parseFuzzList(readFileSync(raw('fuzz.log'), 'utf8'));
      else throw new Error(`unknown suite '${name}'`);
    } catch (error) {
      console.error(`${name}: could not read its output: ${error.message}`);
      failed = true;
      continue;
    }
    for (const problem of parsed.problems) console.error(`${name}: ${problem}`);
    if (parsed.problems.length > 0) failed = true;
    const record = { suite: name, counts: counts(parsed.tests), tests: sorted(parsed.tests) };
    if (parsed.corpus) record.corpus = sorted(parsed.corpus);
    writeFileSync(join(outDir, `${name}.json`), `${JSON.stringify(record, null, 2)}\n`);
  }
  return failed ? 1 : 0;
}

function loadSuites(dir) {
  return SUITES.filter((name) => existsSync(join(dir, `${name}.json`))).map((name) => readJson(join(dir, `${name}.json`)));
}

function compare(baselineDir, runDir, { allow, only, knownFailures }) {
  const baseline = loadSuites(baselineDir);
  if (baseline.length === 0) {
    console.error(`no <suite>.json files in ${baselineDir}`);
    return 2;
  }
  const allowlist = allow ? readJson(allow) : {};
  const result = compareSuites(baseline, loadSuites(runDir), allowlist, { only, knownFailures });
  const shown = baseline.filter((s) => only === null || only.includes(s.suite));
  console.log(`baseline ${baselineDir} against ${runDir}${allow ? `, allowlist ${allow}` : ''}`);
  for (const s of shown) {
    const now = loadSuites(runDir).find((r) => r.suite === s.suite);
    const fmt = (c) => Object.entries(c).map(([k, v]) => `${v} ${k}`).join(', ');
    console.log(`  ${s.suite.padEnd(12)} baseline: ${fmt(counts(s.tests))}`);
    console.log(`  ${''.padEnd(12)} run:      ${now ? fmt(counts(now.tests)) : '(none)'}`);
  }
  if (result.added.length > 0) console.log(`  ${result.added.length} test(s) new since the baseline`);
  for (const i of result.improved) console.log(`  improved: ${i.suite} "${i.id}" ${i.was} → ${i.is}`);
  for (const e of result.excused) console.log(`  excused: ${e.suite} "${e.id}" — ${e.reason}`);
  for (const w of result.warnings) console.log(`  warning: ${w}`);
  for (const p of result.problems) console.log(`  REGRESSION: ${p}`);
  console.log(result.ok ? 'baseline-compare: no regressions' : `baseline-compare: ${result.problems.length} problem(s)`);
  return result.ok ? 0 : 1;
}

function main(argv) {
  const [command, ...rest] = argv;
  const flags = {};
  const positional = [];
  for (let i = 0; i < rest.length; i += 1) {
    const arg = rest[i];
    if (arg === '--root' || arg === '--allow' || arg === '--only') flags[arg.slice(2)] = rest[(i += 1)];
    else if (arg === '--known-failures') flags.knownFailures = true;
    else positional.push(arg);
  }
  if (command === 'normalize' && positional.length >= 2 && flags.root) {
    const [rawDir, outDir, ...suites] = positional;
    return normalize(rawDir, outDir, flags.root, suites.length > 0 ? suites : SUITES);
  }
  if (command === 'compare' && positional.length === 2) {
    return compare(positional[0], positional[1], {
      allow: flags.allow,
      only: flags.only ? flags.only.split(',') : null,
      knownFailures: flags.knownFailures === true,
    });
  }
  console.error(
    'usage: baseline-compare.mjs normalize RAW OUT --root ROOT [SUITE...]\n' +
      '       baseline-compare.mjs compare BASELINE RUN [--allow FILE] [--only a,b] [--known-failures]',
  );
  return 2;
}

if (process.argv[1] && fileURLToPath(import.meta.url) === process.argv[1]) process.exit(main(process.argv.slice(2)));
