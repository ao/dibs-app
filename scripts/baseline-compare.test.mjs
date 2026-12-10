// @vitest-environment node
/**
 * `scripts/baseline-compare.mjs`: the parsers that turn a suite's output into "every test's id and
 * status", and the comparison that fails a run against a recorded baseline.
 *
 * The comparison's rules, each a test below:
 *   - a test that passed in the baseline must be present and passing in the run;
 *   - a baseline test that is missing from the run, or no longer runs (ignored, skipped, pending),
 *     is excused only by an allowlist entry with a reason; a FAILING one never is;
 *   - a suite's test count may drop only by as many tests as the allowlist explains;
 *   - any failing test in the run fails the comparison, baseline or not;
 *   - an allowlist entry without a reason, or naming nothing in the baseline, is itself a failure.
 */
import { spawnSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { afterAll, describe, expect, it } from 'vitest';
import {
  compareSuites,
  parseCargoTest,
  parseFuzzList,
  parsePlaywrightJson,
  parseVitestJson,
} from './baseline-compare.mjs';

const here = dirname(fileURLToPath(import.meta.url));
const cli = join(here, 'baseline-compare.mjs');
const scratch = mkdtempSync(join(tmpdir(), 'baseline-compare-'));
afterAll(() => rmSync(scratch, { recursive: true, force: true }));

const suite = (name, tests) => ({ suite: name, tests });

// ── cargo test ────────────────────────────────────────────────────────────────────────────────

const CARGO = `   Compiling dibs v0.2.1 (/home/builder/work/t/src-tauri)
    Finished \`test\` profile [optimized + debuginfo] target(s) in 1m 02s
     Running unittests src/lib.rs (target/debug/deps/dibs_lib-0123abcd)

running 4 tests
test actions::calc::tests::adds ... ok
test actions::calc::tests::refuses_nan - should panic ... ok
test platform::macos::tests::real_pasteboard ... ignored, needs a Mac
test store::clips::tests::dedupes ... ok

test result: ok. 3 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.52s

     Running tests/architecture.rs (target/debug/deps/architecture-77aa)

running 1 test
test no_objc2_outside_platform ... ok

test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s

   Doc-tests dibs_lib

running 2 tests
test src/actions/calc.rs - actions::calc::evaluate (line 10) ... ok
test src/actions/calc.rs - actions::calc::evaluate (line 22) ... ok

test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.30s
`;

describe('parseCargoTest', () => {
  it('names every test by its binary and path, with its result', () => {
    const { tests, problems } = parseCargoTest(CARGO);
    expect(problems).toEqual([]);
    expect(tests).toEqual({
      'src/lib.rs | actions::calc::tests::adds': 'passed',
      'src/lib.rs | actions::calc::tests::refuses_nan': 'passed',
      'src/lib.rs | platform::macos::tests::real_pasteboard': 'ignored',
      'src/lib.rs | store::clips::tests::dedupes': 'passed',
      'tests/architecture.rs | no_objc2_outside_platform': 'passed',
      // Line numbers move whenever code above them does; the id must not.
      'doc-tests dibs_lib | src/actions/calc.rs - actions::calc::evaluate': 'passed',
      'doc-tests dibs_lib | src/actions/calc.rs - actions::calc::evaluate #2': 'passed',
    });
  });

  it('reads a failure, and checks itself against the summary line', () => {
    const text = `     Running tests/chaos_store.rs (target/debug/deps/chaos_store-1)

running 2 tests
test survives_sigkill ... FAILED
test survives_damage ... ok

failures:

---- survives_sigkill stdout ----
thread 'survives_sigkill' panicked at tests/chaos_store.rs:10:5:
    nested_indented_token

failures:
    survives_sigkill

test result: FAILED. 1 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 3.00s
`;
    const { tests, problems } = parseCargoTest(text);
    expect(problems).toEqual([]);
    expect(tests['tests/chaos_store.rs | survives_sigkill']).toBe('failed');
    expect(tests['tests/chaos_store.rs | survives_damage']).toBe('passed');
  });

  it('follows a single-threaded --nocapture run, where a test prints between its name and its result', () => {
    const text = `     Running tests/chaos_store.rs (target/debug/deps/chaos_store-1)

running 3 tests
test disk_full_is_refused ... [chaos] disk_full: DIBS_CHAOS_SEED=42
wrote 16 MB
ok
test resident_memory_is_bounded ... [chaos] rss 41 MB
FAILED
test quiet_one ... ok

failures:

failures:
    resident_memory_is_bounded

test result: FAILED. 2 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 9.00s
`;
    const { tests, problems } = parseCargoTest(text);
    expect(problems).toEqual([]);
    expect(tests).toEqual({
      'tests/chaos_store.rs | disk_full_is_refused': 'passed',
      'tests/chaos_store.rs | resident_memory_is_bounded': 'failed',
      'tests/chaos_store.rs | quiet_one': 'passed',
    });
  });

  it('resolves a result it could not see from the failures list and the summary', () => {
    // The test's own output did not end in a newline, so "ok" was glued to it.
    const text = `     Running tests/chaos_time.rs (target/debug/deps/chaos_time-1)

running 2 tests
test clock_jumps ... seed 7 ok
test clock_stops ... seed 8 FAILED

failures:
    clock_stops

test result: FAILED. 1 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 1.00s
`;
    const { tests, problems } = parseCargoTest(text);
    expect(problems).toEqual([]);
    expect(tests['tests/chaos_time.rs | clock_jumps']).toBe('passed');
    expect(tests['tests/chaos_time.rs | clock_stops']).toBe('failed');
  });

  it("reads an ignored test whose line another test's output was printed into", () => {
    // The container release gate, 2026-12-07: a parallel test's stderr split libtest's
    // "ignored, <reason>" line, the test was read as passed, and the record failed on the miscount.
    const text = `     Running tests/chaos_files.rs (target/debug/deps/chaos_files-1)

running 2 tests
test a_disk_that_fills ... [chaos] ignored, fills a filesystem: needs DIBS_CHAOS_TINY (set by chaos.sh)random paths
: DIBS_CHAOS_SEED=42
test random_paths_never_panic ... ok

test result: ok. 1 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.01s
`;
    const { tests, problems } = parseCargoTest(text);
    expect(problems).toEqual([]);
    expect(tests['tests/chaos_files.rs | a_disk_that_fills']).toBe('ignored');
    expect(tests['tests/chaos_files.rs | random_paths_never_panic']).toBe('passed');
  });

  it("reads a result whose line another test's output was printed in front of", () => {
    // The container release gate, 2026-12-08: a seed line with no newline, then libtest's whole
    // "test NAME ... ok" line, so the line did not start with "test " and the result was lost.
    const text = `     Running tests/chaos_time.rs (target/debug/deps/chaos_time-1)

running 2 tests
test whether_a_check_is_due ... ok
[chaos] update-clock: DIBS_CHAOS_SEED=7test frecency_stays_between_neutral_and_its_cap ... ok

test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s
`;
    const { tests, problems } = parseCargoTest(text);
    expect(problems).toEqual([]);
    expect(tests['tests/chaos_time.rs | frecency_stays_between_neutral_and_its_cap']).toBe('passed');
  });

  it('says so when what it read disagrees with the summary', () => {
    const text = `     Running tests/a.rs (target/debug/deps/a-1)

running 2 tests
test one ... ok

test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s
`;
    const { problems } = parseCargoTest(text);
    expect(problems.join('\n')).toMatch(/tests\/a\.rs: read 1 passed, 0 failed, 0 ignored; the summary says 2 passed, 0 failed, 0 ignored/);
  });

  it('records a binary that never reached its summary as a failure of its own', () => {
    const text = `     Running tests/a.rs (target/debug/deps/a-1)

running 2 tests
test one ... ok
error: test failed, to rerun pass \`--test a\`

Caused by:
  process didn't exit successfully: \`/x/a-1\` (signal: 9, SIGKILL: kill)
     Running tests/b.rs (target/debug/deps/b-1)

running 1 test
test two ... ok

test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s
`;
    const { tests } = parseCargoTest(text);
    expect(tests['tests/a.rs | one']).toBe('passed');
    expect(tests['tests/a.rs | <the binary did not finish>']).toBe('failed');
    expect(tests['tests/b.rs | two']).toBe('passed');
  });

  it('merges repeated runs of one binary, so chaos.sh\'s ignored half replaces "ignored" with its result', () => {
    const run = (body, summary) => `     Running tests/chaos_store.rs (target/debug/deps/chaos_store-1)

running 2 tests
${body}

test result: ${summary}
`;
    const text =
      run('test fast ... ok\ntest disk_full ... ignored, needs /mnt/tiny', 'ok. 1 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; finished in 1s') +
      run('test disk_full ... ok', 'ok. 1 passed; 0 failed; 0 ignored; 0 measured; 1 filtered out; finished in 1s');
    const { tests, problems } = parseCargoTest(text);
    expect(problems).toEqual([]);
    expect(tests).toEqual({ 'tests/chaos_store.rs | fast': 'passed', 'tests/chaos_store.rs | disk_full': 'passed' });
  });

  // Catches the third shape that failed the 2026-12-10 record run: another test's stderr cut the
  // `ignored, <reason>` text in two, and the name's line ended mid-reason, so no complete result
  // was on it and the section read 7 passed + 0 ignored against a summary of 7 + 1.
  it('reads a result split by another test\'s output in any shape the summary explains', () => {
    const text = `     Running tests/chaos_files.rs (target/debug/deps/chaos_files-1)

running 3 tests
[chaos] deleted mid-browse: DIBS_CHAOS_SEED=1796851126589962441
[chaos] test a_disk_that_fills ... random pathsignored, fills a filesystem: needs DIBS_CHAOS_TINY: DIBS_CHAOS_SEED=
1796851126590241838
test symlink_loops ... ok
test random_paths ... ok

test result: ok. 2 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; finished in 1s
`;
    const { tests, problems } = parseCargoTest(text);
    expect(problems).toEqual([]);
    expect(tests['tests/chaos_files.rs | a_disk_that_fills']).toBe('ignored');
    expect(tests['tests/chaos_files.rs | symlink_loops']).toBe('passed');
  });

  // A parse ambiguity must never turn a failure into a pass: the same split line, but the test
  // is on the `failures:` list and the summary says 1 failed.
  it('still reports a failed test whose result line was split by another test\'s output', () => {
    const text = `     Running tests/a.rs (target/debug/deps/a-1)

running 2 tests
[chaos] test broken ... random pathsFAILED, x: SEED=
test fine ... ok

failures:

failures:
    broken

test result: FAILED. 1 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 1s
`;
    const { tests, problems } = parseCargoTest(text);
    expect(tests['tests/a.rs | broken']).toBe('failed');
    expect(problems).toEqual([]);
    // And with no failures list at all, the summary's failed count cannot be explained: reported.
    const unexplained = text.replace('failures:\n    broken\n', '');
    expect(parseCargoTest(unexplained).problems.length).toBeGreaterThan(0);
  });

  it('reports a split result the summary cannot explain, rather than guessing', () => {
    const text = `     Running tests/a.rs (target/debug/deps/a-1)

running 2 tests
[chaos] test one ... noise: SEED=
[chaos] test two ... noise: SEED=

test result: ok. 0 passed; 0 failed; 2 ignored; 0 measured; 0 filtered out; finished in 1s
`;
    // Both are ignored: the counts explain it exactly, with no hint needed.
    expect(parseCargoTest(text).problems).toEqual([]);
    const ambiguous = text.replace('0 passed; 0 failed; 2 ignored', '1 passed; 0 failed; 1 ignored');
    expect(parseCargoTest(ambiguous).problems.length).toBeGreaterThan(0);
  });

  it('reports a log with no tests at all as a problem', () => {
    expect(parseCargoTest('error[E0425]: cannot find value `x`\n').problems).toEqual(['no test results in the output']);
  });
});

// ── vitest ────────────────────────────────────────────────────────────────────────────────────

describe('parseVitestJson', () => {
  it('names each test by file and title path, relative to the tree', () => {
    const json = {
      testResults: [
        {
          name: '/home/builder/work/t/src/ui/List.test.tsx',
          status: 'passed',
          assertionResults: [
            { ancestorTitles: ['List', 'keyboard'], title: 'moves down', status: 'passed' },
            { ancestorTitles: ['List'], title: 'later', status: 'skipped' },
            { ancestorTitles: ['List'], title: 'someday', status: 'todo' },
            { ancestorTitles: ['List'], title: 'breaks', status: 'failed' },
            { ancestorTitles: [], title: 'same name', status: 'passed' },
            { ancestorTitles: [], title: 'same name', status: 'passed' },
          ],
        },
        { name: '/home/builder/work/t/src/broken.test.ts', status: 'failed', message: 'SyntaxError', assertionResults: [] },
      ],
    };
    expect(parseVitestJson(json, '/home/builder/work/t').tests).toEqual({
      'src/ui/List.test.tsx | List > keyboard > moves down': 'passed',
      'src/ui/List.test.tsx | List > later': 'skipped',
      'src/ui/List.test.tsx | List > someday': 'skipped',
      'src/ui/List.test.tsx | List > breaks': 'failed',
      'src/ui/List.test.tsx | same name': 'passed',
      'src/ui/List.test.tsx | same name #2': 'passed',
      'src/broken.test.ts | <the file did not run>': 'failed',
    });
  });
});

// ── Playwright: tier 1 and the screenshots ────────────────────────────────────────────────────

const pwTest = (status, resultStatus, tags = [], extra = []) => ({
  annotations: [...tags.map((t) => ({ type: 'tag', description: t })), ...extra],
  projectName: '',
  status,
  results: [{ status: resultStatus, annotations: [] }],
});

describe('parsePlaywrightJson', () => {
  const tier1 = {
    suites: [
      {
        title: 'tier1.spec.ts',
        file: 'tier1.spec.ts',
        specs: [],
        suites: [
          {
            title: 'clipboard-search — Searching the whole clip',
            specs: [
              { title: 'one hit [DIBS-066 #1]', tests: [pwTest('expected', 'passed')] },
              { title: 'pixels [DIBS-066 #9]', tests: [pwTest('unexpected', 'failed')] },
              { title: 'later [DIBS-066 #10]', tests: [pwTest('skipped', 'skipped', ['@pending-fixture'])] },
              { title: 'harness [DIBS-066 #11]', tests: [pwTest('skipped', 'skipped', ['@pending-harness'])] },
              { title: 'red on purpose [DIBS-066 #12]', tests: [pwTest('expected', 'passed', ['@fails-today'])] },
            ],
          },
        ],
      },
    ],
    errors: [],
  };

  it("buckets tier 1's scenarios the way scripts/tier1.sh reports them", () => {
    expect(parsePlaywrightJson(tier1, 'tier1').tests).toEqual({
      'clipboard-search — Searching the whole clip | one hit [DIBS-066 #1]': 'passed',
      'clipboard-search — Searching the whole clip | pixels [DIBS-066 #9]': 'failed',
      'clipboard-search — Searching the whole clip | later [DIBS-066 #10]': 'pending-fixture',
      'clipboard-search — Searching the whole clip | harness [DIBS-066 #11]': 'pending-harness',
      'clipboard-search — Searching the whole clip | red on purpose [DIBS-066 #12]': 'fails-today',
    });
  });

  it('names a run that errored before any test as a failure', () => {
    const { tests } = parsePlaywrightJson({ suites: [], errors: [{ message: 'undefined step' }] }, 'tier1');
    expect(tests).toEqual({ '<the run reported an error>': 'failed' });
  });

  it('keeps one entry per project for the screenshots', () => {
    const json = {
      suites: [
        {
          title: 'site.spec.ts',
          specs: [
            {
              title: 'hub',
              tests: [
                { ...pwTest('expected', 'passed'), projectName: 'light' },
                { ...pwTest('unexpected', 'failed'), projectName: 'dark' },
              ],
            },
          ],
        },
      ],
      errors: [],
    };
    expect(parsePlaywrightJson(json, 'plain').tests).toEqual({ 'hub [light]': 'passed', 'hub [dark]': 'failed' });
  });
});

describe('parseFuzzList', () => {
  it('lists each target as present, with its corpus size beside it', () => {
    expect(parseFuzzList('calc\t120\nsearch\t0\n\n')).toEqual({
      tests: { calc: 'present', search: 'present' },
      corpus: { calc: 120, search: 0 },
      problems: [],
    });
  });
});

// ── the comparison ────────────────────────────────────────────────────────────────────────────

describe('compareSuites', () => {
  const base = [suite('rust', { a: 'passed', b: 'passed', c: 'ignored' }), suite('tier1', { s1: 'passed', s2: 'fails-today' })];

  it('passes an identical run, and one that only adds tests', () => {
    expect(compareSuites(base, base, {}).ok).toBe(true);
    const more = [suite('rust', { a: 'passed', b: 'passed', c: 'ignored', d: 'passed' }), base[1]];
    const result = compareSuites(base, more, {});
    expect(result.ok).toBe(true);
    expect(result.added).toEqual([{ suite: 'rust', id: 'd', status: 'passed' }]);
  });

  it('fails when a test that passed is missing, and an allowlist entry with a reason excuses it', () => {
    const run = [suite('rust', { a: 'passed', c: 'ignored', b2: 'passed' }), base[1]];
    const bare = compareSuites(base, run, {});
    expect(bare.ok).toBe(false);
    expect(bare.problems.join('\n')).toMatch(/rust: "b" passed in the baseline and is missing/);
    const allowed = compareSuites(base, run, { removed: [{ suite: 'rust', id: 'b', reason: 'renamed to b2' }] });
    expect(allowed.problems).toEqual([]);
    expect(allowed.ok).toBe(true);
  });

  it('never excuses a test that now fails', () => {
    const run = [suite('rust', { a: 'passed', b: 'failed', c: 'ignored' }), base[1]];
    const result = compareSuites(base, run, { removed: [{ suite: 'rust', id: 'b', reason: 'flaky' }] });
    expect(result.ok).toBe(false);
    expect(result.problems.join('\n')).toMatch(/rust: "b" passed in the baseline and now fails/);
  });

  it('treats a passing test that stopped running as lost, unless the allowlist says why', () => {
    const run = [suite('rust', { a: 'passed', b: 'ignored', c: 'ignored' }), base[1]];
    expect(compareSuites(base, run, {}).problems.join('\n')).toMatch(/"b" passed in the baseline and is now ignored/);
    expect(compareSuites(base, run, { removed: [{ suite: 'rust', id: 'b', reason: 'Mac-only now; the Mac lane runs it' }] }).ok).toBe(true);
  });

  it('fails a lost BDD scenario', () => {
    const run = [base[0], suite('tier1', { s2: 'fails-today' })];
    expect(compareSuites(base, run, {}).problems.join('\n')).toMatch(/tier1: "s1" passed in the baseline and is missing/);
  });

  it('lets a count drop only as far as the allowlist explains', () => {
    // `c` was never passing, so losing it trips only the count rule.
    const run = [suite('rust', { a: 'passed', b: 'passed' }), base[1]];
    const bare = compareSuites(base, run, {});
    expect(bare.ok).toBe(false);
    expect(bare.problems.join('\n')).toMatch(/rust: 2 tests, 1 fewer than the baseline's 3, and the allowlist explains 0/);
    expect(compareSuites(base, run, { removed: [{ suite: 'rust', id: 'c', reason: 'deleted with the feature' }] }).ok).toBe(true);
  });

  it('fails on any failing test in the run, including ones the baseline never had', () => {
    const run = [suite('rust', { a: 'passed', b: 'passed', c: 'ignored', new_one: 'failed' }), base[1]];
    expect(compareSuites(base, run, {}).problems.join('\n')).toMatch(/rust: "new_one" fails/);
  });

  it('can let a failure the baseline already had through, when asked', () => {
    const b = [suite('tier1', { s1: 'failed' })];
    expect(compareSuites(b, b, {}).ok).toBe(false);
    expect(compareSuites(b, b, {}, { knownFailures: true }).ok).toBe(true);
  });

  it('fails when the run has no results for a suite the baseline has', () => {
    const result = compareSuites(base, [base[0]], {});
    expect(result.ok).toBe(false);
    expect(result.problems.join('\n')).toMatch(/tier1: the run has no results/);
  });

  it('refuses an allowlist entry without a reason, or naming nothing in the baseline', () => {
    const noReason = compareSuites(base, base, { removed: [{ suite: 'rust', id: 'a', reason: ' ' }] });
    expect(noReason.problems.join('\n')).toMatch(/allowlist: rust "a" gives no reason/);
    const nothing = compareSuites(base, base, { removed: [{ suite: 'rust', id: 'zz', reason: 'typo' }] });
    expect(nothing.problems.join('\n')).toMatch(/allowlist: rust "zz" names nothing in the baseline/);
  });

  it('matches a trailing * as a prefix, for a file or module removed whole', () => {
    const b = [suite('vitest', { 'src/old.test.ts | x': 'passed', 'src/old.test.ts | y': 'passed', 'src/keep.test.ts | z': 'passed' })];
    const run = [suite('vitest', { 'src/keep.test.ts | z': 'passed' })];
    expect(compareSuites(b, run, {}).ok).toBe(false);
    expect(compareSuites(b, run, { removed: [{ suite: 'vitest', id: 'src/old.test.ts | *', reason: 'the feature is gone' }] }).ok).toBe(true);
  });
});

// ── the command line ──────────────────────────────────────────────────────────────────────────

function node(args) {
  return spawnSync(process.execPath, [cli, ...args], { encoding: 'utf8' });
}

describe('the command line', () => {
  it('normalises a raw record, then compares two of them, exiting 1 on a regression', () => {
    const raw = join(scratch, 'raw');
    mkdirSync(raw, { recursive: true });
    writeFileSync(join(raw, 'rust.log'), CARGO);
    writeFileSync(join(raw, 'fuzz.log'), 'calc\t3\n');
    const baseline = join(scratch, 'baseline');
    const normalised = node(['normalize', raw, baseline, '--root', '/home/builder/work/t', 'rust', 'fuzz']);
    expect(normalised.stderr).toBe('');
    expect(normalised.status).toBe(0);
    const rust = JSON.parse(readFileSync(join(baseline, 'rust.json'), 'utf8'));
    expect(rust.counts).toEqual({ ignored: 1, passed: 6 });
    expect(Object.keys(rust.tests)).toEqual([...Object.keys(rust.tests)].sort());

    expect(node(['compare', baseline, baseline]).status).toBe(0);

    const run = join(scratch, 'run');
    mkdirSync(run, { recursive: true });
    writeFileSync(join(run, 'fuzz.json'), readFileSync(join(baseline, 'fuzz.json')));
    const lost = { ...rust, tests: { ...rust.tests } };
    delete lost.tests['tests/architecture.rs | no_objc2_outside_platform'];
    writeFileSync(join(run, 'rust.json'), JSON.stringify(lost));
    const compared = node(['compare', baseline, run]);
    expect(compared.status).toBe(1);
    expect(compared.stdout).toMatch(/no_objc2_outside_platform" passed in the baseline and is missing/);

    const allow = join(scratch, 'allow.json');
    writeFileSync(
      allow,
      JSON.stringify({ removed: [{ suite: 'rust', id: 'tests/architecture.rs | no_objc2_outside_platform', reason: 'merged' }] }),
    );
    expect(node(['compare', baseline, run, '--allow', allow]).status).toBe(0);
  });

  it('exits 1 from normalize when a suite printed nothing it could read', () => {
    const raw = join(scratch, 'raw-empty');
    mkdirSync(raw, { recursive: true });
    writeFileSync(join(raw, 'rust.log'), 'error: could not compile `dibs`\n');
    const result = node(['normalize', raw, join(scratch, 'out-empty'), '--root', '/', 'rust']);
    expect(result.status).toBe(1);
    expect(result.stderr).toMatch(/rust: no test results in the output/);
  });
});
