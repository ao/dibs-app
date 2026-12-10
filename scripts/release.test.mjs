// @vitest-environment node
/**
 * `scripts/release.sh`'s refusals that come before any key is read: it must not build a commit the
 * release gate has not passed, and must not start while a copy of Dibs runs (its smoke launch
 * would make the running copy hand over to the new build).
 *
 * Each case runs the real script in a scratch git repository holding the files it reads first, with
 * HOME pointed at a scratch folder: even if a refusal failed to fire, the script would stop at the
 * missing updater key and never reach the owner's keychain. macOS only, as release.sh is.
 */
import { spawn, spawnSync } from 'node:child_process';
import { copyFileSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { afterAll, beforeAll, describe, expect, it, vi } from 'vitest';

vi.setConfig({ testTimeout: 30_000 });
const onMac = process.platform === 'darwin';
const repo = join(dirname(fileURLToPath(import.meta.url)), '..');
const scratch = mkdtempSync(join(tmpdir(), 'release-refusals-'));
const tree = join(scratch, 'tree');
const home = join(scratch, 'home');
afterAll(() => rmSync(scratch, { recursive: true, force: true }));

const FILES = [
  'scripts/release.sh',
  'scripts/lib/release-checks.sh',
  'scripts/lib/smoke-launch.sh',
  'scripts/lib/release-manifest.mjs',
  'src-tauri/Cargo.toml',
  'src-tauri/tauri.conf.json',
  'src-tauri/tauri.release.conf.json',
  'package.json',
  '.gitignore',
];
const git = (...args) => {
  const r = spawnSync('git', args, { cwd: tree, encoding: 'utf8' });
  if (r.status !== 0) throw new Error(`git ${args.join(' ')}: ${r.stderr}`);
  return r.stdout.trim();
};
let version = '';

beforeAll(() => {
  if (!onMac) return;
  for (const file of FILES) {
    mkdirSync(dirname(join(tree, file)), { recursive: true });
    copyFileSync(join(repo, file), join(tree, file));
  }
  mkdirSync(join(tree, 'node_modules'));
  mkdirSync(home);
  git('init', '-q');
  git('add', '-A');
  git('-c', 'user.name=t', '-c', 'user.email=t@t', 'commit', '-q', '-m', 'scratch');
  version = /^version = "([^"]+)"/m.exec(spawnSync('cat', [join(tree, 'src-tauri/Cargo.toml')], { encoding: 'utf8' }).stdout)[1];
});

function release() {
  return spawnSync('bash', [join(tree, 'scripts/release.sh')], {
    cwd: tree,
    encoding: 'utf8',
    env: { ...process.env, HOME: home, PATH: `/opt/homebrew/opt/rustup/bin:${process.env.PATH}` },
  });
}
function stamp(fields) {
  const out = join(tree, 'release', `v${version}`);
  mkdirSync(out, { recursive: true });
  writeFileSync(join(out, 'GATE-PASSED'), Object.entries(fields).map(([k, v]) => `${k}=${v}\n`).join(''));
}

describe.skipIf(!onMac)('release.sh refuses before it reads a key', () => {
  it('without a release gate stamp', () => {
    const result = release();
    expect(result.status).toBe(1);
    expect(result.stderr).toMatch(/no release gate stamp at .*GATE-PASSED/);
  });

  it('with a stamp another commit earned', () => {
    stamp({ commit: '0'.repeat(40), version, steps: 'all', passed_at: 'then' });
    const result = release();
    expect(result.status).toBe(1);
    expect(result.stderr).toMatch(/the release gate passed commit 0{40}, not HEAD/);
  });

  it("with this commit's stamp for another version", () => {
    stamp({ commit: git('rev-parse', 'HEAD'), version: '0.0.1', steps: 'all', passed_at: 'then' });
    expect(release().stderr).toMatch(/is for another version/);
  });

  it('with a stamp from a weakened gate run, or one that does not say', () => {
    const head = git('rev-parse', 'HEAD');
    stamp({ commit: head, version, fuzz_seconds: 1, mac_min: 40, steps: 'all', passed_at: 'then' });
    expect(release().stderr).toMatch(/gate ran with DIBS_GATE_FUZZ_SECONDS=1/);
    stamp({ commit: head, version, fuzz_seconds: 300, mac_min: 0, steps: 'all', passed_at: 'then' });
    expect(release().stderr).toMatch(/gate ran with DIBS_GATE_MAC_MIN=0/);
    stamp({ commit: head, version, steps: 'all', passed_at: 'then' });
    expect(release().stderr).toMatch(/does not say how long the gate fuzzed/);
  });

  // Under its executable name, `Dibs` (0.5.0's is the same, so a running 0.5.0 is refused too).
  // The regression this catches is a guard that did not see a running copy: the smoke launch would
  // ask it to hand over to a build in a scratch folder.
  for (const name of ['Dibs']) {
    it(`with this commit's stamp, while a copy of Dibs runs under its executable name, ${name}`, async () => {
      stamp({ commit: git('rev-parse', 'HEAD'), version, fuzz_seconds: 300, mac_min: 40, steps: 'all', passed_at: 'then' });
      // A process with that name, standing in for one (the owner's own may be running as well).
      const fake = join(scratch, `bin-${name}`, name);
      mkdirSync(dirname(fake), { recursive: true });
      copyFileSync('/bin/sleep', fake);
      const running = spawn(fake, ['30'], { stdio: 'ignore' });
      try {
        await vi.waitFor(() => expect(spawnSync('pgrep', ['-x', name]).status).toBe(0));
        const result = release();
        expect(result.status).toBe(1);
        expect(result.stdout).toMatch(/Release gate: passed at this commit/);
        expect(result.stderr).toMatch(/Dibs is running \(pid \d+\)/);
      } finally {
        running.kill('SIGKILL');
      }
    });
  }
});
