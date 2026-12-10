#!/usr/bin/env node
// Verify a Tauri updater signature (`<file>.sig`) against a Tauri updater public key, the same
// way the installed app will — so `scripts/release.sh` can refuse a release that every copy of
// Dibs in the field would reject.
//
// ## Why this exists rather than trusting the build
//
// `tauri build` signs the updater tarball with whatever `TAURI_SIGNING_PRIVATE_KEY` it is handed,
// and when that key does not match `plugins.updater.pubkey` it prints a WARNING and carries on
// (tauri-cli 2.11.4, `src/bundle.rs` — "won't be accepted at runtime when performing update").
// The release would publish, every installed copy would download it, fail the signature check
// and stay on the old version, and nobody would find out until somebody asked why a fix never
// arrived. A warning in a 2,000-line build log is not a gate; this is.
//
// ## The format (minisign, as tauri-plugin-updater's `minisign-verify` reads it)
//
// Both the key and the signature are base64 of a small text "box":
//
//   untrusted comment: minisign public key: F017E87B326B7C90
//   <base64: "Ed" | key id (8 bytes) | Ed25519 public key (32 bytes)>
//
//   untrusted comment: signature from tauri secret key
//   <base64: "ED" | key id (8) | Ed25519 signature (64) over BLAKE2b-512(file)>
//   trusted comment: timestamp:…\tfile:…
//   <base64: Ed25519 signature (64) over signature (64) || trusted comment bytes>
//
// "ED" is minisign's pre-hashed mode (what the Tauri CLI produces); "Ed" signs the raw bytes.
// Both are accepted here because `minisign-verify` accepts both. The second, "global" signature
// is what makes the trusted comment trustworthy, so it is checked too — a signature whose
// comment had been edited must fail here exactly as it would in the app.
//
// Usage: node scripts/lib/minisign-verify.mjs <pubkey: base64 string or path> <file> <file.sig>
// Exit 0 and one line on stdout when valid; exit 1 and the reason on stderr otherwise.

import { createHash, createPublicKey, verify } from 'node:crypto';
import { existsSync, readFileSync, realpathSync } from 'node:fs';
import { fileURLToPath } from 'node:url';

// The DER prefix that turns 32 raw Ed25519 public-key bytes into an SPKI structure Node accepts.
const ED25519_SPKI_PREFIX = Buffer.from('302a300506032b6570032100', 'hex');

/** A key or a signature: base64 text, either given directly or as the contents of a file. */
function readBase64Box(arg) {
  const text = existsSync(arg) ? readFileSync(arg, 'utf8') : arg;
  return Buffer.from(text.trim(), 'base64').toString('utf8');
}

function boxLines(box, what) {
  const lines = box.split('\n').map((line) => line.replace(/\r$/, ''));
  if (!lines[0]?.startsWith('untrusted comment:')) {
    throw new Error(`${what} does not start with "untrusted comment:" — is it base64 of a minisign box?`);
  }
  return lines;
}

export function parsePublicKey(arg) {
  const lines = boxLines(readBase64Box(arg), 'the public key');
  const raw = Buffer.from(lines[1] ?? '', 'base64');
  if (raw.length !== 42 || raw.subarray(0, 2).toString('latin1') !== 'Ed') {
    throw new Error(`the public key is ${raw.length} bytes with algorithm "${raw.subarray(0, 2).toString('latin1')}"; expected 42 bytes, "Ed"`);
  }
  return { keyId: raw.subarray(2, 10), key: raw.subarray(10, 42) };
}

export function parseSignature(arg) {
  const lines = boxLines(readBase64Box(arg), 'the signature');
  const raw = Buffer.from(lines[1] ?? '', 'base64');
  const algorithm = raw.subarray(0, 2).toString('latin1');
  if (raw.length !== 74 || (algorithm !== 'ED' && algorithm !== 'Ed')) {
    throw new Error(`the signature is ${raw.length} bytes with algorithm "${algorithm}"; expected 74 bytes, "ED" or "Ed"`);
  }
  const trustedLine = lines[2] ?? '';
  if (!trustedLine.startsWith('trusted comment: ')) {
    throw new Error('the signature has no "trusted comment:" line');
  }
  const globalSignature = Buffer.from(lines[3] ?? '', 'base64');
  if (globalSignature.length !== 64) {
    throw new Error(`the global signature is ${globalSignature.length} bytes; expected 64`);
  }
  return {
    algorithm,
    keyId: raw.subarray(2, 10),
    signature: raw.subarray(10, 74),
    trustedComment: trustedLine.slice('trusted comment: '.length),
    globalSignature,
  };
}

/** Throws with the reason when `data` is not signed by `publicKey`; returns the trusted comment. */
export function verifyMinisign(publicKeyArg, data, signatureArg) {
  const pk = parsePublicKey(publicKeyArg);
  const sig = parseSignature(signatureArg);
  const hex = (bytes) => Buffer.from(bytes).reverse().toString('hex').toUpperCase();

  if (!pk.keyId.equals(sig.keyId)) {
    throw new Error(
      `signed by key ${hex(sig.keyId)}, but the app trusts key ${hex(pk.keyId)} — ` +
        'every installed copy of Dibs would refuse this update',
    );
  }

  const key = createPublicKey({
    key: Buffer.concat([ED25519_SPKI_PREFIX, pk.key]),
    format: 'der',
    type: 'spki',
  });
  const message = sig.algorithm === 'ED' ? createHash('blake2b512').update(data).digest() : data;
  if (!verify(null, message, key, sig.signature)) {
    throw new Error('the signature does not match the file — it was altered, or this .sig belongs to another file');
  }
  const global = Buffer.concat([sig.signature, Buffer.from(sig.trustedComment, 'utf8')]);
  if (!verify(null, global, key, sig.globalSignature)) {
    throw new Error('the trusted comment does not match its signature — the .sig was edited');
  }
  return { keyId: hex(pk.keyId), trustedComment: sig.trustedComment };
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
  const [publicKeyArg, file, signatureFile] = process.argv.slice(2);
  if (!publicKeyArg || !file || !signatureFile) {
    console.error('usage: minisign-verify.mjs <pubkey base64|path> <file> <file.sig>');
    process.exit(2);
  }
  try {
    const { keyId, trustedComment } = verifyMinisign(publicKeyArg, readFileSync(file), signatureFile);
    console.log(`signature ok — key ${keyId}, ${trustedComment.replace(/\t/g, ', ')}`);
  } catch (error) {
    console.error(`signature REJECTED: ${error instanceof Error ? error.message : String(error)}`);
    process.exit(1);
  }
}
