// @vitest-environment node
/**
 * `scripts/fuzz-gate.sh`: the release gate's fuzz pass fails on a finding, and on a target that
 * never fuzzed at all — `src-tauri/fuzz/run.sh` waits on its fuzzers with `wait || true`, so a
 * fuzzer that died at its first input would otherwise pass the gate by finding nothing.
 *
 * `run.sh` is replaced (DIBS_FUZZ_RUN) by a stand-in that writes what libFuzzer would: a status
 * line per target in logs/<t>.log, and a crash file when asked. HOME and DIBS_FUZZ_HOME are
 * scratch folders, so nothing of the builder's real corpus is touched.
 */
import { spawnSync } from 'node:child_process';
import { chmodSync, copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { afterAll, describe, expect, it } from 'vitest';

const script = join(dirname(fileURLToPath(import.meta.url)), 'fuzz-gate.sh');
const scratch = mkdtempSync(join(tmpdir(), 'fuzz-gate-'));
afterAll(() => rmSync(scratch, { recursive: true, force: true }));

let n = 0;
/**
 * Run fuzz-gate.sh with a stand-in run.sh. `behaviour` maps a target to 'fuzz' | 'silent' | 'crash'.
 * `at` reuses a case's HOME, and `tree` names the tree, for the tests of where the gate builds: the
 * script is copied into the tree, because it names its home after the tree it is in.
 */
function gate(behaviour, { at = join(scratch, `case-${n++}`), tree: treeName = 'tree' } = {}) {
  const root = at;
  const tree = join(root, treeName);
  mkdirSync(join(tree, 'scripts'), { recursive: true });
  copyFileSync(script, join(tree, 'scripts', 'fuzz-gate.sh'));
  mkdirSync(join(root, 'home'), { recursive: true });
  const fake = join(root, 'run.sh');
  const cases = Object.entries(behaviour)
    .map(([t, b]) => `    ${t}) b=${b} ;;`)
    .join('\n');
  writeFileSync(
    fake,
    `#!/usr/bin/env bash
# fuzz SECONDS FORKS TARGET... — as run.sh's fuzz mode, writing into DIBS_FUZZ_HOME
shift 3
# Where this run builds: cargo's CARGO_TARGET_DIR is $DIBS_FUZZ_HOME/target.
echo "$DIBS_FUZZ_HOME" >> "$HOME/homes.txt"
for t in "$@"; do
  mkdir -p "$DIBS_FUZZ_HOME/logs" "$DIBS_FUZZ_HOME/artifacts/$t" "$DIBS_FUZZ_HOME/corpus/$t"
  case "$t" in
${cases}
  esac
  case "$b" in
    fuzz) echo "#1234: cov: 10 ft: 20 corp: 3 exec/s: 400 oom/timeout/crash: 0/0/0 time: 3s" > "$DIBS_FUZZ_HOME/logs/$t.log"
          echo new > "$DIBS_FUZZ_HOME/corpus/$t/input-from-this-pass" ;;
    silent) echo "INFO: Seed: 1" > "$DIBS_FUZZ_HOME/logs/$t.log" ;;
    crash) echo "#9: cov: 1 ft: 1 corp: 1 exec/s: 9 oom/timeout/crash: 0/0/1 time: 1s" > "$DIBS_FUZZ_HOME/logs/$t.log"
           echo boom > "$DIBS_FUZZ_HOME/artifacts/$t/crash-abc" ;;
  esac
done
`,
  );
  chmodSync(fake, 0o755);
  const shared = join(root, 'shared');
  const result = spawnSync('bash', [join(tree, 'scripts', 'fuzz-gate.sh'), '3', ...Object.keys(behaviour)], {
    cwd: tree,
    encoding: 'utf8',
    env: { ...process.env, HOME: join(root, 'home'), DIBS_FUZZ_HOME: shared, DIBS_FUZZ_RUN: fake, DIBS_FUZZ_FINDINGS: join(tree, 'tmp-fuzz-gate') },
  });
  return { ...result, tree, shared, homes: () => readFileSync(join(root, 'home', 'homes.txt'), 'utf8').trim().split('\n') };
}

describe('fuzz-gate.sh', () => {
  it('passes when every target fuzzed and found nothing, and keeps what the pass added to the corpus', () => {
    const result = gate({ calc: 'fuzz', urls: 'fuzz' });
    expect(result.stderr).toBe('');
    expect(result.status).toBe(0);
    expect(result.stdout).toMatch(/nothing found in 2 target/);
    expect(existsSync(join(result.shared, 'corpus', 'calc', 'input-from-this-pass'))).toBe(true);
  });

  it('fails on a finding, and leaves it in tmp-fuzz-gate/ for the gate to pull', () => {
    const result = gate({ calc: 'fuzz', urls: 'crash' });
    expect(result.status).toBe(1);
    expect(result.stderr).toMatch(/FOUND 1 input/);
    expect(readdirSync(join(result.tree, 'tmp-fuzz-gate', 'urls'))).toEqual(['crash-abc']);
  });

  it('fails a target that never fuzzed, though it found nothing', () => {
    const result = gate({ calc: 'fuzz', urls: 'silent' });
    expect(result.status).toBe(1);
    expect(result.stderr).toMatch(/urls did not fuzz/);
  });

  // One home per tree, at a fixed path. A gate killed before its trap leaves its home behind —
  // corpus copies, and libFuzzer's fork-mode job directories under tmp/, 1.6 GB each — and with a
  // new `mktemp -d` home every run, that stayed beside the next run's until target-budget.sh
  // prune's 12 hours were up. Not a build cache: the home's path never made a gate rebuild (cargo
  // keeps what it reads under OUT_DIR relative to the target directory; measured 2026-10-29, two
  // mktemp-homed gates in a row compiled nothing).
  it('clears the home a killed gate left in its tree, rather than leaving it beside a new one', () => {
    const at = join(scratch, `case-${n++}`);
    const left = join(at, 'home', 'dibs-fuzz-gate.tree', 'tmp', '4242', 'job');
    mkdirSync(left, { recursive: true });
    writeFileSync(join(left, 'input'), 'a killed gate\'s job');
    const result = gate({ calc: 'fuzz' }, { at });
    expect(result.status).toBe(0);
    expect(existsSync(left)).toBe(false);
    expect(readdirSync(join(at, 'home')).filter((f) => f.startsWith('dibs-fuzz-gate.') && !f.endsWith('.lock'))).toEqual([]);
  });

  it('runs in the same home every time in a tree, and leaves none behind', () => {
    const at = join(scratch, `case-${n++}`);
    const first = gate({ calc: 'fuzz' }, { at });
    const second = gate({ calc: 'fuzz' }, { at });
    expect([first.status, second.status]).toEqual([0, 0]);
    const [one, two] = second.homes();
    expect(two).toBe(one);
    expect(existsSync(one)).toBe(false);
  });

  it('gives each tree a home of its own', () => {
    const at = join(scratch, `case-${n++}`);
    gate({ calc: 'fuzz' }, { at, tree: 'tree-a' });
    const b = gate({ calc: 'fuzz' }, { at, tree: 'tree-b' });
    const [a, bHome] = b.homes();
    expect(bHome).not.toBe(a);
  });

  it('starts every run with no findings, though the last run in the tree found one', () => {
    const at = join(scratch, `case-${n++}`);
    expect(gate({ calc: 'crash' }, { at }).status).toBe(1);
    const again = gate({ calc: 'fuzz' }, { at });
    expect(again.stderr).toBe('');
    expect(again.status).toBe(0);
    expect(again.stdout).toMatch(/nothing found in 1 target/);
  });

  it('passes, saying so, when no target is touched', () => {
    const result = spawnSync('bash', [script, '3'], { encoding: 'utf8' });
    expect(result.status).toBe(0);
    expect(result.stdout).toMatch(/no targets touched/);
  });
});
