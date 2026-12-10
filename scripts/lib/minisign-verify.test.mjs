// @vitest-environment node
/**
 * The release gate's signature check, against fixtures signed with a throwaway key.
 *
 * `scripts/release.sh` runs `minisign-verify.mjs` over the updater tarball before it prints a
 * publish command, because `tauri build` only *warns* when the signing key does not match the
 * app's public key — and a release signed by the wrong key is one every installed copy
 * downloads, refuses and stays behind on, with nothing on anyone's screen until somebody asks
 * why a fix never arrived. So the property that matters is that this refuses everything the
 * app's own `minisign-verify` crate refuses, and the tests are each such refusal.
 *
 * The fixtures (`fixtures/trusted.pub`, `untrusted.pub`, `payload.txt.sig`) are in the Tauri
 * CLI's format — the signature box says "signature from tauri secret key" and its trusted
 * comment is the CLI's `timestamp:…\tfile:…` — under two throwaway keys, `261EFE7170EA72EF` and
 * `29F112AEA99301E4`. Neither is the real updater key (`F017E87B326B7C90`, public half in
 * `src-tauri/tauri.conf.json`), so nothing here is signed by it.
 */
import { readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';
import { parsePublicKey, verifyMinisign } from './minisign-verify.mjs';

const here = dirname(fileURLToPath(import.meta.url));
const fixture = (name) => join(here, 'fixtures', name);
const payload = readFileSync(fixture('payload.txt'));

/** The `.sig` with its trusted comment replaced, re-encoded the way Tauri writes it. */
function withTrustedComment(comment) {
  const box = Buffer.from(readFileSync(fixture('payload.txt.sig'), 'utf8').trim(), 'base64').toString('utf8');
  const edited = box.replace(/^trusted comment: .*$/m, `trusted comment: ${comment}`);
  expect(edited).not.toBe(box);
  return Buffer.from(edited, 'utf8').toString('base64');
}

describe('the updater signature check', () => {
  it('accepts a file signed by the key it is given, and says which key and file', () => {
    const result = verifyMinisign(fixture('trusted.pub'), payload, fixture('payload.txt.sig'));
    expect(result.keyId).toBe('261EFE7170EA72EF');
    expect(result.trustedComment).toMatch(/\tfile:payload\.txt$/);
  });

  it('refuses a signature by another key, naming both, because that is the mistake to diagnose', () => {
    expect(() => verifyMinisign(fixture('untrusted.pub'), payload, fixture('payload.txt.sig'))).toThrow(
      /signed by key 261EFE7170EA72EF, but the app trusts key 29F112AEA99301E4/,
    );
  });

  it('refuses a file that changed after it was signed', () => {
    const altered = Buffer.from(payload);
    altered[0] ^= 0x01;
    expect(() => verifyMinisign(fixture('trusted.pub'), altered, fixture('payload.txt.sig'))).toThrow(
      /does not match the file/,
    );
  });

  it('refuses a signature whose trusted comment was edited, as the app would', () => {
    // The trusted comment is covered by minisign's second, "global" signature. The plugin reads
    // the release version out of it (`verify_signed_version`), so an editable comment would be
    // an editable version.
    expect(() =>
      verifyMinisign(fixture('trusted.pub'), payload, withTrustedComment('timestamp:0\tfile:payload.txt')),
    ).toThrow(/trusted comment does not match/);
  });

  it('reads the public key the app actually ships with', () => {
    // Not a signature check — there is nothing signed by the real key in this repository — but
    // the shape release.sh will hand to this script on the day, so a key pasted with a stray
    // newline or the wrong base64 fails here rather than after a ten-minute build.
    const conf = JSON.parse(readFileSync(join(here, '..', '..', 'src-tauri', 'tauri.conf.json'), 'utf8'));
    const key = parsePublicKey(conf.plugins.updater.pubkey);
    expect(Buffer.from(key.keyId).reverse().toString('hex').toUpperCase()).toBe('F017E87B326B7C90');
    expect(key.key).toHaveLength(32);
  });
});
