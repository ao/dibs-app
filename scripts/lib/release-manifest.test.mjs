// @vitest-environment node
/**
 * What `scripts/release.sh` publishes, as a specification.
 *
 * `release.sh` itself is never run by a test — it builds for ten minutes and signs with keys
 * that live on one Mac — so every decision it makes about *what to write* is in
 * `release-manifest.mjs`, and this file is the proof those decisions are right. The rule each
 * test defends, in one line:
 *
 * - `latest.json` is exactly what tauri-plugin-updater reads. The fixture it is compared with is
 *   parsed by the plugin's own deserializer in `src-tauri/src/updates/mod.rs`, so the two halves
 *   cannot drift apart without one of them going red.
 * - The base URL is one variable: the updater endpoint compiled into the app. Every other place a
 *   URL appears (the installer, the cask) is rendered from it at release time, and the committed
 *   defaults are checked against it so a reader of the repository is not misled either.
 * - The release overlay changes how the bundle is signed and packaged, and nothing the running
 *   app reads.
 */
import { spawnSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';
import {
  ASSETS,
  HOMEPAGE,
  RELEASE_ASSETS,
  baseFromConfig,
  certificateExpiry,
  baseFromEndpoint,
  formatLatestJson,
  macosCodename,
  releaseVersion,
  renderCask,
  renderInstaller,
} from './release-manifest.mjs';

const here = dirname(fileURLToPath(import.meta.url));
const root = join(here, '..', '..');
const read = (path) => readFileSync(join(root, path), 'utf8');
const tauriConf = JSON.parse(read('src-tauri/tauri.conf.json'));
const releaseConf = JSON.parse(read('src-tauri/tauri.release.conf.json'));
const BASE = 'https://github.com/ao/dibs-homebrew-tap';
const SIG = read('scripts/lib/fixtures/payload.txt.sig');
/** The command line release.sh runs (`manifest …`), as a child process. */
const manifestCli = (...args) =>
  spawnSync(process.execPath, [join(here, 'release-manifest.mjs'), ...args], { encoding: 'utf8' });

describe('the base URL', () => {
  it('is read from the one endpoint the app is built with', () => {
    expect(baseFromConfig(tauriConf)).toBe(BASE);
  });

  it('refuses an endpoint whose shape would put the assets somewhere the app does not look', () => {
    // Each of these would publish a release that no installed copy finds, or (the template
    // case) make the app send its version and architecture, which the setting's tooltip says
    // it never does.
    for (const endpoint of [
      'http://github.com/ao/dibs-homebrew-tap/releases/latest/download/latest.json',
      'https://github.com/ao/dibs-homebrew-tap/releases/download/v0.2.0/latest.json',
      'https://github.com/ao/dibs-homebrew-tap/releases/latest/download/{{target}}.json',
      'https://example.com/{{current_version}}/releases/latest/download/latest.json',
      'https://github.com/ao/dibs-homebrew-tap/releases/latest/download/latest.json?v=1',
    ]) {
      expect(() => baseFromEndpoint(endpoint), endpoint).toThrow();
    }
  });

  it('refuses a config with more than one endpoint, because the base must be one variable', () => {
    const two = structuredClone(tauriConf);
    two.plugins.updater.endpoints.push('https://example.com/releases/latest/download/latest.json');
    expect(() => baseFromConfig(two)).toThrow(/exactly one/);
  });
});

describe('the version', () => {
  const files = () => ({
    cargoToml: read('src-tauri/Cargo.toml'),
    packageJson: JSON.parse(read('package.json')),
    tauriConf: structuredClone(tauriConf),
  });

  it("is Cargo.toml's, and the other two places that could spell it agree or stay silent", () => {
    // The bundle's CFBundleShortVersionString, About's "Version …" and the updater's own idea of
    // the running version all come from `package_info().version`, which is Cargo.toml's once
    // tauri.conf.json has no `version` of its own. That is why it does not.
    const version = releaseVersion(files());
    expect(version).toMatch(/^\d+\.\d+\.\d+/);
    expect(version).toBe(JSON.parse(read('package.json')).version);
    expect(tauriConf.version).toBeUndefined();
  });

  it('refuses to release when package.json says something else', () => {
    const f = files();
    f.packageJson.version = '9.9.9';
    expect(() => releaseVersion(f)).toThrow(/package\.json says 9\.9\.9/);
  });

  it('refuses to release when tauri.conf.json grows a version, which would win over Cargo.toml in the bundle', () => {
    const f = files();
    f.tauriConf.version = f.packageJson.version;
    expect(() => releaseVersion(f)).toThrow(/tauri\.conf\.json/);
  });

  it("reads [package]'s version and not a dependency's", () => {
    const f = files();
    f.cargoToml = `[dependencies]\nfoo = { version = "7.0.0" }\nversion = "6.0.0"\n\n${f.cargoToml}`;
    expect(releaseVersion(f)).toBe(f.packageJson.version);
  });
});

describe('latest.json', () => {
  const manifest = () =>
    formatLatestJson({
      version: '0.2.0',
      notes: 'Fixes the hotkey field.',
      pubDate: new Date(Date.UTC(2026, 9, 14, 9, 0, 0)),
      base: BASE,
      signature: SIG,
    });

  it('is byte-for-byte the fixture the Rust side parses with the plugin', () => {
    expect(manifest()).toBe(read('scripts/lib/fixtures/latest.json'));
  });

  it('points both Mac architectures at the one universal tarball of that exact version', () => {
    // The versioned URL, never `latest/download/`: this manifest carries the signature of one
    // particular tarball, and a `latest` URL would resolve at download time to whatever was
    // published most recently — a mismatch the app would report as a bad signature.
    const json = JSON.parse(manifest());
    const tarball = `${BASE}/releases/download/v0.2.0/${ASSETS.tarball}`;
    expect(Object.keys(json.platforms).sort()).toEqual(['darwin-aarch64', 'darwin-x86_64']);
    for (const platform of Object.values(json.platforms)) {
      expect(platform).toEqual({ signature: SIG.trim(), url: tarball });
    }
  });

  it('writes pub_date as RFC 3339 in UTC, which is the only format the plugin accepts', () => {
    // `RemoteRelease`'s deserializer rejects anything else outright ("invalid value for
    // `pub_date`"), so a locale-formatted date would fail every check.
    expect(JSON.parse(manifest()).pub_date).toBe('2026-10-14T09:00:00Z');
  });

  it('leaves notes out rather than publishing an empty string', () => {
    const json = JSON.parse(
      formatLatestJson({ version: '0.2.0', notes: '  ', pubDate: new Date(0), base: BASE, signature: SIG }),
    );
    expect('notes' in json).toBe(false);
  });

  it('refuses a signature that is not base64 text, so a wrong file is caught before publishing', () => {
    expect(() =>
      formatLatestJson({ version: '0.2.0', pubDate: new Date(0), base: BASE, signature: 'not base64 at all!' }),
    ).toThrow(/signature/);
  });
});

describe('the installer and the cask', () => {
  it('render the base and the release into the published copies, and nothing else', () => {
    const installer = read('scripts/install.sh');
    const other = 'https://example.com/other-mirror';
    const leaf = 'a'.repeat(40);
    const rendered = renderInstaller(installer, other, leaf);
    expect(rendered).toContain(`DIBS_BASE="\${DIBS_BASE:-${other}}"`);
    expect(rendered).toContain(`DIBS_SIGNER_LEAF="${leaf}"`);
    // Two lines changed — the base and the certificate pin — so the environment override and
    // everything else is untouched.
    const changed = rendered.split('\n').filter((line, i) => line !== installer.split('\n')[i]);
    expect(changed).toHaveLength(2);

    const sha = 'a'.repeat(64);
    const cask = renderCask(read('packaging/homebrew/Casks/dibs.rb'), { version: '0.2.0', sha256: sha, base: other });
    expect(cask).toContain('  version "0.2.0"');
    expect(cask).toContain(`  sha256 "${sha}"`);
    expect(cask).toContain(`  url "${other}/releases/download/v#{version}/${ASSETS.zip}"`);
    // The home page is not where the releases are: it stays the website whatever the base.
    expect(cask).toContain(`  homepage "${HOMEPAGE}"`);
    // The template's `:no_check` is what keeps an unreleased cask installable from a checkout;
    // the published one must pin the checksum Homebrew verifies before the postflight runs.
    expect(cask).not.toMatch(/^\s*sha256 :no_check/m);
  });

  it('refuse to render a template they cannot find their line in, rather than publish it unchanged', () => {
    expect(() => renderInstaller('#!/bin/sh\necho hi\n', BASE, 'a'.repeat(40))).toThrow(/DIBS_BASE/);
    expect(() => renderInstaller(read('scripts/install.sh'), BASE, 'not-a-sha1')).toThrow(/SHA-1/);
    expect(() => renderCask('cask "other" do\nend\n', { version: '0.2.0', sha256: 'a'.repeat(64), base: BASE })).toThrow();
    expect(() =>
      renderCask(read('packaging/homebrew/Casks/dibs.rb'), { version: '0.2.0', sha256: 'nope', base: BASE }),
    ).toThrow(/sha256/);
  });

  it("as committed, pin the certificate release.sh signs with", () => {
    // install.sh checks the download against the full designated requirement — identifier and
    // certificate leaf — not the certificate's name. The leaf is rendered in from release.sh's
    // SIGNER_SHA1 at release time; the committed copy carries the same value, so a checkout's
    // installer and a published one refuse the same things.
    const sha1 = read('scripts/release.sh').match(/^SIGNER_SHA1="([0-9A-F]{40})"$/m)?.[1];
    expect(sha1).toBeDefined();
    expect(read('scripts/install.sh')).toContain(`DIBS_SIGNER_LEAF="${sha1.toLowerCase()}"`);
  });

  it('as committed, already point at the base the app checks', () => {
    // Rendering makes the published copies right whatever the committed ones say. This keeps
    // the committed ones right too, so someone reading the repository, or running the script
    // from a checkout, is sent to the same place as the app.
    expect(read('scripts/install.sh')).toContain(`DIBS_BASE="\${DIBS_BASE:-${BASE}}"`);
    const cask = read('packaging/homebrew/Casks/dibs.rb');
    expect(cask).toContain(`  url "${BASE}/releases/download/v#{version}/${ASSETS.zip}"`);
    expect(cask).toContain(`  homepage "${HOMEPAGE}"`);
  });

  it("the cask's uninstall and zap name only what this app wrote, each by a name of its own", () => {
    // `zap` deletes and `uninstall launchctl:` unloads, so a generic name in either could take
    // another app's files or stop another app's agent. Every entry is named by the bundle id,
    // the fixed login-item label or the product's own name, and the checks below admit nothing
    // else. Not by the product name before 0.5.0, which this test used to accept: that name is a
    // word, the label and file auto-launch gives any app called it, and Homebrew's own catalogue
    // has an unrelated app of that name whose logs, on a case-insensitive volume, the default, are
    // the folder 0.4.1 logged to. Homebrew removes by name, so the cask trashed that app's logs at
    // a zap, and unloaded and deleted any agent of that label at a plain uninstall (review S1, S2).
    const cask = read('packaging/homebrew/Casks/dibs.rb');
    const own = [tauriConf.identifier, tauriConf.productName];
    const zap = /^ {2}zap trash: \[\n([\s\S]*?)\n {2}\]$/m.exec(cask)?.[1];
    expect(zap).toBeDefined();
    const entries = [...zap.matchAll(/^ {4}"([^"]+)",/gm)].map((m) => m[1]);
    expect(entries).toHaveLength(zap.split('\n').length);
    for (const path of entries) {
      const leaf = path.split('/').pop();
      expect(own.some((name) => leaf === name || leaf.startsWith(`${name}.`)), path).toBe(true);
    }
    // One label as a string, or several as an array.
    const labels = /^ {2}uninstall launchctl: (\[[^\]]*\]|"[^"]*"),/m.exec(cask)?.[1];
    expect(labels).toBeDefined();
    for (const label of labels.replace(/^\[|\]$/g, '').split(',').map((l) => l.trim().replace(/^"|"$/g, ''))) {
      expect(own, label).toContain(label);
    }
  });

  it('agree with the bundle about the oldest macOS Dibs runs on', () => {
    // Three spellings of one number: the bundle's LSMinimumSystemVersion, the installer's
    // refusal and Homebrew's `depends_on`. A floor that differs between them is a user who is
    // told "installed" and then cannot open the app, or is refused by one route and not another.
    const floor = tauriConf.bundle.macOS.minimumSystemVersion;
    expect(read('scripts/install.sh')).toContain(`DIBS_MIN_MACOS="${floor}"`);
    // A bare symbol means "this or newer" to a cask; the `">= :x"` string form still works but
    // prints a deprecation warning on every install.
    const cask = read('packaging/homebrew/Casks/dibs.rb');
    expect(cask).toContain(`depends_on macos: :${macosCodename(floor)}\n`);
    expect(cask).not.toMatch(/depends_on macos: "/);
  });
});

describe('the assets', () => {
  it('use the bundle basename and contain no whitespace, so every published name stays literal', () => {
    // The product name is already a safe asset stem. release.sh passes the space-separated list to
    // shasum and gh, so every asset must remain one whitespace-free argument.
    const stem = tauriConf.productName.replaceAll(' ', '-');
    expect(stem).toBe('Dibs');
    expect(ASSETS).toMatchObject({
      zip: `${stem}.zip`,
      dmg: `${stem}.dmg`,
      tarball: `${stem}.app.tar.gz`,
      signature: `${stem}.app.tar.gz.sig`,
    });
    for (const name of RELEASE_ASSETS) expect(name, name).not.toMatch(/\s/);
    expect(HOMEPAGE).toBe('https://ataiva.com/products/dibs/');
  });

  it('are what SHA256SUMS lists, in its order, and what release.sh is handed one by one', () => {
    // The list release.sh sums and uploads (`manifest assets`) and the four names it copies
    // Tauri's files to (`manifest asset <key>`), read through the command line it uses.
    expect(RELEASE_ASSETS).toEqual([
      'Dibs.zip',
      'Dibs.dmg',
      'Dibs.app.tar.gz',
      'Dibs.app.tar.gz.sig',
      'latest.json',
      'install.sh',
    ]);
    const listed = manifestCli('assets');
    expect(listed.stderr).toBe('');
    expect(listed.stdout).toBe(`${RELEASE_ASSETS.join(' ')}\n`);
    expect(listed.stdout.trim().split(' ')).toEqual(RELEASE_ASSETS);
    for (const key of ['zip', 'dmg', 'tarball', 'signature']) {
      expect(manifestCli('asset', key).stdout, key).toBe(`${ASSETS[key]}\n`);
    }
    // A key that is not an asset fails release.sh rather than copying to an empty name.
    expect(manifestCli('asset', 'manifest').status).toBe(1);
    expect(manifestCli('asset').status).toBe(1);
  });

  it("send the updater to this version's Dibs.app.tar.gz, never to latest", () => {
    const json = JSON.parse(formatLatestJson({ version: '0.5.0', pubDate: new Date(0), base: BASE, signature: SIG }));
    for (const platform of Object.values(json.platforms)) {
      expect(platform.url).toBe(`${BASE}/releases/download/v0.5.0/Dibs.app.tar.gz`);
      expect(platform.url).toMatch(/\/v0\.5\.0\/Dibs\.app\.tar\.gz$/);
    }
  });

  it('give the cask Dibs.zip under ao/dibs-homebrew-tap, and it installs the bundle inside it', () => {
    // Rendered from the base the app is built with, as release.sh renders it. The zip holds the
    // bundle by its own name, which is what the cask's `app` and quarantine step must use.
    const cask = renderCask(read('packaging/homebrew/Casks/dibs.rb'), {
      version: '0.5.0',
      sha256: 'a'.repeat(64),
      base: baseFromConfig(tauriConf),
    });
    expect(cask).toContain('  url "https://github.com/ao/dibs-homebrew-tap/releases/download/v#{version}/Dibs.zip"\n');
    expect(cask).toContain(`  app "${tauriConf.productName}.app"\n`);
    expect(cask).toContain(`"{{appdir}}/${tauriConf.productName}.app"`);
  });

  it('a release carries the Dibs assets and nothing under another name', () => {
    // 0.5.1 removes every earlier product name, so a release no longer carries copies of the disk
    // image and the zip under the names before 0.5.0, and release.sh no longer makes them. The
    // regression this catches is one of those copies, or its loop, coming back.
    expect(RELEASE_ASSETS).toEqual(['Dibs.zip', 'Dibs.dmg', 'Dibs.app.tar.gz', 'Dibs.app.tar.gz.sig', 'latest.json', 'install.sh']);
    expect(new Set(RELEASE_ASSETS).size).toBe(RELEASE_ASSETS.length);
    // release.sh takes the list from here and sums every asset, so what it publishes is this list.
    const release = read('scripts/release.sh');
    expect(release).toContain('ASSETS="$(manifest assets)"');
    expect(release).not.toContain('manifest compat');
    expect(release).toContain('shasum -a 256 $ASSETS >SHA256SUMS');
    // Neither the old copies nor the tap's renames file are commands any more.
    for (const command of ['compat', 'renames']) expect(manifestCli(command).status, command).toBe(1);
  });
});

describe('the release overlay', () => {
  it('signs with the identity the installer and the dev build both expect', () => {
    // The Accessibility grant is per signature. The dev build (`scripts/dev-bundle.sh`), the
    // release and the installer's refusal must name one identity, or a tester who used a dev
    // build loses the grant on install — or the installer refuses every real release.
    const identity = releaseConf.bundle.macOS.signingIdentity;
    expect(identity).toBe('Dibs Signing');
    expect(read('scripts/install.sh')).toContain(`DIBS_SIGNER="${identity}"`);
    expect(read('scripts/dev-bundle.sh')).toContain(`IDENTITY="\${DIBS_SIGN_IDENTITY:-${identity}}"`);
  });

  it('changes packaging only, never what the running app reads', () => {
    // `tauri build --config` merges this over tauri.conf.json. A key outside `bundle` here
    // would make the released app behave differently from every build anyone tested.
    expect(Object.keys(releaseConf)).toEqual(['bundle']);
    expect(releaseConf.bundle.createUpdaterArtifacts).toBe(true);
    // Hardened runtime off, matching the build the user runs (`codesign -dvv` reports
    // `flags=0x0(none)` on it). Turning it on is a real change — `osascript` children that drive
    // System Events need `com.apple.security.automation.apple-events` under it — and belongs in
    // a change that can be tested in the signed app, not in a packaging overlay.
    expect(releaseConf.bundle.macOS.hardenedRuntime).toBe(false);
  });

  it('is the only place updater artifacts are switched on', () => {
    // In tauri.conf.json this would make every `tauri build` — including `dev-bundle.sh`'s
    // `--debug` one, which is `./run.sh signed` — fail at the end for want of the updater's
    // private key, which lives on one Mac and is not in the environment of a dev build.
    expect(tauriConf.bundle.createUpdaterArtifacts).toBeUndefined();
    expect(tauriConf.bundle.macOS.signingIdentity).toBeUndefined();
  });
});

describe('the signing certificate', () => {
  // Two throwaway self-signed certificates (keys discarded). The real one is read from the
  // keychain by release.sh and goes through the same function.
  const pem = read('scripts/lib/fixtures/expiry-certs.pem');
  const [first] = pem.match(/-----BEGIN CERTIFICATE-----[\s\S]*?-----END CERTIFICATE-----/g);
  const sha1A = '08D5696CF57C4834781DBC4CF22ACC22F1656D26';
  const sha1B = '821E98D0F526F312BD6F5EF7E4B853E875BC5CB7';
  const notAfter = new Date('2027-10-14T02:37:57Z');
  // B expires a year after A, so picking the wrong certificate gives the wrong date.
  const notAfterB = new Date('2028-10-13T02:44:50Z');
  const days = (n) => n * 24 * 60 * 60 * 1000;

  it('is picked out of the keychain dump by its SHA-1, not by its name', () => {
    expect(first).toBeDefined();
    expect(certificateExpiry(pem, sha1B, new Date(notAfter.getTime() - days(200))).notAfter).toEqual(notAfterB);
    expect(certificateExpiry(pem, sha1A, new Date(notAfter.getTime() - days(200))).notAfter).toEqual(notAfter);
    expect(() => certificateExpiry(pem, '0'.repeat(40), notAfter)).toThrow(/no certificate with SHA-1/);
  });

  it('is fine with more than 90 days left, a warning inside 90, and a refusal once expired', () => {
    // After expiry release.sh cannot sign, and any replacement certificate has a new leaf, which
    // every installed copy refuses as WrongSigner. Ninety days is the time to decide what to do
    // about that, not the day it happens.
    expect(certificateExpiry(pem, sha1A, new Date(notAfter.getTime() - days(91)))).toMatchObject({ verdict: 'ok', daysLeft: 91 });
    expect(certificateExpiry(pem, sha1A, new Date(notAfter.getTime() - days(90)))).toMatchObject({ verdict: 'soon', daysLeft: 90 });
    expect(certificateExpiry(pem, sha1A, new Date(notAfter.getTime() - days(1)))).toMatchObject({ verdict: 'soon', daysLeft: 1 });
    expect(certificateExpiry(pem, sha1A, new Date(notAfter.getTime() + 1000))).toMatchObject({ verdict: 'expired' });
  });
});
