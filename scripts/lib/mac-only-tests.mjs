#!/usr/bin/env node
/**
 * mac-only-tests.mjs — the library tests only the Mac can run: those `cargo test --lib -- --list`
 * prints on the Mac and the EC2 Linux run (`rust.json`, from baseline-record.sh) does not have.
 *
 *   node scripts/lib/mac-only-tests.mjs MAC_LIST_FILE LINUX_RUST_JSON     one name per line
 *
 * Worked out rather than written down, so `platform::macos`, the files and shell Mac paths and the
 * Swift bridge's tests are all in the Mac's run, and a new one is the day it is written.
 */
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';

/** The test names in libtest's `--list` output (`name: test`); benchmarks are not tests. */
export function parseTestList(text) {
  const names = [];
  for (const line of text.split('\n')) {
    const m = /^(\S+): test$/.exec(line.trim());
    if (m) names.push(m[1]);
  }
  return names;
}

/** The Mac's library tests that the Linux record's `src/lib.rs` binary did not have, sorted. */
export function macOnly(macNames, linuxRust) {
  const prefix = 'src/lib.rs | ';
  const linux = new Set(
    Object.keys(linuxRust.tests)
      .filter((id) => id.startsWith(prefix))
      .map((id) => id.slice(prefix.length)),
  );
  return [...new Set(macNames)].filter((name) => !linux.has(name)).sort();
}

function main([listFile, rustJson]) {
  if (!listFile || !rustJson) {
    console.error('usage: mac-only-tests.mjs MAC_LIST_FILE LINUX_RUST_JSON');
    return 2;
  }
  const names = macOnly(parseTestList(readFileSync(listFile, 'utf8')), JSON.parse(readFileSync(rustJson, 'utf8')));
  if (names.length > 0) console.log(names.join('\n'));
  return 0;
}

if (process.argv[1] && fileURLToPath(import.meta.url) === process.argv[1]) process.exit(main(process.argv.slice(2)));
