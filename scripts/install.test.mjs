// @vitest-environment node
/**
 * `scripts/install.sh`, run for real against a release on disk (`DIBS_BASE=file://…`).
 *
 * The property under test is the one its header puts in capitals: **nothing is touched until
 * the download has been verified.** Each refusal below is a release that must not be installed,
 * and each test asserts two things — that the script said why, and that the install directory
 * was never created. The second is the one that matters: a script piped into `bash` that
 * half-installs before noticing a bad checksum has already moved the user's working copy to
 * the Trash.
 *
 * Every run sets `DIBS_INSTALL_DIR` to a scratch directory and `DIBS_NO_LAUNCH=1`, so no run
 * can reach `/Applications`, quit a running copy of the app (the script only quits a copy running
 * from the path it is about to replace) or open anything. The runs with stand-ins for the macOS
 * tools (below) may lift `DIBS_NO_LAUNCH`, because their quit and open only write down what they
 * were asked. A passing install with the real tools needs the release identity and runs only with
 * `DIBS_INSTALL_TEST_IDENTITY` set.
 *
 * The apps are `Dibs.app` (`fake-app.mjs`'s default) and the zips `Dibs.zip`, exactly as a
 * release publishes them, so every download, check, unpack and move uses the shipped names.
 *
 * macOS only, with the real tools: the script refuses to run anywhere else, which is the first
 * thing it checks. The blocks marked "Not macOS-only" pull a function out by name, or stand in
 * for the tools, and run everywhere.
 */
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { chmodSync, existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { afterAll, describe, expect, it, vi } from 'vitest';

// Every test here spawns cc, codesign, ditto, curl and osascript. At a load average of ~25 one
// took longer than vitest's 5 s default and failed for that alone; 30 s is generous and still
// ends a hang.
vi.setConfig({ testTimeout: 30_000 });
import { makeApp, run } from './lib/fake-app.mjs';
import { ASSETS, renderInstaller } from './lib/release-manifest.mjs';

const here = dirname(fileURLToPath(import.meta.url));
const installer = join(here, 'install.sh');
const onMac = process.platform === 'darwin';
const scratch = onMac ? mkdtempSync(join(tmpdir(), 'dibs-install-test-')) : '';

afterAll(() => {
  if (scratch) rmSync(scratch, { recursive: true, force: true });
});

const sha256 = (path) => createHash('sha256').update(readFileSync(path)).digest('hex');

let releases = 0;
/**
 * A release laid out the way GitHub serves one: `<base>/releases/latest/download/<asset>`, or under
 * `<base>/releases/download/<tag>/` for a release asked for by version, with its zip named as that
 * release named it.
 */
function makeRelease({ app, sums, tag = null, zipName = ZIP }) {
  const base = join(scratch, `release-${releases++}`);
  const download = tag === null ? join(base, 'releases', 'latest', 'download') : join(base, 'releases', 'download', tag);
  mkdirSync(download, { recursive: true });
  const zip = join(download, zipName);
  if (app) run('ditto', ['-c', '-k', '--keepParent', app, zip]);
  if (sums !== undefined) writeFileSync(join(download, 'SHA256SUMS'), sums(zip));
  return base;
}

function install(base, { dest = join(base, 'Applications'), script = installer, env = {} } = {}) {
  const result = spawnSync('bash', [script], {
    encoding: 'utf8',
    env: { ...process.env, DIBS_BASE: `file://${base}`, DIBS_INSTALL_DIR: dest, DIBS_NO_LAUNCH: '1', DIBS_VERSION: '', ...env },
  });
  return { status: result.status, out: result.stdout, err: result.stderr, dest };
}

/** The bundle Tauri builds, and the asset it is published in. */
const APP = 'Dibs.app';
const ZIP = 'Dibs.zip';

/** The bundle id, tauri.conf.json's, which every download must carry. */
const NEW_ID = JSON.parse(readFileSync(join(here, '..', 'src-tauri', 'tauri.conf.json'), 'utf8')).identifier;
/**
 * What an installed 0.5.0 Dibs.app says in its Info.plist. Written out rather than read from the
 * script, so a wrong id in install.sh's bridge fails here; checked against the bridge's own
 * (`bridge_0_5_0::OLD_BUNDLE_ID`) below.
 */
const OLD_ID = 'dev.magpie.app'; // bridge-0.5.0: a 0.5.0 Dibs.app carries the id before 0.5.1

/** An app at `<dir>/Dibs.app` that is not this app: right name, someone else's bundle id. */
function strangerAt(dir) {
  const app = join(dir, APP, 'Contents');
  mkdirSync(app, { recursive: true });
  writeFileSync(
    join(app, 'Info.plist'),
    '<?xml version="1.0"?><plist version="1.0"><dict><key>CFBundleIdentifier</key><string>com.example.notdibs</string></dict></plist>',
  );
  return join(dir, APP);
}

describe.skipIf(!onMac)('the installer verifies before it touches anything', () => {
  it('refuses a download whose checksum does not match the release, and installs nothing', () => {
    const app = makeApp(scratch);
    const base = makeRelease({ app, sums: () => `${'0'.repeat(64)}  ${ZIP}\n` });
    const run = install(base);
    expect(run.status).toBe(1);
    expect(run.err).toMatch(/checksum mismatch for Dibs\.zip/);
    expect(run.err).toMatch(/Nothing was changed/);
    expect(existsSync(run.dest)).toBe(false);
  });

  it('refuses a release whose SHA256SUMS does not list the zip, rather than skipping the check', () => {
    const app = makeApp(scratch);
    const base = makeRelease({ app, sums: () => `${'0'.repeat(64)}  Something-else.zip\n` });
    const run = install(base);
    expect(run.status).toBe(1);
    expect(run.err).toMatch(/SHA256SUMS has no line for Dibs\.zip/);
    expect(existsSync(run.dest)).toBe(false);
  });

  it('refuses an app that is not signed by Dibs Signing, even with a matching checksum', () => {
    // A checksum proves the zip is the one the release published. It cannot prove the release
    // was signed by the identity the user's Accessibility grant belongs to — an ad-hoc build
    // published by mistake has a perfectly good checksum.
    const app = makeApp(scratch, { sign: 'adhoc' });
    const base = makeRelease({ app, sums: (zip) => `${sha256(zip)}  ${ZIP}\n` });
    const run = install(base);
    expect(run.status).toBe(1);
    expect(run.out).toMatch(/SHA-256 matches the release/);
    expect(run.err).toMatch(/signed by 'nobody \(ad-hoc\)', not by the Dibs Signing certificate/);
    expect(run.err).toMatch(/paste-back/);
    expect(existsSync(run.dest)).toBe(false);
  });

  it('refuses a release it cannot download', () => {
    const base = makeRelease({ app: null });
    const run = install(base);
    expect(run.status).toBe(1);
    expect(run.err).toMatch(/could not download .*\/Dibs\.zip/);
    expect(existsSync(run.dest)).toBe(false);
  });
});

describe.skipIf(!onMac)('the installer, whatever version is asked for', () => {
  it('installs Dibs.app from Dibs.zip whatever version is asked for', () => {
    // The installer installs 0.5.1 and later and knows one pair of names. An older DIBS_VERSION is
    // not routed to names of its own: it is looked for as Dibs.zip, found, checksummed, and then
    // refused by the signature check, which names the certificate it found. Ad-hoc signed here, so
    // that refusal arriving is the proof that the download, the checksum and the unpack all used
    // the one pair of names. The regression this catches is a second naming rule coming back.
    const app = makeApp(scratch, { version: '0.4.1' });
    const base = makeRelease({ app, tag: 'v0.4.1', sums: (zip) => `${sha256(zip)}  ${ZIP}\n` });
    const result = install(base, { env: { DIBS_VERSION: '0.4.1' } });
    expect(result.err).not.toMatch(/could not download/);
    expect(result.out).toMatch(/SHA-256 matches the release/);
    expect(result.err).toMatch(/signed by 'nobody \(ad-hoc\)'/);
    expect(existsSync(result.dest)).toBe(false);
  });
});

describe.skipIf(!onMac)('the installer replaces only Dibs', () => {
  it('refuses to touch an app at the install path that is not Dibs, before downloading anything', () => {
    // The verifier's case: an unrelated app called Dibs.app must never go to the Trash. The
    // release here has no files at all, so reaching the download would fail with "could not
    // download" — the refusal arriving first is what proves nothing was fetched or moved.
    const base = makeRelease({ app: null });
    const dest = join(base, 'Applications');
    const stranger = strangerAt(dest);
    const run = install(base, { dest });
    expect(run.status).toBe(1);
    expect(run.err).toMatch(/is not Dibs \(its bundle identifier is 'com\.example\.notdibs'\)/);
    expect(run.err).toMatch(/Nothing was changed/);
    expect(readFileSync(join(stranger, 'Contents', 'Info.plist'), 'utf8')).toMatch(/notdibs/);
    expect(readdirSync(dest)).toEqual([APP]);
  });

  it('refuses a Dibs.app that is a symbolic link, and leaves the link alone', () => {
    // The identity check reads through a link to whatever it points at, and the moves would act
    // on the link — so a link is refused outright rather than half-checked.
    const base = makeRelease({ app: null });
    const dest = join(base, 'Applications');
    const elsewhere = join(base, 'elsewhere');
    mkdirSync(dest, { recursive: true });
    makeApp(elsewhere);
    const real = readdirSync(elsewhere).map((d) => join(elsewhere, d, APP))[0];
    symlinkSync(real, join(dest, APP));
    const run = install(base, { dest });
    expect(run.status).toBe(1);
    expect(run.err).toMatch(/is a symbolic link, not an app/);
    expect(run.err).toMatch(/Nothing was changed/);
    expect(realpathSync(join(dest, APP))).toBe(realpathSync(real));
  });

  it('works out the install directory through a symlink and a trailing slash', () => {
    // DIBS_INSTALL_DIR is compared with the paths AppKit reports for running copies, which
    // are resolved. Unresolved, a copy running from the very path being replaced would not be
    // recognised as the one to quit. The refusal message names the path the script settled on.
    const base = makeRelease({ app: null });
    const real = join(base, 'RealApps');
    mkdirSync(real);
    strangerAt(real);
    const link = join(base, 'LinkedApps');
    symlinkSync(real, link);
    const run = install(base, { dest: `${link}/` });
    expect(run.status).toBe(1);
    expect(run.err).toContain(`${realpathSync(real)}/Dibs.app is not Dibs`);
    expect(run.err).not.toContain('//Dibs.app');
  });

  it('treats a failure to ask which copies are running as a refusal, not as "none"', () => {
    // `running_copies` used to end in `|| true`, so an osascript that failed meant "nothing is
    // running" — and a running copy at the target would then be replaced without being quit.
    const text = readFileSync(installer, 'utf8');
    const fn = text.match(/^running_copies\(\) \{[\s\S]*?^\}$/m)?.[0];
    expect(fn).toBeDefined();
    // The same harness both ways, so a harness that fails for its own reasons (it once did:
    // an unset DIBS_BUNDLE_ID under `set -u`) cannot pass for the property. The ids are the
    // script's own lines.
    const ids = [/^DIBS_BUNDLE_ID=.*$/m, /^BRIDGE_0_5_0_BUNDLE_ID=.*$/m].map((re) => text.match(re)?.[0]);
    expect(ids.every(Boolean)).toBe(true);
    const withOsa = (osa) =>
      spawnSync('bash', ['-c', `set -euo pipefail\n${ids.join('\n')}\n${osa}\n${fn}\nrunning_copies`], {
        encoding: 'utf8',
      });
    const working = withOsa(`osa() { printf '4242\\t/Applications/Dibs.app'; }`);
    expect(working.stderr).toBe('');
    expect(working.status).toBe(0);
    expect(working.stdout).toBe('4242\t/Applications/Dibs.app');
    const failing = withOsa(`osa() { echo 'osascript: execution error' >&2; return 1; }`);
    expect(failing.stderr).toMatch(/execution error/);
    expect(failing.status).not.toBe(0);
    // And `main` refuses on that status rather than carrying on with an empty list.
    expect(text).toMatch(/copies="\$\(running_copies\)" \|\|\s*\n?\s*die /);
  });
});

// Not macOS-only: the function is pulled out by name, as above, and run with a stand-in `curl`.
describe('the installer downloads both files from one release', () => {
  const fn = readFileSync(installer, 'utf8').match(/^release_download\(\) \{[\s\S]*?^\}$/m)?.[0];
  const BASE = 'https://github.com/ao/dibs-homebrew-tap';
  // The settings' lines, each read under its DIBS_ name alone (the last test here).
  const settings = readFileSync(installer, 'utf8').match(/^DIBS_BASE=.*$\n(?:^DIBS_\w+=.*$\n)*/m)?.[0] ?? '';
  const work = mkdtempSync(join(tmpdir(), 'dibs-release-download-'));
  afterAll(() => rmSync(work, { recursive: true, force: true }));
  let runs = 0;
  /** `release_download` with `curl` answering `redirect` (or failing), and every call recorded. */
  const resolve = ({ redirect = '', fails = false, version = '', env = { DIBS_BASE: BASE } } = {}) => {
    const curl = fails
      ? `curl() { echo "$*" >> "$CALLS"; return 22; }`
      : `curl() { echo "$*" >> "$CALLS"; printf '%s' '${redirect}'; }`;
    const calls = join(work, `calls-${runs++}`);
    writeFileSync(calls, '');
    const result = spawnSync('bash', ['-c', `set -euo pipefail\n${settings}\n${curl}\n${fn}\nrelease_download`], {
      encoding: 'utf8',
      env: { ...process.env, CALLS: calls, DIBS_VERSION: version, ...env },
    });
    return { status: result.status, out: result.stdout.trim(), err: result.stderr, calls: readFileSync(calls, 'utf8') };
  };

  it('resolves latest to its tag once, so the zip and SHA256SUMS cannot come from two releases', () => {
    // Two `latest/download` URLs were two redirects; a release published between them paired
    // one release's zip with the next one's checksums.
    expect(fn).toBeDefined();
    const run = resolve({ redirect: `${BASE}/releases/download/v0.1.9/SHA256SUMS` });
    expect(run.err).toBe('');
    expect(run.status).toBe(0);
    expect(run.out).toBe(`${BASE}/releases/download/v0.1.9`);
    // One request, for the redirect alone: not followed, nothing written.
    expect(run.calls.trim().split('\n')).toHaveLength(1);
    expect(run.calls).toContain(`${BASE}/releases/latest/download/SHA256SUMS`);
    expect(run.calls).toContain('-o /dev/null');
    expect(run.calls).not.toMatch(/(^| )-L( |$)/);
    // And `main` downloads both files from what it returns — the zip under the name that
    // release gave it (`release_zip`, below), which is why it is a variable and not a literal.
    const text = readFileSync(installer, 'utf8');
    expect(text).toMatch(/download="\$\(release_download\)"/);
    expect(text).toMatch(/fetch "\$download\/\$zip"/);
    expect(text).toMatch(/fetch "\$download\/SHA256SUMS"/);
  });

  it('keeps latest when there is no redirect to read, and never follows one elsewhere', () => {
    // A release on disk (`file://`) has no redirect, and a failed request is reported by the
    // download that follows rather than here.
    expect(resolve({ redirect: '' }).out).toBe(`${BASE}/releases/latest/download`);
    expect(resolve({ fails: true }).out).toBe(`${BASE}/releases/latest/download`);
    // The tag goes back under DIBS_BASE only if it looks like one.
    expect(resolve({ redirect: 'https://evil.test/x/releases/download/v1;rm -rf/SHA256SUMS' }).out).toBe(
      `${BASE}/releases/latest/download`,
    );
    expect(resolve({ redirect: 'https://evil.test/x/releases/download/v9.9.9/SHA256SUMS' }).out).toBe(
      `${BASE}/releases/download/v9.9.9`,
    );
  });

  it('asks nothing of the network when DIBS_VERSION names the release', () => {
    const run = resolve({ version: 'v0.2.0', fails: true });
    expect(run.out).toBe(`${BASE}/releases/download/v0.2.0`);
    expect(run.calls).toBe('');
  });

  it('install.sh reads only the DIBS_ names, so a stale variable of the old name in a shell changes nothing', () => {
    // No copy before 0.5.1 can be updated by this script, so there is no old command to keep
    // working. The regression this catches is a fallback creeping back in: a stale `<old>_BASE`
    // left in someone's shell would then point the installer at a mirror they no longer mean.
    // The old prefix is spelled in two parts so that this file does not carry the name.
    const stale = (name) => `${'MAGP'}${'IE'}_${name}`;
    expect(settings).toMatch(/^DIBS_BASE=/);
    const old = 'https://mirror.example/old-name';
    expect(resolve({ env: { DIBS_BASE: '', [stale('BASE')]: old } }).out).toBe(`${BASE}/releases/latest/download`);
    expect(resolve({ env: { DIBS_BASE: BASE, [stale('BASE')]: old } }).out).toBe(`${BASE}/releases/latest/download`);
    expect(resolve({ env: { DIBS_BASE: old } }).out).toBe(`${old}/releases/latest/download`);
    expect(resolve({ env: { DIBS_BASE: BASE, DIBS_VERSION: '', [stale('VERSION')]: '0.5.1' } }).out).toBe(
      `${BASE}/releases/latest/download`,
    );
  });
});

// Not macOS-only: where it installs, from `install_dir` pulled out by name, with a stand-in for
// PlistBuddy (macOS's) that reads the one key from the plists written here.
describe('the installer lets only a copy of this app choose the folder', () => {
  const text = readFileSync(installer, 'utf8');
  const fns = ['is_our_id', 'is_ours', 'install_dir'].map((name) => text.match(new RegExp(`^${name}\\(\\) \\{[\\s\\S]*?^\\}$`, 'm'))?.[0]);
  const constants = [/^DIBS_BUNDLE_ID=.*$/m, /^BRIDGE_0_5_0_BUNDLE_ID=.*$/m, /^NEW_APP=.*$/m].map((re) => text.match(re)?.[0]);
  const plistBuddy = `bundle_id() { sed -n 's:.*<key>CFBundleIdentifier</key><string>\\([^<]*\\)</string>.*:\\1:p' "$1/Contents/Info.plist" 2>/dev/null || true; }`;
  const work = mkdtempSync(join(tmpdir(), 'dibs-install-dir-'));
  const locked = [];
  afterAll(() => {
    for (const dir of locked) chmodSync(dir, 0o755);
    rmSync(work, { recursive: true, force: true });
  });
  // `[ -w ]` is true of every folder for root, so the cases that need a folder this account
  // cannot write are run only as someone else (the gates run as `builder`).
  const root = process.getuid?.() === 0;
  let cases = 0;
  /** A fresh pair of folders standing for /Applications and ~/Applications. */
  const folders = () => {
    const at = join(work, `case-${cases++}`);
    const system = join(at, 'Applications');
    const user = join(at, 'home', 'Applications');
    mkdirSync(system, { recursive: true });
    mkdirSync(user, { recursive: true });
    return { system, user };
  };
  /** An app at `<dir>/<name>` with the bundle identifier `id`. */
  const appAt = (dir, name, id) => {
    mkdirSync(join(dir, name, 'Contents'), { recursive: true });
    writeFileSync(
      join(dir, name, 'Contents', 'Info.plist'),
      `<?xml version="1.0"?><plist version="1.0"><dict><key>CFBundleIdentifier</key><string>${id}</string></dict></plist>`,
    );
    return join(dir, name);
  };
  const ours = (dir, name) => appAt(dir, name, NEW_ID);
  /** `install_dir` for these folders, the system one made unwritable first if asked. */
  const choose = ({ system, user }, { lockSystem = false, env = {} } = {}) => {
    if (lockSystem) {
      chmodSync(system, 0o555);
      locked.push(system);
    }
    const result = spawnSync(
      'bash',
      ['-c', `set -euo pipefail\n${constants.join('\n')}\n${fns.join('\n')}\n${plistBuddy}\ninstall_dir "$1" "$2"`, 'x', system, user],
      { encoding: 'utf8', env: { ...process.env, DIBS_INSTALL_DIR: '', DIBS_INSTALL_DIR: '', ...env } },
    );
    expect(result.stderr).toBe('');
    expect(result.status).toBe(0);
    return result.stdout.trim();
  };

  it('installs where a copy of this app already is, so the Dock and Login Items keep finding it', () => {
    expect(fns.every(Boolean) && constants.every(Boolean)).toBe(true);
    // And `main` asks it, with the two real folders.
    expect(text).toContain('dest_choice="$(install_dir "/Applications" "$HOME/Applications")"');
    expect(text).toMatch(/^bundle_id\(\) \{\n {2}\/usr\/libexec\/PlistBuddy -c 'Print :CFBundleIdentifier' "\$1\/Contents\/Info\.plist"/m);
    const at = folders();
    ours(at.user, APP);
    expect(choose(at)).toBe(at.user);
    const fresh = folders();
    expect(choose(fresh), 'nothing installed').toBe(fresh.system);
    const pinned = folders();
    ours(pinned.user, APP);
    expect(choose(pinned, { env: { DIBS_INSTALL_DIR: '/somewhere/else' } })).toBe('/somewhere/else');
  });

  it('installs where a 0.5.0 is, too, so the copy it replaces is the one the Dock points at', () => {
    // A 0.5.0 Dibs.app carries the bundle id before 0.5.1, and is this app all the same: the
    // bridge accepts it (`BRIDGE_0_5_0_BUNDLE_ID`). Not accepted, a 0.5.0 in ~/Applications would
    // send the install to /Applications and leave two copies, the Dock's the old one.
    const at = folders();
    appAt(at.user, APP, OLD_ID);
    expect(choose(at)).toBe(at.user);
  });

  it("is not drawn by another app at the app's path, as an unrelated app is on a case-insensitive volume", () => {
    // Review N1: any folder at the app's path decided, so an app that was not this one pulled the
    // install towards it. A link of that name to a copy of this app elsewhere is not drawn by
    // either, because the moves would not touch what it points to.
    const at = folders();
    appAt(at.user, APP, 'com.example.stranger');
    expect(choose(at)).toBe(at.system);
    const linked = folders();
    symlinkSync(ours(join(linked.user, '..', 'elsewhere'), APP), join(linked.user, APP));
    expect(choose(linked)).toBe(linked.system);
  });

  it.skipIf(root)('sends a standard account past an /Applications it cannot write, unless a copy of this app is there to replace', () => {
    // Before: an unrelated app at the path in /Applications chose it, and a standard account was
    // then refused with "Move /Applications/Dibs.app to the Trash yourself", for a file that
    // was not there, at every run.
    const other = folders();
    appAt(other.system, APP, 'com.example.stranger');
    expect(choose(other, { lockSystem: true })).toBe(other.user);
    const empty = folders();
    expect(choose(empty, { lockSystem: true })).toBe(empty.user);
    // A copy of this app there still decides. The script then says it cannot replace it, and
    // names that copy, which is the target.
    const mine = folders();
    ours(mine.system, APP);
    expect(choose(mine, { lockSystem: true })).toBe(mine.system);
    expect(text).toContain('Move $target to the Trash yourself');
  });
});

// Not macOS-only: `main` itself, run whole, with stand-ins for the macOS tools it calls — an AppKit
// that runs `running_copies`' own script, a signature that is two files in the bundle, PlistBuddy's
// one read, a Trash that is a folder — so the installer's acceptance of a 0.5.0 is proved on any
// machine, the gates' Linux included. No stand-in accepts what its tool refuses: `codesign` passes a
// requirement only when it names the bundle's own id and the leaf it was "signed" with, and the
// AppKit answers only the script install.sh runs through `osa -e`.
describe('the installer takes an installed 0.5.0 for Dibs, and never a download under its id', () => {
  const text = readFileSync(installer, 'utf8');
  const body = text.replace(/\nmain "\$@"\n$/, '\n');
  const signer = text.match(/^DIBS_SIGNER="([^"]+)"$/m)?.[1];
  const leaf = text.match(/^DIBS_SIGNER_LEAF="([0-9a-f]{40})"$/m)?.[1];
  const work = mkdtempSync(join(tmpdir(), 'dibs-install-bridge-'));
  afterAll(() => rmSync(work, { recursive: true, force: true }));

  // osascript, for `running_copies`: its JXA evaluated against an AppKit whose running apps are
  // FAKE_RUNNING ({ bundle id: [[pid, bundle path], …] }), each id it asks about recorded in CALLS.
  const appkit = join(work, 'appkit.cjs');
  writeFileSync(
    appkit,
    String.raw`const { appendFileSync } = require('node:fs');
const { runInNewContext } = require('node:vm');
const [lang, language, flag, script] = process.argv.slice(2);
if (lang !== '-l' || language !== 'JavaScript' || flag !== '-e' || script === undefined) {
  process.stderr.write('appkit stand-in: not a script it runs: ' + process.argv.slice(2).join(' ') + '\n');
  process.exit(2);
}
const running = JSON.parse(process.env.FAKE_RUNNING);
const NSRunningApplication = {
  runningApplicationsWithBundleIdentifier(id) {
    appendFileSync(process.env.CALLS, 'asked ' + id + '\n');
    const apps = running[id] || [];
    return { count: apps.length, objectAtIndex: (i) => ({ processIdentifier: apps[i][0], bundleURL: { path: apps[i][1] } }) };
  },
};
const result = runInNewContext(script, { $: { NSRunningApplication }, ObjC: { import() {}, unwrap: (value) => value } });
process.stdout.write(String(result) + '\n');
`,
  );
  // Defined after the script's own functions, so these are the ones `main` calls.
  const STAND_INS = String.raw`
uname() { echo Darwin; }
sw_vers() { echo 26.0; }
mktemp() { command mktemp -d "$TMPDIR/dibs-install.XXXXXX"; }
osa() { node "$FAKE_APPKIT" "$@"; }
bundle_id() { sed -n 's:.*<key>CFBundleIdentifier</key><string>\([^<]*\)</string>.*:\1:p' "$1/Contents/Info.plist" 2>/dev/null || true; }
ditto() { [ "$1 $2" = "-x -k" ] && mkdir -p "$4" && tar -xf "$3" -C "$4"; }
codesign() {
  local app="" req="" arg
  for arg in "$@"; do app="$arg"; case "$arg" in =*) req="$arg" ;; esac; done
  local sig="$app/Contents/_CodeSignature"
  case "$1" in
    --verify)
      [ -f "$sig/leaf" ] || return 1
      [ -z "$req" ] || [ "$req" = "=identifier \"$(bundle_id "$app")\" and certificate leaf = H\"$(cat "$sig/leaf")\"" ]
      ;;
    -dvv) [ ! -f "$sig/authority" ] || printf 'Authority=%s\n' "$(cat "$sig/authority")" >&2 ;;
    -dv) printf 'Identifier=%s\n' "$(bundle_id "$app")" >&2 ;;
    *) printf 'codesign stand-in: unexpected %s\n' "$*" >&2; return 2 ;;
  esac
}
trash() { mv "$1" "$FAKE_TRASH/"; }
quit_and_wait() { printf 'quit %s\n' "$1" >>"$CALLS"; }
open() { printf 'open %s\n' "$1" >>"$CALLS"; }
`;
  let cases = 0;

  /** `<dir>/Dibs.app` saying `id` and `version`, signed by `authority` with the certificate `signedLeaf`. */
  const bundle = (dir, { id, version, authority = signer, signedLeaf = leaf }) => {
    const app = join(dir, APP);
    mkdirSync(join(app, 'Contents', '_CodeSignature'), { recursive: true });
    writeFileSync(
      join(app, 'Contents', 'Info.plist'),
      `<?xml version="1.0"?><plist version="1.0"><dict><key>CFBundleIdentifier</key><string>${id}</string><key>CFBundleShortVersionString</key><string>${version}</string></dict></plist>`,
    );
    writeFileSync(join(app, 'Contents', '_CodeSignature', 'authority'), authority);
    writeFileSync(join(app, 'Contents', '_CodeSignature', 'leaf'), signedLeaf);
    return app;
  };

  /**
   * install.sh's `main`, installing a release of `download` into a fresh Applications folder that
   * holds `installed`, if given, with `running(target)` the copies AppKit reports; `launch` lets it
   * quit and open, which every other run here forbids.
   */
  const installCase = ({ download, installed = null, running = () => ({}), launch = false }) => {
    const at = join(work, `case-${cases++}`);
    const built = join(at, 'built');
    const release = join(at, 'release');
    const assets = join(release, 'releases', 'latest', 'download');
    const dest = join(at, 'Applications');
    const trash = join(at, 'Trash');
    const calls = join(at, 'calls');
    for (const dir of [built, assets, dest, trash]) mkdirSync(dir, { recursive: true });
    writeFileSync(calls, '');
    bundle(built, download);
    run('tar', ['-cf', join(assets, ZIP), '-C', built, APP]);
    writeFileSync(join(assets, 'SHA256SUMS'), `${sha256(join(assets, ZIP))}  ${ZIP}\n`);
    if (installed) bundle(dest, installed);
    const target = join(realpathSync(dest), APP);
    const result = spawnSync('bash', ['-c', `${body}\n${STAND_INS}\nmain`], {
      encoding: 'utf8',
      env: {
        ...process.env,
        TMPDIR: at,
        DIBS_BASE: `file://${release}`,
        DIBS_INSTALL_DIR: dest,
        DIBS_NO_LAUNCH: launch ? '' : '1',
        DIBS_VERSION: '',
        FAKE_APPKIT: appkit,
        FAKE_RUNNING: JSON.stringify(running(target)),
        FAKE_TRASH: trash,
        CALLS: calls,
      },
    });
    const lines = readFileSync(calls, 'utf8').split('\n').filter(Boolean);
    return {
      status: result.status,
      out: result.stdout,
      err: result.stderr,
      dest,
      target,
      trash,
      asked: lines.filter((l) => l.startsWith('asked ')).map((l) => l.slice('asked '.length)),
      acted: lines.filter((l) => !l.startsWith('asked ')),
    };
  };
  const idOf = (app) => /<key>CFBundleIdentifier<\/key><string>([^<]*)<\/string>/.exec(readFileSync(join(app, 'Contents', 'Info.plist'), 'utf8'))?.[1];

  it('names the bundle id before 0.5.1 on one line, which is the bridge’s own id', () => {
    // One marked line, and every use names it, so 0.5.2 deletes the line and the name check finds
    // any use it missed. Its value is what a 0.5.0 carries (`bridge_0_5_0::OLD_BUNDLE_ID`).
    expect(body).not.toBe(text);
    expect(text.split('\n').filter((line) => line.includes(OLD_ID))).toEqual([
      `BRIDGE_0_5_0_BUNDLE_ID="${OLD_ID}" # bridge-0.5.0: a 0.5.0 Dibs.app carries the id before 0.5.1`,
    ]);
    const bridge = readFileSync(join(here, '..', 'src-tauri', 'src', 'bridge_0_5_0.rs'), 'utf8');
    expect(/^pub const OLD_BUNDLE_ID: &str = "([^"]+)";$/m.exec(bridge)?.[1]).toBe(OLD_ID);
    expect(text).toContain(`DIBS_BUNDLE_ID="${NEW_ID}"`);
  });

  it('replaces a 0.5.0 Dibs.app still carrying the bundle id before 0.5.1', () => {
    // 0.5.0's updater refuses 0.5.1 by design (the certificate differs), so install.sh is how a
    // 0.5.0 user gets it. Taken for someone else's app, their own Dibs.app was refused as "not
    // Dibs", and 0.5.1 could not be installed in its place at all.
    const result = installCase({ installed: { id: OLD_ID, version: '0.5.0' }, download: { id: NEW_ID, version: '0.5.1' } });
    expect(result.err).toBe('');
    expect(result.status).toBe(0);
    expect(readdirSync(result.dest)).toEqual([APP]);
    expect(idOf(result.target)).toBe(NEW_ID);
    // The old app is in the Trash, whole, where Finder's Put Back finds it.
    expect(readdirSync(result.trash)).toEqual(['previous.app']);
    expect(idOf(join(result.trash, 'previous.app'))).toBe(OLD_ID);
    expect(result.out).toMatch(/The previous copy is in the Trash/);
    // And the last step does not tell a 0.5.0 user their switch carries over: it was granted to
    // the certificate before 0.5.1, and paste-back would be off with the switch they remember on.
    expect(result.out).toMatch(/replaced was 0\.5\.0, signed by the certificate before 0\.5\.1, so its switch does not carry over/);
    expect(result.out).not.toMatch(/it carries over/);
  });

  it('says the Accessibility grant carries over when it replaces a 0.5.1, which was signed by the same certificate', () => {
    // The 0.5.0 line above is the bridge; this is the default branch of the last step, which every
    // install after 0.5.1 takes. A regression that printed the 0.5.0 warning to everyone would send
    // users to switch on a grant that was never lost.
    const result = installCase({ installed: { id: NEW_ID, version: '0.5.1' }, download: { id: NEW_ID, version: '0.5.2' } });
    expect(result.err).toBe('');
    expect(result.status).toBe(0);
    expect(result.out).toMatch(/it carries over/);
    expect(result.out).not.toMatch(/does not carry over/);
  });

  it('refuses an app of another id at the install path, leaving it and the Trash untouched', () => {
    // Runs here, in the gates' Linux, where the macOS-only test of the same refusal cannot. An
    // unrelated Dibs.app must never be moved: a regression in the identity check would send
    // someone else's app to the Trash.
    const result = installCase({ installed: { id: 'com.example.notdibs', version: '1.0.0' }, download: { id: NEW_ID, version: '0.5.1' } });
    expect(result.status).toBe(1);
    expect(result.err).toMatch(/is not Dibs \(its bundle identifier is 'com\.example\.notdibs'\)/);
    expect(result.err).toMatch(/Nothing was changed/);
    expect(readdirSync(result.dest)).toEqual([APP]);
    expect(idOf(result.target)).toBe('com.example.notdibs');
    expect(readdirSync(result.trash)).toEqual([]);
  });

  it('quits a running 0.5.0 found by its old bundle id', () => {
    // Asked about the new id alone, AppKit reports no 0.5.0: one running from the path being
    // replaced would be left running from its moved bundle and the new copy opened beside it, two
    // copies holding one set of hotkeys, and the 0.5.1 launch waiting for the old one to quit.
    const result = installCase({
      installed: { id: OLD_ID, version: '0.5.0' },
      download: { id: NEW_ID, version: '0.5.1' },
      running: (target) => ({ [OLD_ID]: [[4242, target]] }),
      launch: true,
    });
    expect(result.err).toBe('');
    expect(result.status).toBe(0);
    expect([...result.asked].sort()).toEqual([NEW_ID, OLD_ID].sort());
    expect(result.acted).toEqual(['quit 4242', `open ${result.target}`]);
    // One running anywhere else is left alone and named, and the new copy is not opened beside it.
    const elsewhere = installCase({
      download: { id: NEW_ID, version: '0.5.1' },
      running: () => ({ [OLD_ID]: [[4343, join(work, 'Desktop', APP)]] }),
      launch: true,
    });
    expect(elsewhere.err).toBe('');
    expect(elsewhere.status).toBe(0);
    expect(elsewhere.out).toMatch(/Another copy of Dibs is still running[\s\S]*pid 4343/);
    expect(elsewhere.acted).toEqual([]);
  });

  it('refuses a download that is not com.ataiva.dibs signed by Dibs Signing', () => {
    // The old id is accepted for the copy already installed and for a running one, never for what
    // is downloaded: a release under it was not built as 0.5.1. And a certificate with the right
    // name and another key is not the one every copy from 0.5.1 on was granted Accessibility under.
    const installed = { id: OLD_ID, version: '0.5.0' };
    const oldId = installCase({ installed, download: { id: OLD_ID, version: '0.5.1' } });
    expect(oldId.status).toBe(1);
    expect(oldId.err).toContain(`the download is '${OLD_ID}', not ${NEW_ID}. Nothing was changed.`);
    const otherKey = installCase({ installed, download: { id: NEW_ID, version: '0.5.1', signedLeaf: '0'.repeat(40) } });
    expect(otherKey.status).toBe(1);
    expect(otherKey.err).toMatch(/signed by 'Dibs Signing', not by the Dibs Signing certificate every installed copy trusts/);
    for (const refused of [oldId, otherKey]) {
      expect(readdirSync(refused.dest)).toEqual([APP]);
      expect(idOf(refused.target)).toBe(OLD_ID);
      expect(readdirSync(refused.trash)).toEqual([]);
    }
  });
});

// Not macOS-only either: the one pair of names the installer knows, read from the script.
describe('the installer knows one pair of names', () => {
  const text = readFileSync(installer, 'utf8');
  const constants = text.match(/^NEW_APP=.*$\n^NEW_ZIP=.*$/m)?.[0];

  it('names the bundle the build makes and the zip release.sh publishes exactly', () => {
    // Read by running the assignments, so malformed shell values fail here rather than in a
    // user's Terminal; the expected names come from Tauri and the release manifest.
    const tauriConf = JSON.parse(readFileSync(join(here, '..', 'src-tauri', 'tauri.conf.json'), 'utf8'));
    expect(constants).toBeDefined();
    const printed = spawnSync('bash', ['-c', `set -euo pipefail\n${constants}\nprintf '%s\\n' "$NEW_APP" "$NEW_ZIP"`], {
      encoding: 'utf8',
    });
    expect(printed.stderr).toBe('');
    const [newApp, newZip] = printed.stdout.split('\n');
    expect(newApp).toBe(`${tauriConf.productName}.app`);
    expect(newApp).toBe(APP);
    expect(newZip).toBe(ASSETS.zip);
  });

  it('chooses no names by release, so no version is installed under a second pair', () => {
    // The installer used to read the version out of the tag and install a release from before
    // 0.5.0 under the bundle and zip it was published with, replacing a second app beside it.
    // Deleted with the paths that existed only for those copies. The regression this catches is
    // any of that coming back: a per-release name function, or a second bundle name.
    expect(text).not.toMatch(/^release_(app|zip)\(\)/m);
    expect(text).not.toMatch(/LEGACY|other_app|other-name-previous|FIRST_DIBS/);
    expect(text).toContain('zip="$NEW_ZIP"');
    expect(text).toMatch(/fetch "\$download\/\$zip"/);
  });
});

describe.skipIf(!onMac)('the installer compares macOS versions numerically', () => {
  // Pulled out of the script by name rather than sourced, because sourcing it runs `main`.
  const fn = readFileSync(installer, 'utf8').match(/^version_at_least\(\) \{[\s\S]*?^\}$/m)?.[0];
  const atLeast = (have, want) => spawnSync('bash', ['-c', `${fn}\nversion_at_least "$1" "$2"`, 'x', have, want]).status === 0;

  it('accepts the floor itself and anything after it, including two-digit majors', () => {
    expect(fn).toBeDefined();
    expect(atLeast('13.0', '13.0')).toBe(true);
    expect(atLeast('13', '13.0')).toBe(true);
    expect(atLeast('13.4.1', '13.0')).toBe(true);
    // Tahoe is 26, which a string comparison would put *below* 13.
    expect(atLeast('26.6.2', '13.0')).toBe(true);
  });

  it('refuses anything before it', () => {
    expect(atLeast('12.7.6', '13.0')).toBe(false);
    expect(atLeast('9.9', '13.0')).toBe(false);
  });
});

const identity = process.env.DIBS_INSTALL_TEST_IDENTITY;

describe.skipIf(!onMac || !identity)('the installer, with a correctly signed release', () => {
  it('refuses an app signed by a certificate with the right name and a different key', () => {
    // The pin is the designated requirement, not the name: a "Dibs Signing" recreated anywhere
    // else signs with a different leaf and must be refused. Rendered with another leaf hash,
    // exactly as release.sh renders the real one.
    const app = makeApp(scratch, { sign: identity });
    const base = makeRelease({ app, sums: (zip) => `${sha256(zip)}  ${ZIP}\n` });
    const other = join(base, 'install-other-leaf.sh');
    writeFileSync(other, renderInstaller(readFileSync(installer, 'utf8'), 'https://example.com', '0'.repeat(40)));
    chmodSync(other, 0o755);
    const run = install(base, { script: other });
    expect(run.status).toBe(1);
    expect(run.err).toMatch(/not by the Dibs Signing certificate/);
    expect(existsSync(run.dest)).toBe(false);
  });

  it('leaves the old copy in place, still runnable, when macOS will not let it be moved', () => {
    // A locked bundle stands in for App Management refusing Terminal: the move aside fails,
    // and the script must say nothing changed — with the old copy where it was and the staged
    // new one gone.
    const app = makeApp(scratch, { sign: identity });
    const base = makeRelease({ app, sums: (zip) => `${sha256(zip)}  ${ZIP}\n` });
    const dest = join(base, 'Applications');
    const old = makeApp(dest.replace(/Applications$/, 'old'), { version: '0.1.0' });
    mkdirSync(dest, { recursive: true });
    run('ditto', [old, join(dest, APP)]);
    run('chflags', ['uchg', join(dest, APP)]);
    try {
      const result = install(base, { dest });
      expect(result.status).toBe(1);
      expect(result.err).toMatch(/Nothing was changed/);
      expect(readFileSync(join(dest, APP, 'Contents', 'Info.plist'), 'utf8')).toMatch(/0\.1\.0/);
      expect(readdirSync(dest)).toEqual([APP]);
    } finally {
      run('chflags', ['nouchg', join(dest, APP)]);
    }
  });

  it('replaces an existing Dibs.app in place, and touches nothing else in the folder', () => {
    // The old copy is moved aside and then to the Trash (this test's scratch copy goes to the
    // real Trash, as the script's always does), and nothing else in the folder is touched.
    const app = makeApp(scratch, { sign: identity });
    const base = makeRelease({ app, sums: (zip) => `${sha256(zip)}  ${ZIP}\n` });
    const dest = join(base, 'Applications');
    const old = makeApp(dest.replace(/Applications$/, 'old'), { version: '0.1.0' });
    mkdirSync(dest, { recursive: true });
    run('ditto', [old, join(dest, APP)]);
    writeFileSync(join(dest, 'Other.txt'), "the user's");
    const result = install(base, { dest });
    expect(result.err).toBe('');
    expect(result.status).toBe(0);
    expect(readdirSync(dest).sort()).toEqual([APP, 'Other.txt']);
    expect(readFileSync(join(dest, APP, 'Contents', 'Info.plist'), 'utf8')).toMatch(/0\.2\.0/);
    expect(result.out).toMatch(/The previous copy is in the Trash/);
  });

  it('installs into the directory it was given, and says what is left to do', () => {
    const app = makeApp(scratch, { sign: identity });
    const base = makeRelease({ app, sums: (zip) => `${sha256(zip)}  ${ZIP}\n` });
    const run = install(base);
    expect(run.err).toBe('');
    expect(run.status).toBe(0);
    expect(existsSync(join(run.dest, APP, 'Contents', 'Info.plist'))).toBe(true);
    expect(run.out).toMatch(/Dibs 0\.2\.0 installed/);
    expect(run.out).toMatch(/System Settings → Privacy & Security → Accessibility/);
  });
});
