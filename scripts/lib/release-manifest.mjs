#!/usr/bin/env node
// What `scripts/release.sh` writes, as pure functions with a thin CLI over them.
//
// `release.sh` is the effectful half — it builds, signs, verifies and copies — and every decision
// about *what the published files say* is here, where `release-manifest.test.mjs` can check it
// without a ten-minute build or a signing key. That test is the specification.
//
// ## The base URL is one variable
//
// It is the updater endpoint in `src-tauri/tauri.conf.json`, because that is the one copy of it
// that cannot be changed after a release: it is compiled into every installed app. Everything
// else — where `latest.json` sends the download, the installer's default, the cask's `url` — is
// derived from it here, at release time. Moving the hosting is therefore one edit in
// tauri.conf.json (and a release, so the copies in the field learn the new address).
//
// Usage (each prints to stdout; exit 1 and the reason on stderr otherwise):
//   release-manifest.mjs version      <Cargo.toml> <package.json> <tauri.conf.json>
//   release-manifest.mjs base         <tauri.conf.json>
//   release-manifest.mjs latest-json  <version> <base> <file.sig> <pub-date ISO> [notes file]
//   release-manifest.mjs installer    <install.sh> <base> <signer certificate SHA-1>
//   release-manifest.mjs cert-expiry  <PEM bundle> <certificate SHA-1>
//   release-manifest.mjs cask         <dibs.rb> <version> <sha256> <base>
//   release-manifest.mjs assets       (the names SHA256SUMS lists, in its order)
//   release-manifest.mjs asset <key>  (one of them by its key: zip, dmg, tarball or signature)

import { X509Certificate } from 'node:crypto';
import { readFileSync, realpathSync } from 'node:fs';
import { fileURLToPath } from 'node:url';

/**
 * Dibs's home page, for the cask's `homepage`. Not derived from the release base: where the
 * releases are hosted (`plugins.updater.endpoints[0]`) and where people read about Dibs are
 * two different things, and moving one must not move the other.
 */
export const HOMEPAGE = 'https://ataiva.com/products/dibs/';

/**
 * Release asset names. Fixed rather than versioned, so `<base>/releases/latest/download/<name>`
 * is a stable link for the installer, the README and the app's endpoint alike.
 *
 * `Dibs`: the bundle Tauri builds is `Dibs.app`, and every release asset keeps that basename.
 * None contains whitespace, so GitHub publishes each under the name it was given and release.sh
 * can pass the list safely to `shasum` and `gh release create`.
 */
export const ASSETS = Object.freeze({
  zip: 'Dibs.zip',
  dmg: 'Dibs.dmg',
  tarball: 'Dibs.app.tar.gz',
  signature: 'Dibs.app.tar.gz.sig',
  manifest: 'latest.json',
  sums: 'SHA256SUMS',
  installer: 'install.sh',
});

/** Every file a release publishes and SHA256SUMS lists, in its order. */
export const RELEASE_ASSETS = Object.freeze([
  ASSETS.zip,
  ASSETS.dmg,
  ASSETS.tarball,
  ASSETS.signature,
  ASSETS.manifest,
  ASSETS.installer,
]);

/**
 * The updater targets latest.json lists. One universal tarball serves both, so both keys point
 * at it. tauri-plugin-updater 2.12 looks up `darwin-<arch>-app` and then `darwin-<arch>`
 * (`Updater::get_urls`); the second is enough and is what the brief asked for.
 */
export const UPDATER_TARGETS = Object.freeze(['darwin-aarch64', 'darwin-x86_64']);

const ENDPOINT_SUFFIX = '/releases/latest/download/latest.json';

/** The base URL inside an updater endpoint, or a throw saying why the endpoint is unusable. */
export function baseFromEndpoint(endpoint) {
  if (typeof endpoint !== 'string' || !endpoint.startsWith('https://')) {
    throw new Error(`the updater endpoint must be https: ${endpoint}`);
  }
  // A template variable is the plugin substituting this Mac's version, OS or architecture into
  // the request — the opposite of what the setting's tooltip promises. Refused here as well as
  // in the Rust test, because this is where a release would publish it.
  if (/\{\{|%7B%7B|\?|#/i.test(endpoint)) {
    throw new Error(`the updater endpoint must be a plain URL, with no template or query: ${endpoint}`);
  }
  if (!endpoint.endsWith(ENDPOINT_SUFFIX)) {
    throw new Error(`the updater endpoint must end in ${ENDPOINT_SUFFIX}, so assets can be found beside it: ${endpoint}`);
  }
  const base = endpoint.slice(0, -ENDPOINT_SUFFIX.length);
  if (!/^https:\/\/[^/]+(\/[^/]+)*$/.test(base)) {
    throw new Error(`the updater endpoint's base is not a URL: ${base}`);
  }
  return base;
}

/** The base URL from a parsed tauri.conf.json. Exactly one endpoint, or a throw. */
export function baseFromConfig(conf) {
  const endpoints = conf?.plugins?.updater?.endpoints;
  if (!Array.isArray(endpoints) || endpoints.length !== 1) {
    throw new Error(
      `tauri.conf.json must have exactly one plugins.updater.endpoints entry (it has ${
        Array.isArray(endpoints) ? endpoints.length : 'none'
      }); the release base URL is derived from it`,
    );
  }
  return baseFromEndpoint(endpoints[0]);
}

/**
 * The version being released: `[package] version` in src-tauri/Cargo.toml, the one place it is
 * written. The app reads it through `package_info().version` — which is Cargo.toml's because
 * tauri.conf.json has no `version` — so it is what the bundle, About and the updater all report.
 *
 * Two other files could spell it, and both are checked rather than trusted: package.json (which
 * nothing reads, but which a person bumping the version will find first) must agree, and
 * tauri.conf.json must stay silent, because a version there wins over Cargo.toml in the bundle.
 */
export function releaseVersion({ cargoToml, packageJson, tauriConf }) {
  let section = '';
  let version;
  for (const line of cargoToml.split('\n')) {
    const header = line.match(/^\s*\[([^\]]+)\]\s*$/);
    if (header) {
      section = header[1].trim();
      continue;
    }
    const value = section === 'package' ? line.match(/^\s*version\s*=\s*"([^"]+)"/) : null;
    if (value) {
      version = value[1];
      break;
    }
  }
  if (version === undefined) throw new Error('src-tauri/Cargo.toml has no [package] version');
  if (packageJson?.version !== version) {
    throw new Error(
      `src-tauri/Cargo.toml says ${version} and package.json says ${packageJson?.version}. ` +
        'Cargo.toml is the version (the app reads it); set package.json to match.',
    );
  }
  if (tauriConf?.version !== undefined) {
    throw new Error(
      `src-tauri/tauri.conf.json has "version": "${tauriConf.version}", which would override ` +
        "Cargo.toml's in the bundle. Remove it.",
    );
  }
  return version;
}

/** A release asset's permanent URL: the versioned one, never `latest/`. */
export function assetUrl(base, version, name) {
  return `${base}/releases/download/v${version}/${name}`;
}

/** RFC 3339, UTC, whole seconds — `RemoteRelease` refuses anything it cannot parse as RFC 3339. */
function rfc3339(date) {
  if (!(date instanceof Date) || Number.isNaN(date.getTime())) throw new Error(`not a date: ${date}`);
  return date.toISOString().replace(/\.\d{3}Z$/, 'Z');
}

/**
 * latest.json, as text with a trailing newline.
 *
 * `signature` is the `.sig` file's contents: base64 of a minisign box, which is what the plugin
 * base64-decodes and hands to `minisign-verify`. It is checked to be base64 here so that pointing
 * this at the wrong file fails the release rather than every installed copy's update.
 */
export function formatLatestJson({ version, notes, pubDate, base, signature }) {
  if (!/^\d+\.\d+\.\d+([-+][0-9A-Za-z.-]+)?$/.test(version)) throw new Error(`not a version: ${version}`);
  const sig = String(signature).trim();
  if (sig === '' || !/^[A-Za-z0-9+/]+={0,2}$/.test(sig)) {
    throw new Error('the signature is not base64 text — is that the .sig file tauri build wrote?');
  }
  const url = assetUrl(base, version, ASSETS.tarball);
  const manifest = { version };
  if (typeof notes === 'string' && notes.trim() !== '') manifest.notes = notes.trim();
  manifest.pub_date = rfc3339(pubDate);
  manifest.platforms = Object.fromEntries(UPDATER_TARGETS.map((target) => [target, { signature: sig, url }]));
  return `${JSON.stringify(manifest, null, 2)}\n`;
}

/** Replace exactly one line matched by `pattern`, or throw naming what was looked for. */
function replaceOneLine(text, pattern, replacement, what) {
  const lines = text.split('\n');
  const hits = lines.flatMap((line, i) => (pattern.test(line) ? [i] : []));
  if (hits.length !== 1) {
    throw new Error(`expected exactly one ${what} line, found ${hits.length} — was the template edited?`);
  }
  lines[hits[0]] = replacement;
  return lines.join('\n');
}

/**
 * install.sh with its default base set to `base` and its certificate pin set to `signerSha1`.
 *
 * The pin is the leaf of the designated requirement the installer checks the download against
 * (`identifier "com.ataiva.dibs" and certificate leaf = H"<sha1>"`) — release.sh's SIGNER_SHA1,
 * the same certificate every installed copy's grant and updater are pinned to. The
 * `DIBS_BASE` override still wins; the pin has no override.
 */
export function renderInstaller(text, base, signerSha1) {
  if (!/^[0-9A-Fa-f]{40}$/.test(String(signerSha1))) throw new Error(`not a certificate SHA-1: ${signerSha1}`);
  const withBase = replaceOneLine(
    text,
    /^DIBS_BASE="\$\{DIBS_BASE:-[^}]*\}"$/,
    `DIBS_BASE="\${DIBS_BASE:-${base}}"`,
    'DIBS_BASE default',
  );
  return replaceOneLine(
    withBase,
    /^DIBS_SIGNER_LEAF="[0-9a-f]{40}"$/,
    `DIBS_SIGNER_LEAF="${signerSha1.toLowerCase()}"`,
    'DIBS_SIGNER_LEAF',
  );
}

/** How long the signing certificate has left, from a `security find-certificate -p` dump. */
const WARN_DAYS = 90;

/**
 * The certificate in `pemText` whose SHA-1 is `sha1`, its expiry, and a verdict:
 * `ok`, `soon` (90 days or fewer left) or `expired`.
 *
 * Picked by SHA-1, not by name: the keychain can hold more than one "Dibs Signing", and only one
 * of them is the certificate every installed copy trusts. Why expiry matters so much here is in
 * docs/distribution.md: after it, release.sh cannot sign, and a replacement certificate has a
 * new leaf that every installed copy refuses.
 */
export function certificateExpiry(pemText, sha1, now) {
  const want = String(sha1).replace(/:/g, '').toUpperCase();
  const blocks = String(pemText).match(/-----BEGIN CERTIFICATE-----[\s\S]*?-----END CERTIFICATE-----/g) ?? [];
  const cert = blocks.map((block) => new X509Certificate(block)).find((c) => c.fingerprint.replace(/:/g, '') === want);
  if (cert === undefined) throw new Error(`no certificate with SHA-1 ${want} among ${blocks.length}`);
  const notAfter = new Date(cert.validTo);
  const daysLeft = Math.floor((notAfter.getTime() - now.getTime()) / (24 * 60 * 60 * 1000));
  const verdict = notAfter.getTime() <= now.getTime() ? 'expired' : daysLeft <= WARN_DAYS ? 'soon' : 'ok';
  return { notAfter, daysLeft, verdict };
}

/** The cask with this release's version, the zip's SHA-256, the base in its URL and the home page. */
export function renderCask(text, { version, sha256, base }) {
  if (!/^[0-9a-f]{64}$/.test(sha256)) throw new Error(`not a sha256: ${sha256}`);
  let out = replaceOneLine(text, /^ {2}version "[^"]*"$/, `  version "${version}"`, 'cask version');
  out = replaceOneLine(out, /^ {2}sha256 (:no_check|"[0-9a-f]{64}")$/, `  sha256 "${sha256}"`, 'cask sha256');
  out = replaceOneLine(
    out,
    /^ {2}url "[^"]*\/releases\/download\/v#\{version\}\/[^"]+"$/,
    `  url "${base}/releases/download/v#{version}/${ASSETS.zip}"`,
    'cask url',
  );
  return replaceOneLine(out, /^ {2}homepage "[^"]*"$/, `  homepage "${HOMEPAGE}"`, 'cask homepage');
}

/** Homebrew's symbol for a macOS major version, for `depends_on macos:`. */
export function macosCodename(version) {
  const major = Number.parseInt(String(version).split('.')[0] ?? '', 10);
  const names = { 11: 'big_sur', 12: 'monterey', 13: 'ventura', 14: 'sonoma', 15: 'sequoia', 26: 'tahoe' };
  const name = names[major];
  if (name === undefined) throw new Error(`no Homebrew codename known for macOS ${version}`);
  return name;
}

function main(argv) {
  const [command, ...args] = argv;
  switch (command) {
    case 'version': {
      const [cargoToml, packageJson, tauriConf] = args;
      return `${releaseVersion({
        cargoToml: readFileSync(cargoToml, 'utf8'),
        packageJson: JSON.parse(readFileSync(packageJson, 'utf8')),
        tauriConf: JSON.parse(readFileSync(tauriConf, 'utf8')),
      })}\n`;
    }
    case 'base': {
      const [conf] = args;
      return `${baseFromConfig(JSON.parse(readFileSync(conf, 'utf8')))}\n`;
    }
    case 'latest-json': {
      const [version, base, sigFile, pubDate, notesFile] = args;
      return formatLatestJson({
        version,
        base,
        signature: readFileSync(sigFile, 'utf8'),
        pubDate: new Date(pubDate),
        notes: notesFile ? readFileSync(notesFile, 'utf8') : undefined,
      });
    }
    case 'installer': {
      const [installer, base, signerSha1] = args;
      return renderInstaller(readFileSync(installer, 'utf8'), base, signerSha1);
    }
    case 'cert-expiry': {
      // Prints `<verdict> <days left> <notAfter ISO>`, for release.sh to read with `read`.
      const [pemFile, sha1] = args;
      const { verdict, daysLeft, notAfter } = certificateExpiry(readFileSync(pemFile, 'utf8'), sha1, new Date());
      return `${verdict} ${daysLeft} ${notAfter.toISOString()}\n`;
    }
    case 'cask': {
      const [cask, version, sha256, base] = args;
      return renderCask(readFileSync(cask, 'utf8'), { version, sha256, base });
    }
    case 'assets':
      return `${RELEASE_ASSETS.join(' ')}\n`;
    case 'asset': {
      // One name, for release.sh to copy Tauri's file to, so the script spells none of them.
      const [key] = args;
      if (!['zip', 'dmg', 'tarball', 'signature'].includes(key)) {
        throw new Error(`no asset ${key ?? '(none)'}: one of zip, dmg, tarball, signature`);
      }
      return `${ASSETS[key]}\n`;
    }
    default:
      throw new Error(`unknown command ${command ?? '(none)'} — see the header of this file`);
  }
}

/**
 * Whether this module is the program being run. Compared as resolved paths: the old
 * `import.meta.url === \`file://${process.argv[1]}\`` was false whenever the path held a space or
 * any character a URL escapes, and the script then did nothing and exited 0 — which release.sh
 * would have read as success (`entry-point.test.mjs`).
 */
function isEntryPoint() {
  if (!process.argv[1]) return false;
  try {
    return realpathSync(process.argv[1]) === realpathSync(fileURLToPath(import.meta.url));
  } catch {
    return false;
  }
}

if (isEntryPoint()) {
  try {
    process.stdout.write(main(process.argv.slice(2)));
  } catch (error) {
    console.error(`release-manifest: ${error instanceof Error ? error.message : String(error)}`);
    process.exit(1);
  }
}
