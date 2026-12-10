// @vitest-environment node
/**
 * `release-checks.sh`'s `check_app`, the gate every artefact `release.sh` publishes goes through:
 * the `.app` the build produced, the copy inside the updater tarball, the copy inside the zip
 * and the copy on the disk image.
 *
 * Each test is a release that must not go out, built for real: a C program compiled for one or
 * two architectures, wrapped in a bundle and signed (or not) with `codesign`. The one the brief
 * was written around is the ad-hoc signature — what `tauri build` produces when the signing
 * identity is missing — because it installs and runs and has silently lost paste-back, since
 * macOS grants Accessibility per signature.
 *
 * What these cannot cover is a *passing* bundle, which needs the release identity and so this
 * Mac's login keychain. Set `DIBS_RELEASE_CHECKS_IDENTITY` and `DIBS_RELEASE_CHECKS_SHA1` to
 * run that one too; nothing else here touches a keychain.
 *
 * macOS only: `codesign`, `lipo` and `PlistBuddy` are the things under test.
 */
import { spawnSync } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { afterAll, describe, expect, it, vi } from 'vitest';
import { makeApp as makeAppIn } from './fake-app.mjs';

const here = dirname(fileURLToPath(import.meta.url));
const checks = join(here, 'release-checks.sh');
const onMac = process.platform === 'darwin';
const scratch = onMac ? mkdtempSync(join(tmpdir(), 'dibs-release-checks-')) : '';
const makeApp = (options) => makeAppIn(scratch, options);

afterAll(() => {
  if (scratch) rmSync(scratch, { recursive: true, force: true });
});

// Each test compiles with cc and signs with codesign; under heavy load that outlasts vitest's
// 5 s default. 30 s is generous and still ends a hang.
vi.setConfig({ testTimeout: 30_000 });

/** A `NAME="value"` constant of release.sh's, read rather than copied, so the two cannot drift. */
const releaseConstant = (name) =>
  new RegExp(`^${name}="([^"]+)"$`, 'm').exec(readFileSync(join(here, '..', 'release.sh'), 'utf8'))?.[1];
/** The bundle id, tauri.conf.json's, which release.sh reads too. */
const BUNDLE_ID = JSON.parse(readFileSync(join(here, '..', '..', 'src-tauri', 'tauri.conf.json'), 'utf8')).identifier;

/** `check_app` exactly as release.sh calls it. */
function checkApp(app, { identity = releaseConstant('IDENTITY'), sha1 = releaseConstant('SIGNER_SHA1'), archs = ['x86_64', 'arm64'] } = {}) {
  const result = spawnSync(
    'bash',
    ['-c', 'set -euo pipefail; source "$0"; check_app "$@"', checks, app, identity, sha1, BUNDLE_ID, '0.2.0', ...archs],
    { encoding: 'utf8' },
  );
  return { status: result.status, out: result.stdout, err: result.stderr };
}

describe.skipIf(!onMac)('the release gate refuses', () => {
  it('a binary that is not universal, naming the architecture an Intel Mac would miss', () => {
    const verdict = checkApp(makeApp({ archs: ['arm64'] }));
    expect(verdict.status).toBe(1);
    expect(verdict.err).toMatch(/x86_64/);
  });

  it('a bundle whose version is not the one being released', () => {
    // The updater compares latest.json's version with the running one. A tarball holding the
    // *previous* version would install, relaunch, and offer itself again forever.
    const verdict = checkApp(makeApp({ archs: ['x86_64', 'arm64'], version: '0.1.0' }));
    expect(verdict.status).toBe(1);
    expect(verdict.err).toMatch(/0\.1\.0.*0\.2\.0|0\.2\.0.*0\.1\.0/);
  });

  it('a bundle that is not com.ataiva.dibs', () => {
    const verdict = checkApp(makeApp({ archs: ['x86_64', 'arm64'], identifier: 'com.example.other' }));
    expect(verdict.status).toBe(1);
    expect(verdict.err).toMatch(/com\.example\.other/);
  });

  it('an unsigned bundle', () => {
    const verdict = checkApp(makeApp({ archs: ['x86_64', 'arm64'], sign: 'none' }));
    expect(verdict.status).toBe(1);
    expect(verdict.err).toMatch(/signature/i);
  });

  it('a bundle changed after it was signed', () => {
    const app = makeApp({ archs: ['x86_64', 'arm64'] });
    writeFileSync(join(app, 'Contents', 'Resources', 'note.txt'), 'edited after signing\n');
    const verdict = checkApp(app);
    expect(verdict.status).toBe(1);
    expect(verdict.err).toMatch(/does not verify/);
  });

  it('an ad-hoc signature — what tauri build makes without the identity — however valid it is', () => {
    // The case the brief was written around. `codesign --verify` *accepts* an ad-hoc signature,
    // so the verify step alone would wave this through.
    const app = makeApp({ archs: ['x86_64', 'arm64'] });
    expect(spawnSync('codesign', ['--verify', '--deep', '--strict', app]).status).toBe(0);
    const verdict = checkApp(app);
    expect(verdict.status).toBe(1);
    expect(verdict.err).toMatch(/ad-hoc/);
    expect(verdict.err).toMatch(/Accessibility/);
  });
});

const identity = process.env.DIBS_RELEASE_CHECKS_IDENTITY;
const sha1 = process.env.DIBS_RELEASE_CHECKS_SHA1;

describe.skipIf(!onMac || !identity || !sha1)('the release gate, with the real identity', () => {
  it('passes a universal bundle of the right version signed by the release certificate', () => {
    const app = makeApp({ archs: ['x86_64', 'arm64'], sign: identity });
    const verdict = checkApp(app, { identity, sha1 });
    expect(verdict.err).toBe('');
    expect(verdict.status).toBe(0);
    expect(verdict.out).toMatch(/certificate leaf/);
  });

  it('refuses a bundle signed by a certificate with the right name and the wrong key', () => {
    // A recreated "Dibs Signing" on a new Mac signs happily and costs every user their grant —
    // and the in-app updater refuses it (`check_signer`), so nobody could even install it.
    const app = makeApp({ archs: ['x86_64', 'arm64'], sign: identity });
    const verdict = checkApp(app, { identity, sha1: '0'.repeat(40) });
    expect(verdict.status).toBe(1);
    expect(verdict.err).toMatch(/certificate/);
  });
});
