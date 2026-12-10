// @vitest-environment node
/**
 * `scripts/lib/target-sweep.mjs`: which units of a cargo target directory recent builds used, read
 * from cargo's own messages, and the rest deleted — never a unit a build named, never anything
 * younger than the minimum age, never before every required kind of build has been recorded.
 */
import { existsSync, linkSync, mkdirSync, mkdtempSync, readdirSync, rmSync, utimesSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { afterEach, beforeEach, describe, expect, it } from 'vitest';
import { LIVE, apply, hashOf, liveSet, locate, pathsFromMessages, plan, record } from './target-sweep.mjs';

const A = '0123456789abcdef';
const B = 'fedcba9876543210';
const C = '00112233445566ff';
const DAY = 86400e3;

let target;
const at = (...p) => join(target, ...p);
function put(rel, ageDays = 3) {
  const path = at(rel);
  mkdirSync(join(path, '..'), { recursive: true });
  writeFileSync(path, 'x'.repeat(100));
  const t = (Date.now() - ageDays * DAY) / 1000;
  utimesSync(path, t, t);
  return path;
}
function age(rel, ageDays) {
  const t = (Date.now() - ageDays * DAY) / 1000;
  utimesSync(at(rel), t, t);
}
const artifact = (filenames, executable = null) =>
  JSON.stringify({ reason: 'compiler-artifact', filenames, executable, fresh: true });
const script = (outDir) => JSON.stringify({ reason: 'build-script-executed', out_dir: outDir });

beforeEach(() => {
  target = mkdtempSync(join(tmpdir(), 'target-sweep-'));
  writeFileSync(at('CACHEDIR.TAG'), 'Signature: 8a477f597d28d172789f06886806bc55\n');
});
afterEach(() => rmSync(target, { recursive: true, force: true }));

describe('hashOf and locate', () => {
  it('reads the unit hash from every shape of name cargo gives a unit', () => {
    expect(hashOf(`libserde-${A}.rlib`)).toBe(A);
    expect(hashOf(`libserde-${A}.rmeta`)).toBe(A);
    expect(hashOf(`privacy-${A}`)).toBe(A);
    expect(hashOf(`dibs_lib-${A}.dibs_lib.5d1e2b3c-cgu.07.rcgu.o`)).toBe(A);
    expect(hashOf(`dibs-${A}.dSYM`)).toBe(A);
    expect(hashOf(`dibs-${A}`)).toBe(A);
    expect(hashOf('dibs')).toBeNull();
    expect(hashOf('libdibs_lib.rlib')).toBeNull();
    expect(hashOf('.cargo-lock')).toBeNull();
  });

  it('places a path in its profile directory, triple included', () => {
    expect(locate(target, at('debug', 'deps', `libfoo-${A}.rlib`))).toMatchObject({ profile: 'debug', hash: A });
    expect(locate(target, at('debug', 'build', `dibs-${A}`, 'out'))).toMatchObject({ profile: 'debug', hash: A });
    expect(locate(target, at('aarch64-apple-darwin', 'release', 'deps', `libfoo-${A}.rlib`))).toMatchObject({
      profile: 'aarch64-apple-darwin/release',
      hash: A,
    });
    expect(locate(target, at('debug', 'dibs'))).toMatchObject({ profile: 'debug', hash: null });
    expect(locate(target, '/elsewhere/debug/deps/x')).toBeNull();
  });
});

describe('liveSet', () => {
  it('names every unit of the build: artifacts, executables, build-script runs, and copies by inode', () => {
    put(`debug/deps/libserde-${A}.rlib`);
    const exe = put(`debug/deps/dibs-${B}`);
    mkdirSync(at('debug'), { recursive: true });
    linkSync(exe, at('debug', 'dibs'));
    const text = [
      'not json',
      artifact([at('debug', 'deps', `libserde-${A}.rlib`), at('debug', 'deps', `libserde-${A}.rmeta`)]),
      artifact([at('debug', 'dibs')], at('debug', 'dibs')),
      script(at('debug', 'build', `dibs-${C}`, 'out')),
      JSON.stringify({ reason: 'compiler-message', message: {} }),
      JSON.stringify({ reason: 'build-finished', success: true }),
    ].join('\n');
    expect(pathsFromMessages(text)).toHaveLength(5);
    expect(liveSet(target, text)).toEqual({ profiles: ['debug'], hashes: [C, A, B].sort() });
  });
});

describe('plan', () => {
  function stale() {
    // A: live. B: an older build of the same crate. C: a dependency nobody names any more.
    put(`debug/deps/libdibs_lib-${A}.rlib`);
    put(`debug/deps/libdibs_lib-${B}.rlib`);
    put(`debug/deps/dibs_lib-${B}.d`);
    put(`debug/deps/dibs_lib-${B}.cgu.01.rcgu.o`);
    put(`debug/.fingerprint/dibs-${B}/lib-dibs_lib`);
    put(`debug/build/dibs-${B}/out/x`);
    put(`debug/deps/libold-${C}.rlib`);
    put(`debug/incremental/dibs_lib-1x2y3z/s-abc/dep-graph.bin`);
    put('debug/.cargo-lock');
    put(`release/deps/libdibs_lib-${B}.rlib`);
  }
  const liveA = (label, ageDays = 0) => {
    const text = artifact([at('debug', 'deps', `libdibs_lib-${A}.rlib`)]);
    return record(target, label, text, Date.now() - ageDays * DAY);
  };

  it('refuses with no live set, and with a required kind of build missing', () => {
    stale();
    expect(plan(target)).toMatchObject({ ok: false, remove: [] });
    liveA('test');
    expect(plan(target, { require: ['clippy', 'test'] })).toMatchObject({
      ok: false,
      reason: expect.stringContaining('clippy'),
    });
  });

  it('deletes what no recent live set names, in the profiles they name, and keeps the rest', () => {
    stale();
    liveA('test');
    liveA('clippy');
    const p = plan(target, { require: ['clippy', 'test'] });
    expect(p.ok).toBe(true);
    const removed = p.remove.map((r) => r.path.slice(target.length + 1)).sort();
    expect(removed).toEqual(
      [
        `debug/.fingerprint/dibs-${B}`,
        `debug/build/dibs-${B}`,
        `debug/deps/libdibs_lib-${B}.rlib`,
        `debug/deps/libold-${C}.rlib`,
        `debug/deps/dibs_lib-${B}.cgu.01.rcgu.o`,
        `debug/deps/dibs_lib-${B}.d`,
        'debug/incremental/dibs_lib-1x2y3z',
      ].sort(),
    );
    expect(p.bytes).toBeGreaterThan(0);
    apply(p);
    expect(existsSync(at('debug', 'deps', `libdibs_lib-${A}.rlib`))).toBe(true);
    expect(existsSync(at('debug', '.cargo-lock'))).toBe(true);
    // No live set names release/, so nothing there is judged.
    expect(existsSync(at('release', 'deps', `libdibs_lib-${B}.rlib`))).toBe(true);
    expect(existsSync(at('debug', 'deps', `libold-${C}.rlib`))).toBe(false);
  });

  it('never touches what was written within the minimum age, live or not', () => {
    stale();
    age(`debug/deps/libold-${C}.rlib`, 0);
    liveA('test');
    const removed = plan(target).remove.map((r) => r.path);
    expect(removed).not.toContain(at('debug', 'deps', `libold-${C}.rlib`));
    expect(removed).toContain(at('debug', 'deps', `libdibs_lib-${B}.rlib`));
  });

  it('forgets live sets older than the window, and the units only they named', () => {
    stale();
    liveA('test');
    const old = record(target, 'test', artifact([at('debug', 'deps', `libold-${C}.rlib`)]), Date.now() - 9 * DAY);
    const p = plan(target, { days: 7 });
    expect(p.remove.map((r) => r.path)).toContain(old.file);
    expect(p.remove.map((r) => r.path)).toContain(at('debug', 'deps', `libold-${C}.rlib`));
    // Within the window it keeps the unit alive.
    expect(plan(target, { days: 10 }).remove.map((r) => r.path)).not.toContain(at('debug', 'deps', `libold-${C}.rlib`));
  });

  it('refuses to record a build that names nothing in this target', () => {
    expect(() => record(target, 'test', artifact(['/elsewhere/debug/deps/libx-0123456789abcdef.rlib']))).toThrow();
    expect(existsSync(at(LIVE)) ? readdirSync(at(LIVE)) : []).toEqual([]);
  });
});
