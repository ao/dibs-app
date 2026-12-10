// @vitest-environment node
/**
 * The two command-line scripts run as commands from any directory, including one whose name a
 * URL has to escape.
 *
 * Both used to decide "am I the program being run?" with
 * `import.meta.url === \`file://${process.argv[1]}\``. A URL percent-encodes a space (and any
 * non-ASCII character) and a path does not, so from `~/My Projects/dibs` the comparison was
 * false, the script did nothing at all and exited 0 — and release.sh would have read "exit 0" from
 * the signature check as "the signature is good". The independent verifier found it with a
 * directory named `with space`. These tests run each script from a copy in such a directory.
 */
import { spawnSync } from 'node:child_process';
import { copyFileSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { afterAll, describe, expect, it } from 'vitest';

const here = dirname(fileURLToPath(import.meta.url));
const root = join(here, '..', '..');
const scratch = mkdtempSync(join(tmpdir(), 'dibs-entry-'));
const spaced = join(scratch, 'with space é');
mkdirSync(spaced);
for (const name of ['minisign-verify.mjs', 'release-manifest.mjs']) {
  copyFileSync(join(here, name), join(spaced, name));
}

afterAll(() => rmSync(scratch, { recursive: true, force: true }));

const node = (script, ...args) => spawnSync(process.execPath, [join(spaced, script), ...args], { encoding: 'utf8' });

describe('from a directory with a space and an accent in its name', () => {
  it('the signature check still refuses a junk signature, with exit 1', () => {
    const junk = join(scratch, 'junk.sig');
    writeFileSync(junk, Buffer.from('untrusted comment: nothing\nAAAA\n').toString('base64'));
    const run = node('minisign-verify.mjs', join(here, 'fixtures', 'trusted.pub'), join(here, 'fixtures', 'payload.txt'), junk);
    expect(run.status).toBe(1);
    expect(run.stderr).toMatch(/signature REJECTED/);
  });

  it('the signature check still accepts a good one, so the test above is not a script that always fails', () => {
    const fixtures = join(here, 'fixtures');
    const run = node('minisign-verify.mjs', join(fixtures, 'trusted.pub'), join(fixtures, 'payload.txt'), join(fixtures, 'payload.txt.sig'));
    expect(run.status).toBe(0);
    expect(run.stdout).toMatch(/signature ok/);
  });

  it('the release manifest still answers', () => {
    const run = node('release-manifest.mjs', 'base', join(root, 'src-tauri', 'tauri.conf.json'));
    expect(run.status).toBe(0);
    expect(run.stdout.trim()).toBe(JSON.parse(readFileSync(join(root, 'src-tauri', 'tauri.conf.json'), 'utf8')).plugins.updater.endpoints[0].replace('/releases/latest/download/latest.json', ''));
  });
});
