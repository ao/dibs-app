// @vitest-environment node
/**
 * What `scripts/measure-app.mjs` decides about Dibs's published numbers, as a specification, on
 * recorded output (`fixtures/measure/`, whose README says how each file was made). The rule each
 * test defends:
 *
 * - memory is the app's and its own WebKit processes' — never a Safari tab that happened to start;
 * - a keystroke is paired with the paint of its own query, and a clock that disagrees fails the run;
 * - the README's block is the render of the numbers JSON, so the two cannot drift;
 * - the copy states numbers, not adjectives.
 */
import { readdirSync, readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';
import {
  BEGIN,
  END,
  NOT_YET,
  PAGE_MARKS,
  PHASES,
  buildFromLog,
  seedMatchesBuild,
  shortfalls,
  footprintTotal,
  historyFrom,
  keystrokes,
  launchTimes,
  parseMarks,
  parseProbe,
  parsePs,
  render,
  settled,
  spliceReadme,
  strayWebkitPids,
  summary,
  summons,
  surprises,
  webkitPids,
} from './measure-report.mjs';

const here = dirname(fileURLToPath(import.meta.url));
const root = join(here, '..', '..');
const fixture = (name) => readFileSync(join(here, 'fixtures', 'measure', name), 'utf8');
const T0 = 1762264000000;
const SPARE = 510;

function sampleReport() {
  const marks = parseMarks(fixture('marks.jsonl'));
  const probe = parseProbe(fixture('probe.jsonl'));
  const sample = footprintTotal(JSON.parse(fixture('footprint.json')));
  const samples = { idle: sample, shown: sample, afterSearch: sample, afterScroll2000: sample, hiddenAgain: sample };
  const launch = { t0WallMs: T0, cold: false, marks, probe, samples };
  return {
    date: '2026-11-04',
    machine: { model: 'Mac15,6', chip: 'Apple M3 Pro', ramGiB: 18, macos: '26.7.1' },
    build: { version: '0.5.0', describe: 'v0.5.0-0-gabc1234', signedBy: 'Dibs Signing' },
    histories: { empty: historyFrom([launch]), seeded: historyFrom([launch], { seconds: 1260, peakBytes: 400 * 1048576 }) },
  };
}

/**
 * One launch as the driver records it: the fixture's marks and probe, then the three summons the
 * driver makes after the first, each painted 80 ms later — unless `firstPainted`/`againPainted` say
 * the panel never did — and a sample for each of `phases`.
 */
function recordedLaunch({ cold = false, firstPainted = true, againPainted = true, phases = PHASES } = {}) {
  const sample = footprintTotal(JSON.parse(fixture('footprint.json')));
  const again = [20_000, 23_000, 26_000].map((offset) => T0 + offset);
  const marks = [
    ...parseMarks(fixture('marks.jsonl')).filter((mark) => firstPainted || mark.event !== 'shownPainted'),
    ...(againPainted ? again.map((wallMs) => ({ event: 'shownPainted', wallMs: wallMs + 80, pid: 4242, pageMs: 1 })) : []),
  ];
  const probe = [...parseProbe(fixture('probe.jsonl')), ...again.map((wallMs) => ({ key: 'v', mods: 'cmd+ctrl', wallMs }))];
  return { t0WallMs: T0, cold, marks, probe, samples: Object.fromEntries(phases.map((phase) => [phase, sample])) };
}

const launchesOf = (count, options) => Array.from({ length: count }, () => recordedLaunch(options));

/** A report over these launches. The fixture types one word, so the keystroke counts — the other
 * check's — are set to pass it. */
function reportOver(empty, seeded) {
  const history = (launches) => {
    const made = historyFrom(launches);
    for (const length of [1, 2, 3, 4, 5]) made.keystroke[length].endToEnd.n = 30;
    return made;
  };
  return { ...sampleReport(), histories: { empty: history(empty), seeded: history(seeded) } };
}

describe('the measurement harness', () => {
  // REL2 finding 4 (S-OSS m-7): measure-app.mjs ships in the public tree, so its usage sends a run's
  // output to a folder of the user's own. That no shipped file names the maintainer's scratch folders
  // at all is scripts/oss/private-paths.test.mjs's.
  it("measure-app's usage writes to a folder of the user's own", () => {
    const app = readFileSync(join(dirname(fileURLToPath(import.meta.url)), '..', 'measure-app.mjs'), 'utf8');
    expect(app).toMatch(/--out ~\/dibs-numbers\/run-<name>\//);
  });

  // A line the app did not write is a run that cannot be trusted: it stops, rather than skipping it.
  it('marks parse and a malformed line fails the run', () => {
    const marks = parseMarks(fixture('marks.jsonl'));
    expect(marks.map((m) => m.event).slice(0, 3)).toEqual(['main', 'storeOpened', 'ready']);
    expect(marks[0]).toEqual({ event: 'main', wallMs: 1762264000180.5, pid: 4242 });
    expect(() => parseMarks('{"event":"main","wallMs":1,"pid":1}\n{"event":"ma')).toThrow(/line 2/);
    expect(() => parseMarks('{"event":"clip_text","wallMs":1,"pid":1}')).toThrow(/not a mark/);
    expect(() => parseMarks('{"event":"ready","wallMs":null,"pid":1}')).toThrow(/not a mark/);
    expect(parseProbe(fixture('probe.jsonl'))[0]).toEqual({ key: 'v', mods: 'cmd+ctrl', wallMs: 1762264012020.125 });
    expect(() => parseProbe('Terminal needs Accessibility')).toThrow(/probe line 1/);
  });

  // Review focus 2: 777 started during the run and was still there after the app had gone — a Safari
  // tab, not the app's. Counted, it would inflate the total; its presence voids the run.
  it('a WebKit process that outlives Dibs is not counted', () => {
    const args = [fixture('ps-before.txt'), fixture('ps-after.txt'), fixture('ps-quit.txt'), SPARE];
    expect(webkitPids(...args)).toEqual([501, 502, 503, 505]);
    expect(strayWebkitPids(...args)).toEqual([777]);
  });

  // A copy may live below a folder with a space. Splitting the process row on whitespace would
  // read only "/Applications/My" and lose the executable path.
  it('a ps line whose path has a space in it is read whole', () => {
    const app = parsePs(fixture('ps-after.txt')).find((row) => row.pid === 4242);
    expect(app).toEqual({ pid: 4242, uid: SPARE, comm: '/Applications/My Apps/Dibs.app/Contents/MacOS/Dibs' });
  });

  // 888 is a WebKit process that came and went during the run — under another account.
  it('a WebKit process from another account is not counted', () => {
    const args = [fixture('ps-before.txt'), fixture('ps-after.txt'), fixture('ps-quit.txt'), SPARE];
    expect(webkitPids(...args)).not.toContain(888);
    expect(webkitPids(fixture('ps-before.txt'), fixture('ps-after.txt'), fixture('ps-quit.txt'), 511)).toEqual([888]);
  });

  // The tool's own deduplicated total, not a sum: the two recorded processes share pages, which
  // `footprint` counts once. A sum would be larger than the figure Activity Monitor's tooling gives.
  it('footprint total reads the recorded shape', () => {
    const recorded = JSON.parse(fixture('footprint.json'));
    const total = footprintTotal(recorded);
    expect(total.totalBytes).toBe(396855456);
    expect(total.perPid).toEqual({ 4242: 392234424, 501: 2376064, 505: 2343272 });
    expect(total.names[501]).toBe('com.apple.WebKit.WebContent');
    expect(total.totalBytes).toBeLessThan(total.perPid[4242] + total.perPid[501] + total.perPid[505]);
    expect(() => footprintTotal({ processes: [] })).toThrow(/not footprint/);
  });

  // Review I2: the app has two web views, so two processes are called com.apple.WebKit.WebContent. Keyed
  // by name, one of them vanished from the breakdown — the one a surprise is triaged with.
  it('each of Dibs’s processes keeps its own figure, both web views included', () => {
    const report = sampleReport();
    const breakdown = report.histories.empty.memory.idle.perProcess;
    expect(breakdown).toEqual([
      { pid: 501, name: 'com.apple.WebKit.WebContent', bytes: 2376064 },
      { pid: 505, name: 'com.apple.WebKit.WebContent', bytes: 2343272 },
      { pid: 4242, name: 'Dibs', bytes: 392234424 },
    ]);
    const sum = breakdown.reduce((total, row) => total + row.bytes, 0);
    expect(sum).toBeGreaterThanOrEqual(report.histories.empty.memory.idle.median);
  });

  it('memory is settled after five samples within two percent', () => {
    const mib = (n) => n * 1048576;
    const climbing = [100, 150, 200, 201, 202, 200, 201, 199].map(mib);
    expect(settled(climbing)).toBe(6);
    // Four agreeing samples are not five.
    expect(settled([100, 200, 200, 200, 200].map(mib))).toBe(-1);
    // A spread of 3 % never settles at 2 %.
    expect(settled([100, 103, 100, 103, 100, 103].map(mib))).toBe(-1);
    expect(settled([100, 103, 100, 103, 100].map(mib), { tolerance: 0.03 })).toBe(4);
  });

  it('launch times are measured from the open', () => {
    const times = launchTimes(T0, parseMarks(fixture('marks.jsonl')));
    expect(times).toEqual({ toMain: 180.5, toStoreOpened: 260.25, toReady: 410, toListPainted: 12105 });
    expect(launchTimes(T0, []).toReady).toBeNull();
    expect(() => launchTimes(T0 + 1000, parseMarks(fixture('marks.jsonl')))).toThrow(/clock fault/);
  });

  // Review focus 3. The second "p" — after ⎋ emptied the field — is length 1 again, and its paint
  // belongs to it, not to the first "p" an earlier paint already closed.
  it('keystrokes pair with the paint of their own query', () => {
    const pairs = keystrokes(parseProbe(fixture('probe.jsonl')), parseMarks(fixture('marks.jsonl')));
    expect(pairs).toEqual([
      { queryLength: 1, inPageMs: 85, endToEndMs: 90 },
      { queryLength: 2, inPageMs: 75, endToEndMs: 80 },
      { queryLength: 3, inPageMs: 65, endToEndMs: 70 },
      { queryLength: 1, inPageMs: 88, endToEndMs: 95 },
    ]);
    // A paint for a length no posted key left the field at is not paired with a neighbour.
    const stray = '{"event":"keystrokePainted","wallMs":1762264013500,"pid":1,"typedAt":1,"paintedAt":2,"queryLength":4,"rows":1}';
    expect(() => keystrokes(parseProbe(fixture('probe.jsonl')), parseMarks(stray))).toThrow(/no posted key/);
  });

  // Review focus 5: end to end includes everything in the page and more. Shorter means the two clocks
  // disagree, and a number from a broken clock is not published.
  it('an end-to-end time shorter than the in-page one is a clock fault', () => {
    const probe = parseProbe('{"event":"posted","key":"p","mods":"","wallMs":1000}');
    const mark = (wallMs) =>
      parseMarks(`{"event":"keystrokePainted","wallMs":${wallMs},"pid":1,"typedAt":100,"paintedAt":180,"queryLength":1,"rows":1}`);
    expect(() => keystrokes(probe, mark(1050))).toThrow(/clock fault/);
    expect(keystrokes(probe, mark(1080))).toEqual([{ queryLength: 1, inPageMs: 80, endToEndMs: 80 }]);
  });

  // Review I1: if WebKit stamps a key event with the platform event's own time (assumed, not measured:
  // review N3), microseconds after the probe's clock read, the two figures measure one interval and differ
  // by rounding alone — Date.now() floors, and two coarsened performance.now() reads each lose up to 1 ms.
  // That is not a fault; 2 ms past it is.
  it('two clocks rounding the same interval are not a clock fault', () => {
    const probe = parseProbe('{"event":"posted","key":"p","mods":"","wallMs":1000}');
    const mark = (wallMs) =>
      parseMarks(`{"event":"keystrokePainted","wallMs":${wallMs},"pid":1,"typedAt":100,"paintedAt":179.9,"queryLength":1,"rows":1}`);
    const [pair] = keystrokes(probe, mark(1078));
    expect(pair?.endToEndMs).toBe(78);
    expect(pair?.inPageMs).toBeCloseTo(79.9, 9);
    expect(() => keystrokes(probe, mark(1077))).toThrow(/clock fault/);
  });

  it('a summon pairs with the first panel paint after it', () => {
    expect(summons(parseProbe(fixture('probe.jsonl')), parseMarks(fixture('marks.jsonl')))).toEqual([79.875]);
  });

  // Review M3: a summon whose panel never painted (the listener not yet installed, or the chord missed)
  // must not take the next summon's paint, 25 s later, as its own.
  it('a summon with no paint of its own is not paired with the next one’s', () => {
    const probe = parseProbe(
      '{"event":"posted","key":"v","mods":"cmd+ctrl","wallMs":1000}\n{"event":"posted","key":"v","mods":"cmd+ctrl","wallMs":5000}',
    );
    const marks = parseMarks('{"event":"shownPainted","wallMs":5080,"pid":1,"pageMs":1}');
    expect(summons(probe, marks)).toEqual([null, 80]);
  });

  it('median and p95 of a known list', () => {
    const one_to_twenty = Array.from({ length: 20 }, (_, i) => i + 1);
    const stat = summary(one_to_twenty);
    expect(stat.n).toBe(20);
    expect(stat.median).toBeCloseTo(10.5, 10);
    expect(stat.p95).toBeCloseTo(19.05, 10);
    expect([stat.min, stat.max]).toEqual([1, 20]);
    expect(summary([7])).toEqual({ n: 1, median: 7, p95: 7, min: 7, max: 7 });
    expect(summary([])).toEqual({ n: 0, median: null, p95: null, min: null, max: null });
  });

  // One number, one home: the README's table is not typed, it is the render of the newest
  // `docs/numbers/<date>.json`. Until the owner's run there is none, and the README says so.
  it('the README block is the render of the numbers JSON', () => {
    const readme = readFileSync(join(root, 'README.md'), 'utf8');
    const docs = readFileSync(join(root, 'docs', 'numbers.md'), 'utf8');
    let published = [];
    try {
      published = readdirSync(join(root, 'docs', 'numbers')).filter((name) => /^\d{4}-\d{2}-\d{2}\.json$/.test(name));
    } catch {
      // No folder: nothing published yet.
    }
    expect(readme).toContain(BEGIN);
    expect(readme).toContain(END);
    if (published.length === 0) {
      const between = readme.slice(readme.indexOf(BEGIN), readme.indexOf(END));
      expect(between).toContain(NOT_YET);
      expect(docs).toContain(NOT_YET);
      return;
    }
    const newest = published.sort().at(-1);
    const report = JSON.parse(readFileSync(join(root, 'docs', 'numbers', newest), 'utf8'));
    const { readmeBlock, docsTable } = render(report);
    expect(readme).toContain(`${BEGIN}\n${readmeBlock}\n${END}`);
    expect(docs).toContain(docsTable);
  });

  it('the site paragraph says no adjective without a number', () => {
    const { siteParagraph, readmeBlock } = render(sampleReport());
    for (const text of [siteParagraph, readmeBlock]) {
      expect(text).not.toMatch(/\b(fast|faster|light|lightweight|instant|instantly|native|snappy|blazing)\b/i);
      // The product's name is Dibs; the old one is spelled in pieces so `check:name` does not see it here.
      expect(text).not.toMatch(new RegExp(`\\b${'Mag'}pie\\b`));
    }
    expect(siteParagraph).toContain('100,000 clips');
    expect(siteParagraph).toMatch(/\d+ MB/);
    expect(siteParagraph).toMatch(/\d+ ms/);
  });

  // The plan's line for "look before publishing": a number past it is named, the rest pass quietly.
  it('a number past the plan’s thresholds is named before it is published', () => {
    const report = sampleReport();
    // The recorded footprint is two shells and their 374 MB parent, not the app: past the line already.
    expect(surprises(report)).toEqual([
      'empty: memory with the panel hidden is 378 MB',
      'seeded: memory with the panel hidden is 378 MB',
    ]);
    report.histories.empty.memory.idle.median = 90 * 1048576;
    report.histories.seeded.memory.idle.median = 120 * 1048576;
    expect(surprises(report)).toEqual([]);
    report.histories.seeded.memory.idle.median = 151 * 1048576;
    report.histories.seeded.keystroke[3].endToEnd.p95 = 101;
    report.histories.seeded.settle.seconds = 31 * 60;
    expect(surprises(report)).toEqual([
      'seeded: memory with the panel hidden is 151 MB',
      'seeded: keystroke to paint at 3 characters has a p95 of 101 ms',
      'seeded: memory took 31 min to settle',
    ]);
  });

  // Review I3: the README says "at least ten launches" and "thirty keystrokes of each length"; a run short
  // of either, or missing a history, is not published under that sentence.
  it('a run short of ten launches or thirty keystrokes a length is not published', () => {
    const short = sampleReport();
    expect(short.histories.empty.keystroke[1].posted).toBe(2);
    expect(short.histories.empty.keystroke[4].posted).toBe(0);
    const found = shortfalls(short);
    expect(found).toContain('empty: 1 launch, not the 10 the method states');
    expect(found).toContain('empty: 2 keystrokes of 1 character paired (2 posted), not the 30 the method states');
    expect(found).toContain('seeded: 0 keystrokes of 5 characters paired (0 posted), not the 30 the method states');
    const enough = reportOver(launchesOf(10), launchesOf(10));
    expect(shortfalls(enough)).toEqual([]);
    enough.histories.seeded = null;
    expect(shortfalls(enough)).toEqual(['seeded: no launches']);
    // And the paragraph never prints a hole as a word.
    expect(render(enough).siteParagraph).not.toMatch(/null|undefined/);
  });

  // Review N1: the method says each figure is over at least ten launches, and four of the table's rows
  // are over fewer launches than the history holds — the cold launches, the warm ones, the launches whose
  // first summon painted, and those whose later summons did — so the history's pooled count vouches for
  // none of them. Nor for a memory row, should a launch lack its sample.
  it('each figure is over ten launches of its own, not the history’s pooled count', () => {
    const states = (row, over) => `“${row}” is over ${over} launches, not the 10 the method states`;
    const warm = launchesOf(10);
    // No cold launches is a dash in the cold row, not a short figure.
    expect(shortfalls(reportOver(warm, warm))).toEqual([]);
    // Fifteen launches, five of them cold.
    expect(shortfalls(reportOver(warm, [...warm, ...launchesOf(5, { cold: true })]))).toEqual([
      `seeded: ${states('Launch to capturing, cold (after `purge`)', 5)}`,
    ]);
    // Ten cold and none warm: the row the site paragraph quotes is over none.
    expect(shortfalls(reportOver(launchesOf(10, { cold: true }), warm))).toEqual([
      `empty: ${states('Launch to capturing, warm', 0)}`,
    ]);
    // Fifteen launches, and the first summon painted in seven (review M3's unverified premise).
    expect(shortfalls(reportOver(warm, [...launchesOf(7), ...launchesOf(8, { firstPainted: false })]))).toEqual([
      `seeded: ${states('Summon to panel painted, first', 7)}`,
    ]);
    // Twelve launches, and the summons after the first painted in nine: 27 figures, from nine launches.
    const again = reportOver(warm, [...launchesOf(9), ...launchesOf(3, { againPainted: false })]);
    expect(again.histories.seeded.summonToPaint.again.n).toBe(27);
    expect(shortfalls(again)).toEqual([`seeded: ${states('Summon to panel painted, again', 9)}`]);
    // Twelve launches, three without the scroll's sample.
    const unscrolled = PHASES.filter((phase) => phase !== 'afterScroll2000');
    expect(shortfalls(reportOver([...launchesOf(9), ...launchesOf(3, { phases: unscrolled })], warm))).toEqual([
      `empty: ${states('Memory, after scrolling 2,000 rows', 9)}`,
    ]);
  });

  // Review M9: the seeder must be the candidate's own build, or its schema can be one the app refuses.
  it('a history seeded by another build than the one measured is refused', () => {
    const logged = { version: '0.5.0', label: 'build 00042 · abc1234' };
    expect(seedMatchesBuild({ commit: 'abc1234' }, logged)).toBe(true);
    expect(seedMatchesBuild({ commit: 'def5678' }, logged)).toBe(false);
    expect(seedMatchesBuild({}, logged)).toBe(false);
    expect(seedMatchesBuild({ commit: 'abc1234' }, null)).toBe(false);
  });

  // Review I4: /Applications is shared by every account, and the candidate there replaces the copy
  // another account uses. The public method installs it in the spare account's own folder.
  it('the method installs the candidate in the account’s own Applications folder', () => {
    const docs = readFileSync(join(root, 'docs', 'numbers.md'), 'utf8');
    expect(docs).not.toMatch(/(?<!~)\/Applications\/"?Dibs\.app/);
    expect(docs).toContain('--app ~/Applications/Dibs.app');
  });

  // Dibs.app has no space, so the method can leave the path unquoted and let the shell expand `~`.
  // Quoting from the slash onward would work too, but would preserve a constraint the rename removed.
  it('every measure-app command uses the no-space bundle path and lets the shell expand ~', () => {
    const docs = readFileSync(join(root, 'docs', 'numbers.md'), 'utf8');
    const usage = readFileSync(join(root, 'scripts', 'measure-app.mjs'), 'utf8');
    for (const [where, text] of [['docs/numbers.md', docs], ['measure-app.mjs', usage]]) {
      const apps = [...text.matchAll(/node scripts\/measure-app\.mjs --app (.*?) --/g)].map((m) => m[1]);
      expect(apps.length, where).toBeGreaterThan(0);
      for (const app of apps) expect(app, where).toBe('~/Applications/Dibs.app');
    }
  });

  it('a README without the markers is refused rather than given a second table', () => {
    expect(spliceReadme(`a\n${BEGIN}\nold\n${END}\nb`, 'new')).toBe(`a\n${BEGIN}\nnew\n${END}\nb`);
    expect(() => spliceReadme('a README with no markers', 'new')).toThrow(/markers/);
  });

  // The build that was measured names itself in its log at every launch; the line for this launch's
  // pid is the one, and a later launch's line, or an earlier build's, is not.
  it('the build is read from the measured launch’s own log line', () => {
    const log = [
      '2026-11-04T10:00:00.000000Z  INFO dibs_lib: Dibs 0.4.1 starting: build 00040 · 1111111 · built 2026-10-01, pid 4242, /Applications/Dibs.app/Contents/MacOS/Dibs',
      '2026-11-04T11:00:00.000000Z  INFO dibs_lib: Dibs 0.5.0 starting: build 00042 · abc1234 · built 2026-11-04 09:12, pid 4242, /Applications/Dibs.app/Contents/MacOS/Dibs',
      '2026-11-04T11:05:00.000000Z  INFO dibs_lib: Dibs 0.5.0 starting: build 00042 · abc1234 · built 2026-11-04 09:12, pid 5000, /Applications/Dibs.app/Contents/MacOS/Dibs',
    ].join('\n');
    expect(buildFromLog(log, 4242)).toEqual({ version: '0.5.0', label: 'build 00042 · abc1234 · built 2026-11-04 09:12' });
    expect(buildFromLog(log, 42)).toBeNull();
    // And the line it reads is the one `run()` writes.
    const lib = readFileSync(join(root, 'src-tauri', 'src', 'lib.rs'), 'utf8');
    expect(lib).toContain('"Dibs {} starting: {build}, pid {}, {}"');
  });

  // The page's marks are one list in Rust (`PAGE_MARKS`, which refuses the rest) and one here, which
  // parses; they are compared rather than trusted to stay alike.
  it('the harness reads the marks Rust writes', () => {
    const rust = readFileSync(join(root, 'src-tauri', 'src', 'measure.rs'), 'utf8');
    const listed = /pub const PAGE_MARKS: \[&str; \d+\] = \[([^\]]*)\]/.exec(rust);
    expect(listed).not.toBeNull();
    expect(JSON.parse(`[${listed[1]}]`)).toEqual(PAGE_MARKS);
    for (const name of ['"main"', '"storeOpened"', '"ready"']) expect(rust).toContain(`=> ${name}`);
  });
});
