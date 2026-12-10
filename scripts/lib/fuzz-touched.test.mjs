// @vitest-environment node
/**
 * `scripts/lib/fuzz-touched.mjs`: which fuzz targets a release has to fuzz again, from the files
 * changed since the baseline. The map from target to code is written down (it cannot be read off
 * `use` lines: a parser's helpers live in other modules), so the first tests here keep the map and
 * the fuzz crate in step: every target has an entry, every entry is a target, and every path in it
 * exists. A new target without an entry fails here, not silently in a release.
 */
import { existsSync, readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';
import { FUZZ_MAP, dependenciesChanged, touchedTargets } from './fuzz-touched.mjs';

const repo = join(dirname(fileURLToPath(import.meta.url)), '..', '..');
const fuzzManifest = readFileSync(join(repo, 'src-tauri/fuzz/Cargo.toml'), 'utf8');
const declared = [...fuzzManifest.matchAll(/\[\[bin\]\]\s*\nname = "([^"]+)"/g)].map((m) => m[1]).sort();

describe('the map', () => {
  it('has an entry for exactly the targets src-tauri/fuzz/Cargo.toml declares', () => {
    expect(declared.length).toBeGreaterThan(20);
    expect(Object.keys(FUZZ_MAP).sort()).toEqual(declared);
  });

  it('names only code that exists', () => {
    for (const [target, paths] of Object.entries(FUZZ_MAP)) {
      for (const path of paths) {
        const base = join(repo, 'src-tauri/src', path);
        expect(existsSync(`${base}.rs`) || existsSync(base), `${target}: src-tauri/src/${path}`).toBe(true);
      }
    }
  });
});

describe('touchedTargets', () => {
  it('finds the targets over a changed module, as a file or as a directory', () => {
    expect(touchedTargets(['src-tauri/src/actions/calc.rs'])).toEqual(['calc']);
    expect(touchedTargets(['src-tauri/src/actions/structure/table.rs'])).toEqual(['structure']);
    expect(touchedTargets(['src-tauri/src/ai/eventstream.rs'])).toEqual(['eventstream', 'eventstream_roundtrip']);
  });

  it('does not take a module for one whose name it starts', () => {
    // `ai/provider` must not catch `ai/providers.rs`, nor `store/clips` `store/clipsx.rs`.
    expect(touchedTargets(['src-tauri/src/ai/providers.rs'])).toEqual([]);
  });

  it("finds a target whose own source or seeds changed", () => {
    expect(touchedTargets(['src-tauri/fuzz/fuzz_targets/urls.rs', 'src-tauri/fuzz/seeds/calc/one.txt'])).toEqual(['calc', 'urls']);
  });

  it('takes every target when the fuzz crate itself changed, or a dependency did', () => {
    const all = Object.keys(FUZZ_MAP).sort();
    expect(touchedTargets(['src-tauri/fuzz/src/lib.rs'])).toEqual(all);
    expect(touchedTargets(['src-tauri/fuzz/Cargo.lock'])).toEqual(all);
    expect(touchedTargets(['README.md'], { dependencies: true })).toEqual(all);
  });

  it('takes nothing for a change no target reads', () => {
    expect(touchedTargets(['README.md', 'src/ui/List.tsx', 'src-tauri/src/tray.rs'])).toEqual([]);
  });
});

describe('dependenciesChanged', () => {
  const lock = (own, url) => `version = 4

[[package]]
name = "dibs"
version = "${own}"
dependencies = [
 "url",
]

[[package]]
name = "url"
version = "${url}"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "abc${url}"
`;

  it("ignores Dibs's own version bump, which every release makes", () => {
    expect(dependenciesChanged(lock('0.2.1', '2.5.8'), lock('0.2.2', '2.5.8'))).toBe(false);
  });

  it('notices a dependency that moved', () => {
    expect(dependenciesChanged(lock('0.2.1', '2.5.8'), lock('0.2.2', '2.5.9'))).toBe(true);
  });
});
