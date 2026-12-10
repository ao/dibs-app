#!/usr/bin/env node
/**
 * target-sweep.mjs — keep what recent builds in a cargo target directory used, and delete the rest.
 *
 *   node scripts/lib/target-sweep.mjs record TARGET LABEL [FILE]
 *       Read cargo's `--message-format=json` output (FILE, or stdin) and write the unit hashes it
 *       names to TARGET/.dibs-live/<ms>-<LABEL>.json: one "live set".
 *
 *   node scripts/lib/target-sweep.mjs sweep TARGET [--days N] [--require a,b] [--min-age-minutes M]
 *                                              [--dry-run]
 *       Delete every unit no live set of the last N days (default 7) names: its files in deps/ and
 *       examples/, and its directories in build/ and .fingerprint/, in each profile directory a live
 *       set names. Delete incremental/ too: the targets this is for build with CARGO_INCREMENTAL=0.
 *       Refuses (exit 3, nothing deleted) unless, for each label in --require, a live set of the last
 *       N days carries it — so a target whose clippy units nobody has recorded yet does not lose them
 *       to a sweep after a test run. Nothing modified in the last M minutes (default 60) is touched.
 *
 * Why the lists come from cargo: a stale artifact and a fresh one look the same on disk. Cargo
 * leaves every older build of a unit where it was — a version bump, a Cargo.lock change, a profile
 * or feature change each start a new set and never delete the last — so a target directory only
 * grows. Modification times cannot tell a unit nobody uses from a dependency built months ago and
 * used every day, and access times cannot either (on macOS a read updates atime only when it is
 * older than mtime, measured 2026-10-29). Cargo's `compiler-artifact` and `build-script-executed`
 * messages name every unit of a build, the fresh ones included, so the build's own JSON output
 * (`--message-format=json-render-diagnostics`, which still renders diagnostics on stderr) lists
 * exactly what it needs. Not a replay afterwards: a clippy command and any other cargo command
 * recompile dibs's build script in turn (clippy compiles it with clippy-driver), so a replay
 * rebuilds what it was meant to list.
 *
 * A unit is `<name>-<16 hex>` in every place cargo keeps it: `deps/libfoo-<h>.rlib`,
 * `deps/foo-<h>` (a test binary), `deps/foo-<h>.<cgu>.rcgu.o`, `build/<pkg>-<h>/`,
 * `.fingerprint/<pkg>-<h>/`, `examples/foo-<h>`. A path cargo reports without a hash (the binary it
 * copies up to `debug/dibs`) is the same file as one with, so it is matched by inode.
 */
import { existsSync, lstatSync, mkdirSync, readdirSync, readFileSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { basename, join, relative, resolve, sep } from 'node:path';
import { fileURLToPath } from 'node:url';

const HASH = /-([0-9a-f]{16})(?=\.|$)/;
const UNIT_DIRS = ['deps', 'build', '.fingerprint', 'examples'];
const LIVE_DIR = '.dibs-live';

/** The unit hash in an entry's name, or null: `libfoo-0123456789abcdef.rlib` → `0123456789abcdef`. */
export function hashOf(name) {
  const m = HASH.exec(name);
  return m ? m[1] : null;
}

/**
 * The profile directory a path is in, relative to TARGET (`debug`, `release`,
 * `aarch64-apple-darwin/release`), and the unit hash it names, if any. A path outside TARGET is null.
 */
export function locate(target, path) {
  const rel = relative(target, path);
  if (rel === '' || rel.startsWith('..') || rel.startsWith(sep)) return null;
  const parts = rel.split(sep);
  const at = parts.findIndex((p) => UNIT_DIRS.includes(p));
  if (at < 1) return { profile: parts.slice(0, -1).join('/'), hash: null, path };
  const profile = parts.slice(0, at).join('/');
  // build/<pkg>-<h>/out/..., .fingerprint/<pkg>-<h>/...: the unit is the directory under the kind.
  const entry = parts[at + 1] ?? '';
  return { profile, hash: hashOf(entry), path };
}

/** Every path cargo's JSON messages name for a unit of this build. */
export function pathsFromMessages(text) {
  const paths = [];
  for (const line of text.split('\n')) {
    if (!line.startsWith('{')) continue;
    let m;
    try {
      m = JSON.parse(line);
    } catch {
      continue;
    }
    if (m.reason === 'compiler-artifact') {
      for (const f of m.filenames ?? []) paths.push(f);
      if (m.executable) paths.push(m.executable);
    } else if (m.reason === 'build-script-executed' && m.out_dir) {
      paths.push(m.out_dir);
    }
  }
  return paths;
}

/** (dev:ino) → hash, for every hashed file directly in DIR. */
function inodes(dir) {
  const map = new Map();
  if (!existsSync(dir)) return map;
  for (const name of readdirSync(dir)) {
    const h = hashOf(name);
    if (h === null) continue;
    try {
      const st = lstatSync(join(dir, name));
      if (st.isFile()) map.set(`${st.dev}:${st.ino}`, h);
    } catch {
      // gone between the listing and the stat
    }
  }
  return map;
}

/** { profiles: [...], hashes: [...] } for the units cargo's messages name inside TARGET. */
export function liveSet(target, text) {
  const profiles = new Set();
  const hashes = new Set();
  const byInode = new Map();
  for (const path of pathsFromMessages(text)) {
    const at = locate(target, path);
    if (at === null) continue;
    profiles.add(at.profile);
    if (at.hash !== null) {
      hashes.add(at.hash);
      continue;
    }
    // Copied up without its hash (`debug/dibs`, `debug/libdibs_lib.rlib`): the same inode as
    // the unit's own file in deps/ (or examples/, for `debug/examples/foo`).
    for (const kind of ['deps', 'examples']) {
      const key = `${at.profile}/${kind}`;
      if (!byInode.has(key)) byInode.set(key, inodes(join(target, at.profile, kind)));
    }
    try {
      const st = statSync(path);
      const id = `${st.dev}:${st.ino}`;
      const h = byInode.get(`${at.profile}/deps`).get(id) ?? byInode.get(`${at.profile}/examples`).get(id);
      if (h) hashes.add(h);
    } catch {
      // a file cargo named and did not write (a dSYM on a platform without one)
    }
  }
  return { profiles: [...profiles].sort(), hashes: [...hashes].sort() };
}

export function record(target, label, text, now = Date.now()) {
  if (!/^[a-z0-9][a-z0-9_.-]*$/.test(label)) throw new Error(`label '${label}': lower case, digits, . _ - only`);
  const set = liveSet(target, text);
  if (set.hashes.length === 0) throw new Error('the messages name no unit in this target directory');
  const dir = join(target, LIVE_DIR);
  mkdirSync(dir, { recursive: true });
  const file = join(dir, `${now}-${label}.json`);
  writeFileSync(file, `${JSON.stringify({ label, at: now, ...set })}\n`);
  return { file, ...set };
}

/** Bytes a path takes on disk, directories included. */
function bytes(path) {
  let total = 0;
  let st;
  try {
    st = lstatSync(path);
  } catch {
    return 0;
  }
  total += (st.blocks ?? 0) * 512;
  if (st.isDirectory()) for (const name of readdirSync(path)) total += bytes(join(path, name));
  return total;
}

/**
 * The newest modification time of any file under PATH (an empty directory: its own). A directory's
 * own time moves when anything is added to it or removed, which says nothing about its files.
 */
function newest(path) {
  let st;
  try {
    st = lstatSync(path);
  } catch {
    return 0;
  }
  if (!st.isDirectory()) return st.mtimeMs;
  const names = readdirSync(path);
  if (names.length === 0) return st.mtimeMs;
  return Math.max(...names.map((name) => newest(join(path, name))));
}

function loadLive(target, since) {
  const dir = join(target, LIVE_DIR);
  if (!existsSync(dir)) return { recent: [], old: [] };
  const recent = [];
  const old = [];
  for (const name of readdirSync(dir).sort()) {
    if (!name.endsWith('.json')) continue;
    const file = join(dir, name);
    let set;
    try {
      set = JSON.parse(readFileSync(file, 'utf8'));
    } catch {
      old.push(file);
      continue;
    }
    if (typeof set.at === 'number' && set.at >= since) recent.push({ file, ...set });
    else old.push(file);
  }
  return { recent, old };
}

/**
 * What a sweep of TARGET would delete. { ok, reason?, remove: [{ path, bytes }], bytes, live, kept }.
 * Pure but for reading the directory, so the decision is a test.
 */
export function plan(target, { days = 7, require = [], minAgeMinutes = 60, now = Date.now() } = {}) {
  const since = now - days * 86400e3;
  const { recent, old } = loadLive(target, since);
  const labels = new Set(recent.map((s) => s.label));
  const missing = require.filter((l) => !labels.has(l));
  if (recent.length === 0 || missing.length > 0) {
    return {
      ok: false,
      reason:
        recent.length === 0
          ? `no live set in the last ${days} days`
          : `no live set for ${missing.join(', ')} in the last ${days} days`,
      remove: [],
      bytes: 0,
    };
  }
  const live = new Set(recent.flatMap((s) => s.hashes));
  const profiles = [...new Set(recent.flatMap((s) => s.profiles))].sort();
  const youngest = now - minAgeMinutes * 60e3;
  const remove = [];
  let kept = 0;
  const consider = (path) => {
    if (newest(path) > youngest) return false;
    remove.push({ path, bytes: bytes(path) });
    return true;
  };
  for (const profile of profiles) {
    const root = join(target, profile);
    for (const kind of UNIT_DIRS) {
      const dir = join(root, kind);
      if (!existsSync(dir)) continue;
      for (const name of readdirSync(dir)) {
        const h = hashOf(name);
        if (h === null) continue;
        if (live.has(h)) kept += 1;
        else consider(join(dir, name));
      }
    }
    const inc = join(root, 'incremental');
    if (existsSync(inc)) for (const name of readdirSync(inc)) consider(join(inc, name));
  }
  for (const file of old) remove.push({ path: file, bytes: bytes(file) });
  return { ok: true, remove, bytes: remove.reduce((n, r) => n + r.bytes, 0), live: live.size, kept, profiles };
}

export function apply(p) {
  for (const { path } of p.remove) rmSync(path, { recursive: true, force: true });
}

const gb = (n) => `${(n / 1e9).toFixed(2)} GB`;

function main(argv) {
  const [command, target, ...rest] = argv;
  if (command === 'record' && target && rest[0]) {
    const text = readFileSync(rest[1] ?? 0, 'utf8');
    try {
      const r = record(resolve(target), rest[0], text);
      console.log(`target-sweep: recorded ${r.hashes.length} units (${r.profiles.join(', ')}) as ${basename(r.file)}`);
      return 0;
    } catch (error) {
      console.error(`target-sweep: nothing recorded: ${error.message}`);
      return 1;
    }
  }
  if (command === 'sweep' && target) {
    const flags = { days: 7, require: [], minAgeMinutes: 60, dryRun: false };
    for (let i = 0; i < rest.length; i += 1) {
      if (rest[i] === '--days') flags.days = Number(rest[(i += 1)]);
      else if (rest[i] === '--require') flags.require = rest[(i += 1)].split(',').filter(Boolean);
      else if (rest[i] === '--min-age-minutes') flags.minAgeMinutes = Number(rest[(i += 1)]);
      else if (rest[i] === '--dry-run') flags.dryRun = true;
      else {
        console.error(`target-sweep: unknown flag ${rest[i]}`);
        return 2;
      }
    }
    const dir = resolve(target);
    if (!existsSync(join(dir, 'CACHEDIR.TAG'))) {
      console.error(`target-sweep: ${dir} has no CACHEDIR.TAG, so it is not a cargo target directory; not sweeping`);
      return 2;
    }
    const p = plan(dir, flags);
    if (!p.ok) {
      console.log(`target-sweep: not sweeping ${dir}: ${p.reason}`);
      return 3;
    }
    if (!flags.dryRun) apply(p);
    console.log(
      `target-sweep: ${flags.dryRun ? 'would delete' : 'deleted'} ${p.remove.length} entries, ${gb(p.bytes)}, ` +
        `from ${p.profiles.join(', ')}; kept ${p.kept} entries of the ${p.live} units the last ${flags.days} days' builds used`,
    );
    return 0;
  }
  console.error(
    'usage: target-sweep.mjs record TARGET LABEL [FILE]\n' +
      '       target-sweep.mjs sweep TARGET [--days N] [--require a,b] [--min-age-minutes M] [--dry-run]',
  );
  return 2;
}

if (process.argv[1] && fileURLToPath(import.meta.url) === process.argv[1]) process.exit(main(process.argv.slice(2)));
/** Where the live sets go, under the target directory. */
export const LIVE = LIVE_DIR;
