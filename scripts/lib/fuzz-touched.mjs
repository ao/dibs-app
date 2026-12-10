#!/usr/bin/env node
/**
 * fuzz-touched.mjs — the fuzz targets a change has to be fuzzed for.
 *
 *   node scripts/lib/fuzz-touched.mjs BASE_COMMIT [HEAD]     targets, space-separated, sorted
 *
 * A target is touched when a module it exercises changed (FUZZ_MAP, below, from the table in
 * src-tauri/fuzz/README.md and each target's `use` lines), when its own source or seeds changed,
 * or — all of them — when the fuzz crate itself or one of the app's dependencies changed.
 * `fuzz-touched.test.mjs` keeps FUZZ_MAP and src-tauri/fuzz/Cargo.toml in step.
 *
 * Paths are modules under src-tauri/src: `ai/provider` is `ai/provider.rs` or `ai/provider/`.
 */
import { execFileSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';

export const FUZZ_MAP = {
  eventstream: ['ai/eventstream', 'ai/bedrock', 'ai/provider'],
  eventstream_roundtrip: ['ai/eventstream'],
  ai_stream: ['ai/provider', 'ai/anthropic', 'ai/openai', 'ai/gemini'],
  json_scanner: ['ai/provider'],
  aws_profile: ['ai/aws', 'fuzzing'],
  codec: ['actions/codec', 'capture/classify'],
  json_fmt: ['actions/json_fmt', 'capture/classify'],
  text_transforms: ['actions/text'],
  urls: ['actions/urls'],
  color: ['actions/color', 'capture/classify', 'contracts'],
  classify: ['capture/classify', 'contracts', 'actions/codec', 'actions/json_fmt', 'actions/color', 'actions/mod'],
  search: ['store', 'capture/classify', 'contracts'],
  normalize: ['store/normalize'],
  iso8601: ['store/clips', 'actions/frecency'],
  settings: ['settings', 'window_state', 'capture/limits', 'hotkeys/registry', 'store/clips', 'store/search', 'store/trash', 'contracts'],
  // The target's subject is tauri-plugin-updater's own parser; `updates` is the code that reads it.
  updater: ['updates'],
  url_safety: ['ai/aws', 'ai/bedrock', 'ai/compatible', 'ai/provider', 'fuzzing'],
  redact: ['diagnostics'],
  calc: ['actions/calc'],
  answers: ['answers', 'fuzzing'],
  misc_parsers: ['actions/apps', 'instance', 'updates', 'fuzzing'],
  sync_record: ['sync/record'],
  // The segment reader end to end: a key's spelling, the envelope, the records, the placement check
  // (`SegmentHeader`), and the device id `sync/mod.rs` declares.
  sync_segment: ['sync/keys', 'sync/crypto', 'sync/record', 'sync/mod'],
  // A record payload is decoded into the merge's own `Record`, framed by `sync/record`.
  sync_payload: ['sync/codec', 'sync/merge', 'sync/record'],
  // A stored lattice row decodes into the merge's states; a recovery code is `sync/crypto`'s.
  sync_lattice: ['sync/persist', 'sync/merge', 'sync/crypto'],
  favourites: ['files/favourites', 'files/bplist', 'files/bookmark'],
  file_segments: ['files/matcher', 'files/complete', 'files/mod'],
  screenshot_tiff: ['capture/rebuild', 'fuzzing'],
  thumbnail: ['capture/thumbnail', 'capture/classify'],
  structure: ['actions/structure'],
  shortcuts_list: ['shortcuts/list', 'shortcuts/matching'],
  // `answers::Env` is the clock and the locale the grammar reads with, and `answers::time` its words.
  agenda: ['agenda/grammar', 'answers'],
  // A snippet's body read, filled in and its dates drawn (stream BS); `store/normalize` is the fold
  // an input's label is keyed by.
  snippet_template: ['snippets/template', 'snippets/expand', 'snippets/tr35', 'store/normalize'],
};

const ALL = Object.keys(FUZZ_MAP).sort();
const covers = (module, file) => file === `src-tauri/src/${module}.rs` || file.startsWith(`src-tauri/src/${module}/`);

/** changed: paths relative to the repository root. dependencies: whether Cargo.lock's dependencies moved. */
export function touchedTargets(changed, { dependencies = false } = {}) {
  if (dependencies) return ALL;
  const touched = new Set();
  for (const file of changed) {
    let m;
    if ((m = /^src-tauri\/fuzz\/(?:fuzz_targets\/([^/]+)\.rs|seeds\/([^/]+)\/)/.exec(file))) {
      const target = m[1] ?? m[2];
      if (target in FUZZ_MAP) touched.add(target);
      continue;
    }
    // The harness every target links (src/), its manifest and its lockfile.
    if (file.startsWith('src-tauri/fuzz/') && !file.startsWith('src-tauri/fuzz/README')) return ALL;
    for (const [target, modules] of Object.entries(FUZZ_MAP)) {
      if (modules.some((module) => covers(module, file))) touched.add(target);
    }
  }
  return [...touched].sort();
}

/** Cargo.lock's packages other than `dibs` itself, whose version every release bumps. */
function packages(lock) {
  const out = new Set();
  for (const block of lock.split('[[package]]').slice(1)) {
    const name = /^name = "([^"]+)"/m.exec(block)?.[1];
    if (name === undefined || name === 'dibs') continue;
    const version = /^version = "([^"]+)"/m.exec(block)?.[1];
    const source = /^source = "([^"]+)"/m.exec(block)?.[1] ?? '';
    out.add(`${name} ${version} ${source}`);
  }
  return out;
}

export function dependenciesChanged(before, after) {
  const a = packages(before);
  const b = packages(after);
  return a.size !== b.size || [...a].some((p) => !b.has(p));
}

function main([base, head = 'HEAD']) {
  if (!base) {
    console.error('usage: fuzz-touched.mjs BASE_COMMIT [HEAD]');
    return 2;
  }
  const git = (...args) => execFileSync('git', args, { encoding: 'utf8', maxBuffer: 64 * 1024 * 1024 });
  const changed = git('diff', '--name-only', `${base}..${head}`).split('\n').filter(Boolean);
  const lock = (rev) => {
    try {
      return git('show', `${rev}:src-tauri/Cargo.lock`);
    } catch {
      return '';
    }
  };
  const dependencies = changed.includes('src-tauri/Cargo.lock') && dependenciesChanged(lock(base), lock(head));
  console.log(touchedTargets(changed, { dependencies }).join(' '));
  return 0;
}

if (process.argv[1] && fileURLToPath(import.meta.url) === process.argv[1]) process.exit(main(process.argv.slice(2)));
