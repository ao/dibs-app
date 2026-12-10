#!/usr/bin/env node
/**
 * measure-app.mjs — launches Dibs on a spare macOS account, samples its memory with `footprint`,
 * drives the panel with real keys, quits it, and repeats; then renders the numbers in
 * `docs/numbers.md` and the README from what it recorded. Every judgement it makes is a pure function
 * in `scripts/lib/measure-report.mjs`, tested on recorded output; this file is the shell around them.
 *
 *   node scripts/measure-app.mjs --app ~/Applications/Dibs.app --history empty|seeded --runs 10 \
 *        --out ~/dibs-numbers/run-<name>/ [--cold] [--repeat 4]
 *   node scripts/measure-app.mjs --app ~/Applications/Dibs.app --history seeded --settle \
 *        --out ~/dibs-numbers/run-settle/
 *
 * The no-space bundle name lets `~` expand normally in those commands.
 *   node scripts/measure-app.mjs --render-from <run folder> [--render-from …] \
 *        [--publish docs/numbers/<date>.json] [--accept-surprises]
 *
 * **Never the owner's history.** It refuses unless the history is empty (`--history empty`) or
 * carries `seed_history`'s `.seeded.json` (`--history seeded`); it refuses while any copy of the app
 * runs under this account, and it never kills one — a copy that will not quit fails the run and is left
 * to the person at the keyboard. The keys it posts go to the panel, or to whatever has focus: run it
 * on the spare account, signed in alone if possible.
 *
 * What one launch does, and what each sample is called (`PHASES`):
 *   open with DIBS_MEASURE → wait for `ready` → 10 s → **idle** → ⌘⌃V → 2 s → **shown** →
 *   type "panel" (400 ms apart) → 1.5 s → **afterSearch** → ⎋ → (type "panel", ⎋) × (repeat − 1) →
 *   ↓ × 2,000 (8 ms apart) → 2 s → **afterScroll2000** → ⎋ ⎋ → 5 s → **hiddenAgain** →
 *   (⌘⌃V, ⎋) × 3 for the summons after the first → quit → wait for its WebKit processes to go.
 */
import { execFileSync, spawnSync } from 'node:child_process';
import { closeSync, existsSync, mkdirSync, openSync, readdirSync, readFileSync, readSync, statSync, unlinkSync, writeFileSync } from 'node:fs';
import { homedir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import {
  END,
  BEGIN,
  PHASES,
  footprintTotal,
  historyFrom,
  parseMarks,
  parseProbe,
  parsePs,
  render,
  settled,
  spliceReadme,
  strayWebkitPids,
  buildFromLog,
  seedMatchesBuild,
  shortfalls,
  surprises,
  webkitPids,
} from './lib/measure-report.mjs';

const repo = resolve(dirname(fileURLToPath(import.meta.url)), '..');
// The bundle id, tauri.conf.json's, and the history's folder, Tauri's for it (data_dir.rs).
const BUNDLE_ID = JSON.parse(readFileSync(join(repo, 'src-tauri', 'tauri.conf.json'), 'utf8')).identifier;
const DATA = join(homedir(), 'Library', 'Application Support', BUNDLE_ID);
// The folder is the product's name, "Dibs" (src-tauri/src/diagnostics.rs's LOG_FOLDER).
const LOG = join(homedir(), 'Library', 'Logs', 'Dibs', 'dibs.log');
/** The log is read from its end, this much of it: the launch's own line is among its last. */
const LOG_TAIL_BYTES = 4 * 1024 * 1024;
/** `footprint -j` output is read whole; one past this is not footprint's. */
const FOOTPRINT_MAX_BYTES = 64 * 1024 * 1024;
const uid = process.getuid();

/** A refusal or a failed run: thrown, so a run holding the lock still releases it, and said on exit. */
class Stop extends Error {}
function fail(message) {
  throw new Stop(message);
}

function args(argv) {
  const out = { renderFrom: [], runs: 10, repeat: 4, cold: false, settle: false, acceptSurprises: false };
  for (let i = 0; i < argv.length; i += 1) {
    const flag = argv[i];
    const value = () => {
      const v = argv[++i];
      if (v === undefined) fail(`${flag} needs a value`);
      return v;
    };
    if (flag === '--app') out.app = value();
    else if (flag === '--history') out.history = value();
    else if (flag === '--runs') out.runs = Number(value());
    else if (flag === '--repeat') out.repeat = Number(value());
    else if (flag === '--out') out.out = resolve(value());
    else if (flag === '--cold') out.cold = true;
    else if (flag === '--settle') out.settle = true;
    else if (flag === '--render-from') out.renderFrom.push(resolve(value()));
    else if (flag === '--publish') out.publish = resolve(value());
    else if (flag === '--accept-surprises') out.acceptSurprises = true;
    else fail(`unknown argument ${flag}`);
  }
  return out;
}

const sleep = (ms) => new Promise((done) => setTimeout(done, ms));
const run = (cmd, argv, options = {}) => execFileSync(cmd, argv, { encoding: 'utf8', ...options });

function ps() {
  return run('ps', ['-axo', 'pid=,uid=,comm=']);
}

/**
 * Whether a copy of Dibs runs under this account. By bundle id through AppKit first, which finds
 * a copy whatever its executable is called, then by both executable names: `dibs` as cargo builds
 * it, and `Dibs` in the bundle (`mainBinaryName`). Asking for one name only would miss the other.
 */
function dibsRunning() {
  const asked = spawnSync(
    'osascript',
    ['-l', 'JavaScript', '-e', `ObjC.import('AppKit'); $.NSRunningApplication.runningApplicationsWithBundleIdentifier('${BUNDLE_ID}').count`],
    { encoding: 'utf8' },
  );
  if (asked.status === 0 && Number(asked.stdout.trim()) > 0) return true;
  return ['dibs', 'Dibs'].some((name) => spawnSync('pgrep', ['-U', String(uid), '-x', name]).status === 0);
}

function alive(pid) {
  try {
    process.kill(pid, 0); // signal 0: asks whether it exists, sends nothing
    return true;
  } catch {
    return false;
  }
}

/** The account's WebKit processes that were not in `before`. */
function newWebkit(before, now) {
  const old = new Set(parsePs(before).map((row) => row.pid));
  return parsePs(now)
    .filter((row) => row.uid === uid && (row.comm.split('/').pop() ?? '').startsWith('com.apple.WebKit.'))
    .map((row) => row.pid)
    .filter((pid) => !old.has(pid));
}

/** One `footprint` sample over the app and the WebKit processes new since the launch. */
async function sample(file, pid, psBefore, seen) {
  for (let attempt = 0; attempt < 3; attempt += 1) {
    const now = ps();
    const webkit = newWebkit(psBefore, now);
    for (const p of webkit) seen.add(p);
    const pids = [pid, ...webkit].flatMap((p) => ['-p', String(p)]);
    // A process that left between `ps` and `footprint` fails the call: sample again.
    if (spawnSync('footprint', ['-j', file, ...pids], { stdio: 'ignore' }).status === 0) {
      if (statSync(file).size > FOOTPRINT_MAX_BYTES) fail(`${file} is larger than footprint writes`);
      return footprintTotal(JSON.parse(readFileSync(file, 'utf8')));
    }
    await sleep(500);
  }
  fail(`footprint could not sample Dibs (pid ${pid}) three times running`);
}

function probe(binary, file, ...argv) {
  const result = spawnSync(binary, argv, { encoding: 'utf8' });
  if (result.status === 2) fail(result.stderr.trim());
  if (result.status !== 0) fail(`the key probe failed: ${result.stderr.trim()}`);
  writeFileSync(file, result.stdout, { flag: 'a' });
}

async function waitFor(what, ceilingMs, test) {
  const until = Date.now() + ceilingMs;
  while (Date.now() < until) {
    if (test()) return;
    await sleep(50);
  }
  fail(`${what} did not happen within ${ceilingMs / 1000} s`);
}

/** What the launched binary says it is, from the last few MB of its log; `null` if it did not say. */
function loggedBuild(pid) {
  if (!existsSync(LOG)) return null;
  const size = statSync(LOG).size;
  const start = Math.max(0, size - LOG_TAIL_BYTES);
  const fd = openSync(LOG, 'r');
  try {
    const buffer = Buffer.alloc(size - start);
    readSync(fd, buffer, 0, buffer.length, start);
    return buildFromLog(buffer.toString('utf8'), pid);
  } finally {
    closeSync(fd);
  }
}

/** The marks written so far: whole lines only, since the app may be mid-append as this reads. */
function readMarks(file) {
  if (!existsSync(file)) return [];
  const text = readFileSync(file, 'utf8');
  return parseMarks(text.slice(0, text.lastIndexOf('\n') + 1));
}

function checkHistory(history) {
  const db = join(DATA, 'dibs.db');
  if (!existsSync(db)) fail(`no history at ${db}: launch Dibs once, finish the first run, and quit it`);
  const marker = join(DATA, '.seeded.json');
  if (history === 'seeded') {
    if (!existsSync(marker)) fail(`${marker} is missing: seed the history first (docs/numbers.md, step 4)`);
    return JSON.parse(readFileSync(marker, 'utf8'));
  }
  if (existsSync(marker)) fail('this history was seeded: --history empty measures the empty one');
  const query = 'SELECT (SELECT COUNT(*) FROM clips) + (SELECT COUNT(*) FROM notes) + (SELECT COUNT(*) FROM snippets)';
  const counted = spawnSync('/usr/bin/sqlite3', ['-readonly', `file:${db}?mode=ro`, query], { encoding: 'utf8' });
  if (counted.status !== 0) fail(`could not check that the history is empty: ${counted.stderr.trim()}`);
  if (Number(counted.stdout.trim()) !== 0) fail(`the history at ${DATA} is not empty: this is not a spare account's`);
  return null;
}

function checkKeyboard() {
  const sources = spawnSync('defaults', ['read', 'com.apple.HIToolbox', 'AppleSelectedInputSources'], { encoding: 'utf8' });
  // U.S. or ABC: the two layouts that put a–z where the ANSI key codes say. `defaults` quotes one
  // name and not the other.
  if (!/"KeyboardLayout Name" = "?(U\.S\.|ABC)"?;/.test(sources.stdout)) {
    fail('the input source is not U.S. or ABC: the probe posts ANSI key codes (System Settings › Keyboard › Input Sources)');
  }
}

function machine() {
  const sysctl = (name) => run('sysctl', ['-n', name]).trim();
  return {
    model: sysctl('hw.model'),
    chip: sysctl('machdep.cpu.brand_string'),
    ramGiB: Math.round(Number(sysctl('hw.memsize')) / 2 ** 30),
    macos: run('sw_vers', ['-productVersion']).trim(),
  };
}

function build(app) {
  const plist = join(app, 'Contents', 'Info.plist');
  const version = run('/usr/libexec/PlistBuddy', ['-c', 'Print :CFBundleShortVersionString', plist]).trim();
  const signed = spawnSync('codesign', ['-dvv', app], { encoding: 'utf8' });
  const signedBy = /^Authority=(.*)$/m.exec(signed.stderr)?.[1] ?? 'unsigned';
  const describe = spawnSync('git', ['-C', repo, 'describe', '--tags', '--always', '--dirty'], { encoding: 'utf8' });
  return { version, describe: describe.stdout.trim() || 'unknown', signedBy };
}

async function quit(pid) {
  spawnSync('osascript', ['-e', `tell application id "${BUNDLE_ID}" to quit`]);
  const until = Date.now() + 30_000;
  while (alive(pid)) {
    if (Date.now() > until) fail(`Dibs (pid ${pid}) did not quit within 30 s; quit it from the menu bar. It was not killed.`);
    await sleep(100);
  }
}

/** Launch, wait for `ready`, return what the rest of the launch needs. */
async function launch(options, n, binary) {
  const psBefore = ps();
  if (options.cold) {
    const purged = spawnSync('sudo', ['-n', 'purge'], { encoding: 'utf8' });
    if (purged.status !== 0) fail('--cold needs `sudo purge` without a prompt: run `sudo -v` first');
  }
  const marks = join(options.out, `marks-${n}.jsonl`);
  if (existsSync(marks)) fail(`${marks} exists: use a fresh --out`);
  const t0WallMs = Date.now();
  const opened = spawnSync('open', ['--env', `DIBS_MEASURE=${marks}`, '-g', '-a', options.app]);
  if (opened.status !== 0) fail(`open could not launch ${options.app}`);
  const hint =
    options.history === 'seeded'
      ? ' — if Dibs shows an alert, it refused the seeded history: build the seeder from the candidate\'s own commit'
      : '';
  await waitFor(`Dibs reporting it is capturing (\`ready\`)${hint}`, 60_000, () =>
    readMarks(marks).some((mark) => mark.event === 'ready'),
  );
  const pid = readMarks(marks).find((mark) => mark.event === 'main')?.pid;
  if (pid === undefined) fail(`${marks} has no main mark`);
  const logged = loggedBuild(pid);
  return { psBefore, marks, t0WallMs, pid, binary, logged, probeFile: join(options.out, `probe-${n}.jsonl`) };
}

/**
 * A seeded history is measured only with the build that seeded it (`.seeded.json`'s commit in the
 * label the app logged): quit the app this launched, then refuse (review M9).
 */
async function refuseForeignSeed(options, started) {
  if (options.history !== 'seeded' || seedMatchesBuild(options.seeded, started.logged)) return;
  await quit(started.pid);
  fail(
    `the history was seeded by commit ${options.seeded?.commit || 'unknown'}, but Dibs says it is ` +
      `${started.logged?.label ?? 'nothing (no launch line in its log)'}: empty the history and seed it with the ` +
      `candidate's own build (docs/numbers.md, step 4)`,
  );
}

/** After the quit: give WebKit 10 s to follow, then take the `ps` that decides whose processes they were. */
async function afterQuit(options, n, started, seen) {
  const until = Date.now() + 10_000;
  while ([...seen].some(alive) && Date.now() < until) await sleep(500);
  const psQuit = ps();
  const psAfter = started.psBeforeQuit;
  const strays = strayWebkitPids(started.psBefore, psAfter, psQuit, uid);
  if (strays.length > 0) {
    fail(`WebKit process ${strays.join(', ')} outlived Dibs by 10 s: it is another app's (Safari, Mail?), and launch ${n}'s memory counted it. Quit other apps and rerun with a fresh --out.`);
  }
  writeFileSync(join(options.out, `ps-before-${n}.txt`), started.psBefore);
  writeFileSync(join(options.out, `ps-after-${n}.txt`), psAfter);
  writeFileSync(join(options.out, `ps-quit-${n}.txt`), psQuit);
  return webkitPids(started.psBefore, psAfter, psQuit, uid);
}

async function measureOnce(options, n, binary) {
  const started = await launch(options, n, binary);
  await refuseForeignSeed(options, started);
  const { pid, probeFile } = started;
  const seen = new Set();
  const samples = {};
  const take = async (phase) => {
    samples[phase] = `footprint-${n}-${phase}.json`;
    await sample(join(options.out, samples[phase]), pid, started.psBefore, seen);
  };
  const keys = (...argv) => probe(binary, probeFile, ...argv);
  await sleep(10_000);
  await take('idle');
  keys('summon');
  await sleep(2_000);
  await take('shown');
  for (let round = 0; round < options.repeat; round += 1) {
    keys('type', 'panel', '400');
    await sleep(1_500);
    if (round === 0) await take('afterSearch');
    keys('key', 'escape');
    await sleep(500);
  }
  keys('key', 'down', '2000', '8');
  await sleep(2_000);
  await take('afterScroll2000');
  keys('key', 'escape');
  await sleep(300);
  keys('key', 'escape');
  await sleep(5_000);
  await take('hiddenAgain');
  for (let again = 0; again < 3; again += 1) {
    keys('summon');
    await sleep(1_500);
    keys('key', 'escape');
    await sleep(1_500);
  }
  started.psBeforeQuit = ps();
  await quit(pid);
  const webkit = await afterQuit(options, n, started, seen);
  writeFileSync(
    join(options.out, `launch-${n}.json`),
    `${JSON.stringify({ n, t0WallMs: started.t0WallMs, cold: options.cold, pid, webkit, build: started.logged, samples, marks: `marks-${n}.jsonl`, probe: `probe-${n}.jsonl` }, null, 2)}\n`,
  );
  console.log(`launch ${n}: pid ${pid}, WebKit ${webkit.join(' ')}`);
}

async function settleOnce(options, binary) {
  const started = await launch(options, 0, binary);
  await refuseForeignSeed(options, started);
  const seen = new Set();
  const totals = [];
  const until = Date.now() + 60 * 60_000;
  let at = -1;
  while (Date.now() < until) {
    await sleep(10_000);
    const taken = await sample(join(options.out, `footprint-settle-${totals.length}.json`), started.pid, started.psBefore, seen);
    totals.push({ wallMs: Date.now(), bytes: taken.totalBytes });
    at = settled(totals.map((t) => t.bytes));
    if (at >= 0) break;
  }
  started.psBeforeQuit = ps();
  await quit(started.pid);
  await afterQuit(options, 0, started, seen);
  const result = {
    settled: at >= 0,
    seconds: at >= 0 ? (totals[at].wallMs - started.t0WallMs) / 1000 : null,
    peakBytes: Math.max(...totals.map((t) => t.bytes)),
    samples: totals,
  };
  writeFileSync(join(options.out, 'settle.json'), `${JSON.stringify(result, null, 2)}\n`);
  if (!result.settled) fail('memory did not settle within 60 minutes — a surprise: hand back the samples rather than publishing');
  console.log(`settled after ${Math.round(result.seconds)} s, peak ${Math.round(result.peakBytes / 2 ** 20)} MB`);
}

/** One run folder, read back: its meta, its launches parsed, its settle. */
function readRun(folder) {
  const meta = JSON.parse(readFileSync(join(folder, 'meta.json'), 'utf8'));
  const launches = readdirSync(folder)
    .filter((name) => /^launch-\d+\.json$/.test(name))
    .map((name) => JSON.parse(readFileSync(join(folder, name), 'utf8')))
    .map((record) => ({
      t0WallMs: record.t0WallMs,
      cold: record.cold,
      marks: parseMarks(readFileSync(join(folder, record.marks), 'utf8')),
      probe: parseProbe(readFileSync(join(folder, record.probe), 'utf8')),
      samples: Object.fromEntries(
        PHASES.filter((phase) => record.samples[phase]).map((phase) => {
          const file = join(folder, record.samples[phase]);
          if (statSync(file).size > FOOTPRINT_MAX_BYTES) fail(`${file} is larger than footprint writes`);
          return [phase, footprintTotal(JSON.parse(readFileSync(file, 'utf8')))];
        }),
      ),
    }));
  const settleFile = join(folder, 'settle.json');
  const settle = existsSync(settleFile) ? JSON.parse(readFileSync(settleFile, 'utf8')) : null;
  // What the measured binary called itself, where its log said: the label beats the checkout's
  // `git describe`, which is of the tree the harness ran from, not of the app.
  const logged = readdirSync(folder)
    .filter((name) => /^launch-\d+\.json$/.test(name))
    .map((name) => JSON.parse(readFileSync(join(folder, name), 'utf8')).build)
    .find(Boolean);
  if (logged) meta.build = { ...meta.build, version: logged.version, describe: logged.label };
  return { meta, launches, settle };
}

function publish(options) {
  const runs = options.renderFrom.map(readRun);
  const pick = (history) => runs.filter((r) => r.meta.history === history);
  const first = runs[0]?.meta;
  if (first === undefined) fail('--render-from needs at least one run folder');
  const historyOf = (history) => {
    const these = pick(history);
    const settle = these.map((r) => r.settle).find((s) => s?.settled) ?? null;
    return historyFrom(
      these.flatMap((r) => r.launches),
      settle && { seconds: settle.seconds, peakBytes: settle.peakBytes },
    );
  };
  const report = {
    date: new Date(Math.max(...runs.map((r) => Date.parse(r.meta.started)))).toISOString().slice(0, 10),
    machine: first.machine,
    build: first.build,
    seeded: pick('seeded').map((r) => r.meta.seeded).find(Boolean) ?? null,
    histories: { empty: historyOf('empty'), seeded: historyOf('seeded') },
  };
  const rendered = render(report);
  console.log(rendered.readmeBlock);
  console.log(`\nSite paragraph:\n${rendered.siteParagraph}`);
  // Short of the method's own counts is never published: the README's sentence would be false.
  const short = shortfalls(report);
  if (short.length > 0) {
    console.error(`\nShort of the method (docs/numbers.md):\n- ${short.join('\n- ')}`);
    if (options.publish) fail('not published: the run is short of what the method states');
  }
  const found = surprises(report);
  if (found.length > 0) {
    console.error(`\nSurprises — look at the per-process figures before publishing:\n- ${found.join('\n- ')}`);
    if (options.publish && !options.acceptSurprises) fail('not published: rerun with --accept-surprises once they are understood');
  }
  if (!options.publish) return;
  mkdirSync(dirname(options.publish), { recursive: true });
  writeFileSync(options.publish, `${JSON.stringify(report, null, 2)}\n`);
  const readmePath = join(repo, 'README.md');
  writeFileSync(readmePath, spliceReadme(readFileSync(readmePath, 'utf8'), rendered.readmeBlock));
  const docsPath = join(repo, 'docs', 'numbers.md');
  writeFileSync(docsPath, spliceReadme(readFileSync(docsPath, 'utf8'), rendered.docsTable));
  console.log(`\nwrote ${options.publish}, README.md and docs/numbers.md (between ${BEGIN} and ${END})`);
}

async function main() {
  const options = args(process.argv.slice(2));
  if (options.renderFrom.length > 0) return publish(options);
  if (!options.app || !['empty', 'seeded'].includes(options.history) || !options.out) {
    fail('usage: --app <Dibs.app> --history empty|seeded --out <folder> [--runs N] [--cold] [--settle], or --render-from <folder>…');
  }
  if (process.platform !== 'darwin') fail('this measures Dibs on macOS');
  if (!Number.isInteger(options.runs) || options.runs < 1) fail('--runs must be at least 1');
  if (!Number.isInteger(options.repeat) || options.repeat < 1) fail('--repeat must be at least 1');
  if (!existsSync(join(options.app, 'Contents', 'Info.plist'))) fail(`${options.app} is not an app`);
  if (dibsRunning()) fail('Dibs is running under this account: quit it (menu bar › Quit Dibs) first. It is never killed.');
  const seeded = checkHistory(options.history);
  options.seeded = seeded;
  checkKeyboard();
  mkdirSync(options.out, { recursive: true });
  const lock = join(options.out, '.lock');
  let held;
  try {
    held = openSync(lock, 'wx');
  } catch {
    fail(`${lock} exists: another run is using this folder, or one stopped early (delete the lock if none runs)`);
  }
  try {
    // The probe, compiled once: `swift <script>` compiles on every call, which would put seconds
    // between keys that are meant to be 400 ms apart.
    const binary = join(options.out, 'measure-keys');
    run('swiftc', ['-O', '-o', binary, join(repo, 'scripts', 'probes', 'measure-keys.swift')]);
    const meta = {
      history: options.history,
      cold: options.cold,
      settle: options.settle,
      repeat: options.repeat,
      started: new Date().toISOString(),
      machine: machine(),
      build: build(options.app),
      seeded,
    };
    writeFileSync(join(options.out, 'meta.json'), `${JSON.stringify(meta, null, 2)}\n`);
    if (options.settle) await settleOnce(options, binary);
    else {
      for (let n = 1; n <= options.runs; n += 1) {
        await measureOnce(options, n, binary);
        await sleep(5_000);
      }
      const { launches } = readRun(options.out);
      console.log(JSON.stringify(historyFrom(launches).memory.idle, null, 2));
    }
  } finally {
    closeSync(held);
    unlinkSync(lock);
  }
}

main().catch((error) => {
  console.error(`measure-app: ${error instanceof Stop ? error.message : error?.stack ?? error}`);
  process.exitCode = 1;
});
