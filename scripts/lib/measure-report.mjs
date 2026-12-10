/**
 * The decisions behind Dibs's published numbers (`docs/numbers.md`), as pure functions —
 * `scripts/measure-app.mjs` is the shell that launches, samples and quits, and every judgement it
 * makes is here, tested on recorded output (`measure-report.test.mjs`):
 *
 * - **whose memory**: the app's pid plus the `com.apple.WebKit.*` processes that appeared with it
 *   and went with it ([webkitPids]); one that outlives the quit is somebody else's and fails the
 *   run ([strayWebkitPids]);
 * - **when memory has settled** after seeding, while the index and OCR catch up ([settled]);
 * - **which paint a keystroke made** — the debounce coalesces, so a list can answer an older query
 *   ([keystrokes]), and a clock that disagrees with itself fails the run rather than publishing;
 * - **how a list of numbers is summarised** ([summary]) and **how the table reads** ([render]), so the
 *   README, `docs/numbers.md` and the site paragraph are one render of one JSON file.
 *
 * Numbers are reported, never asserted: there is no committed budget, and inventing one here would be
 * noise (`src-tauri/examples/depth_probe.rs`'s header says why).
 */

/** The page's and Rust's marks (`src-tauri/src/measure.rs`). */
export const LAUNCH_MARKS = ['main', 'storeOpened', 'ready'];
export const PAGE_MARKS = ['listPainted', 'shownPainted', 'keystrokePainted'];
/** The memory samples of one launch, in the order the driver takes them. */
export const PHASES = ['idle', 'shown', 'afterSearch', 'afterScroll2000', 'hiddenAgain'];
/** The README's block sits between these. */
export const BEGIN = '<!-- numbers:begin -->';
export const END = '<!-- numbers:end -->';
export const NOT_YET = 'Not yet measured.';
/**
 * How much shorter end to end may come out than in page before a run is a clock fault: 2 ms.
 *
 * In page is end to end's interval or a part of it, so it can come out the longer only by rounding:
 * `Date.now()` at the paint floors to the millisecond (up to 1 ms lost from end to end), and the two
 * coarsened `performance.now()` reads behind in page can each be up to 1 ms out (review I1).
 *
 * Which of the two it is depends on what WebKit's key-event `timeStamp` marks, and that is assumed,
 * not measured (review N3): the platform event's own time, which the probe sets when it makes the
 * event, microseconds after its own `Date()` read. Then the figures measure nearly one interval, and
 * at 1 ms of slack rounding alone would fail about one keystroke in six (review I1's estimate). If the
 * stamp is the page's receipt instead, in page is the page's share, and the slack only widens a margin
 * nothing needs. One launch's `inPageMs` beside its `endToEndMs` settles it.
 */
export const CLOCK_SLACK_MS = 2;
const MIB = 1024 * 1024;

function lines(text) {
  return text.split('\n').map((line) => line.trim()).filter((line) => line !== '');
}

function finite(value) {
  return typeof value === 'number' && Number.isFinite(value);
}

/** `marks-<n>.jsonl` → `[{ event, wallMs, pid, ...fields }]`. A line that is not a mark fails the run. */
export function parseMarks(text) {
  return lines(text).map((line, index) => {
    let mark;
    try {
      mark = JSON.parse(line);
    } catch {
      throw new Error(`marks line ${index + 1} is not JSON`);
    }
    const known = LAUNCH_MARKS.includes(mark?.event) || PAGE_MARKS.includes(mark?.event);
    if (!known || !finite(mark.wallMs) || !Number.isInteger(mark.pid)) {
      throw new Error(`marks line ${index + 1} is not a mark: ${line}`);
    }
    for (const [key, value] of Object.entries(mark)) {
      if (key !== 'event' && !finite(value)) throw new Error(`marks line ${index + 1}: ${key} is not a number`);
    }
    return mark;
  });
}

/** The probe's stdout → `[{ key, mods, wallMs }]`. */
export function parseProbe(text) {
  return lines(text).map((line, index) => {
    let posted;
    try {
      posted = JSON.parse(line);
    } catch {
      throw new Error(`probe line ${index + 1} is not JSON`);
    }
    if (posted?.event !== 'posted' || typeof posted.key !== 'string' || !finite(posted.wallMs)) {
      throw new Error(`probe line ${index + 1} is not a posted key: ${line}`);
    }
    return { key: posted.key, mods: posted.mods ?? '', wallMs: posted.wallMs };
  });
}

/** `ps -axo pid=,uid=,comm=` → `[{ pid, uid, comm }]`; `comm` is a path and may hold spaces. */
export function parsePs(text) {
  return lines(text).map((line) => {
    const match = /^(\d+)\s+(\d+)\s+(.*)$/.exec(line);
    if (match === null) throw new Error(`not a ps line: ${line}`);
    return { pid: Number(match[1]), uid: Number(match[2]), comm: match[3] };
  });
}

function webkitOf(text, uid) {
  return parsePs(text).filter(
    (row) => row.uid === uid && (row.comm.split('/').pop() ?? '').startsWith('com.apple.WebKit.'),
  );
}

function appeared(psBefore, psAfter, uid) {
  const before = new Set(webkitOf(psBefore, uid).map((row) => row.pid));
  return webkitOf(psAfter, uid)
    .map((row) => row.pid)
    .filter((pid) => !before.has(pid));
}

/**
 * The app's WebKit processes: the account's `com.apple.WebKit.*` that were not there before the
 * launch (`psBefore`), were there after it (`psAfter`), and were gone after the quit
 * (`psAfterQuit`, taken once they have had 10 s to go). Sorted.
 */
export function webkitPids(psBefore, psAfter, psAfterQuit, uid) {
  const still = new Set(parsePs(psAfterQuit).map((row) => row.pid));
  return appeared(psBefore, psAfter, uid)
    .filter((pid) => !still.has(pid))
    .sort((a, b) => a - b);
}

/** The new WebKit processes that outlived the app's quit: somebody else's, sampled by mistake. A run
 * with any is void — its totals hold memory that is not the app's. */
export function strayWebkitPids(psBefore, psAfter, psAfterQuit, uid) {
  const still = new Set(parsePs(psAfterQuit).map((row) => row.pid));
  return appeared(psBefore, psAfter, uid)
    .filter((pid) => still.has(pid))
    .sort((a, b) => a - b);
}

/**
 * `footprint -j` → `{ totalBytes, perPid: { pid: bytes }, names: { pid: name } }`. `totalBytes` is
 * the tool's own "total footprint": the processes' footprints with what they share counted once.
 */
export function footprintTotal(json) {
  const total = json?.['total footprint'];
  if (!finite(total) || !Array.isArray(json.processes) || json.processes.length === 0) {
    throw new Error('not footprint -j output: no "total footprint" or no processes');
  }
  const perPid = {};
  const names = {};
  for (const process of json.processes) {
    if (!Number.isInteger(process?.pid) || !finite(process.footprint)) {
      throw new Error('footprint -j output with a process that has no pid or footprint');
    }
    perPid[process.pid] = process.footprint;
    names[process.pid] = String(process.name ?? '');
  }
  return { totalBytes: total, perPid, names };
}

/**
 * The index of the sample at which memory had settled: the first sample that ends a run of
 * `window` samples whose spread (max − min) is within `tolerance` of their max. -1 if none does.
 */
export function settled(samples, { window = 5, tolerance = 0.02 } = {}) {
  for (let end = window - 1; end < samples.length; end += 1) {
    const run = samples.slice(end - window + 1, end + 1);
    const max = Math.max(...run);
    const min = Math.min(...run);
    if (max > 0 && (max - min) / max <= tolerance) return end;
  }
  return -1;
}

/**
 * Milliseconds from `t0WallMs` (the harness's clock just before `open`) to each launch mark: the
 * first `main`, `storeOpened`, `ready` and `listPainted`; `null` for one that never came.
 */
export function launchTimes(t0WallMs, marks) {
  const at = (event) => {
    const mark = marks.find((m) => m.event === event);
    return mark === undefined ? null : mark.wallMs - t0WallMs;
  };
  const times = {
    toMain: at('main'),
    toStoreOpened: at('storeOpened'),
    toReady: at('ready'),
    toListPainted: at('listPainted'),
  };
  for (const [name, value] of Object.entries(times)) {
    if (value !== null && value < 0) throw new Error(`clock fault: ${name} is ${value} ms, before the launch`);
  }
  return times;
}

const LETTER = /^[a-z]$/;

/**
 * The letters the probe posted, each with the field's length after it: a summon or ⎋ starts an
 * empty field (the run clears it with ⎋ between words), a letter adds one, ⌫ takes one away.
 */
function typedLengths(probe) {
  let length = 0;
  const out = [];
  for (const posted of probe) {
    if (posted.mods !== '' || posted.key === 'escape') length = 0;
    else if (posted.key === 'delete') length = Math.max(0, length - 1);
    else if (LETTER.test(posted.key)) {
      length += 1;
      out.push({ ...posted, length });
    }
  }
  return out;
}

/**
 * Each painted keystroke, paired with the key the probe posted for it: the latest letter, posted
 * before the paint, that left the field at the length the paint's list answered — and not already
 * paired. → `[{ queryLength, inPageMs, endToEndMs }]`.
 *
 * `inPageMs` is on the page's clock, from the key event's `timeStamp` to the paint; `endToEndMs` is from
 * the probe's wall clock just before the post to the page's at the paint. In page is the same interval
 * or a part of it — which, depends on what `timeStamp` marks, assumed rather than measured
 * ({@link CLOCK_SLACK_MS}) — so end to end can only be shorter by rounding: past {@link CLOCK_SLACK_MS}
 * that is two clocks disagreeing, and the run fails rather than publish it. So does a paint no posted
 * key explains.
 */
export function keystrokes(probe, marks) {
  const letters = typedLengths(probe);
  const used = new Set();
  const out = [];
  for (const mark of marks.filter((m) => m.event === 'keystrokePainted')) {
    let match = -1;
    for (let i = letters.length - 1; i >= 0; i -= 1) {
      const letter = letters[i];
      if (!used.has(i) && letter.length === mark.queryLength && letter.wallMs <= mark.wallMs) {
        match = i;
        break;
      }
    }
    if (match < 0) throw new Error(`a keystroke paint at ${mark.wallMs} has no posted key of length ${mark.queryLength}`);
    used.add(match);
    const inPageMs = mark.paintedAt - mark.typedAt;
    const endToEndMs = mark.wallMs - letters[match].wallMs;
    if (!(inPageMs >= 0) || endToEndMs < 0 || endToEndMs + CLOCK_SLACK_MS < inPageMs) {
      throw new Error(
        `clock fault: a keystroke of length ${mark.queryLength} took ${inPageMs} ms in the page and ${endToEndMs} ms end to end`,
      );
    }
    out.push({ queryLength: mark.queryLength, inPageMs, endToEndMs });
  }
  return out;
}

/**
 * Each summon (the probe's ⌘⌃V), end to end, to the first `shownPainted` after it and before the next
 * summon → one entry per summon, `null` for one whose panel never painted. Bounded by the next summon
 * so a missing paint is a gap, not the next summon's paint 25 s later (review M3).
 */
export function summons(probe, marks) {
  const shown = marks.filter((m) => m.event === 'shownPainted').map((m) => m.wallMs);
  const posts = probe.filter((p) => p.mods === 'cmd+ctrl' && p.key === 'v').map((p) => p.wallMs);
  return posts.map((at, i) => {
    const next = posts[i + 1] ?? Infinity;
    const paint = shown.find((wallMs) => wallMs >= at && wallMs < next);
    return paint === undefined ? null : paint - at;
  });
}

/**
 * `{ n, median, p95, min, max }`. Quantiles by linear interpolation between closest ranks (Hyndman
 * and Fan's type 7, the default of R and NumPy): the q-quantile of sorted x₀…xₙ₋₁ is at rank
 * h = (n − 1)q, xₗ + (h − l)(xₗ₊₁ − xₗ) with l = ⌊h⌋. An empty list is all `null` but `n`.
 */
export function summary(values) {
  const sorted = values.filter(finite).sort((a, b) => a - b);
  const n = sorted.length;
  if (n === 0) return { n: 0, median: null, p95: null, min: null, max: null };
  const quantile = (q) => {
    const h = (n - 1) * q;
    const l = Math.floor(h);
    return l + 1 < n ? sorted[l] + (h - l) * (sorted[l + 1] - sorted[l]) : sorted[l];
  };
  return { n, median: quantile(0.5), p95: quantile(0.95), min: sorted[0], max: sorted[n - 1] };
}

/**
 * One history's numbers from its launches. A launch is the driver's raw record, parsed:
 * `{ t0WallMs, cold, marks, probe, samples: { phase: footprintTotal(…) }, pids }`.
 * `settle` is `{ seconds, peakBytes }` or null.
 */
export function historyFrom(launches, settle = null) {
  const pick = (cold) => launches.filter((launch) => launch.cold === cold);
  const launchOf = (group) => {
    if (group.length === 0) return null;
    const times = group.map((launch) => launchTimes(launch.t0WallMs, launch.marks));
    return {
      toReady: summary(times.map((t) => t.toReady)),
      toListPainted: summary(times.map((t) => t.toListPainted)),
    };
  };
  const memory = {};
  for (const phase of PHASES) {
    const taken = launches.map((launch) => launch.samples?.[phase]).filter((sample) => sample !== undefined);
    const last = taken.at(-1);
    memory[phase] = {
      ...summary(taken.map((sample) => sample.totalBytes)),
      // One row per process, by pid: the app's two web views are two processes of one name (review I2).
      perProcess: last === undefined
        ? null
        : Object.entries(last.perPid)
            .map(([pid, bytes]) => ({ pid: Number(pid), name: last.names[pid] ?? '', bytes }))
            .sort((a, b) => a.pid - b.pid),
    };
  }
  const allKeys = launches.flatMap((launch) => keystrokes(launch.probe, launch.marks));
  const allPosted = launches.flatMap((launch) => typedLengths(launch.probe));
  const keystroke = {};
  for (let length = 1; length <= 5; length += 1) {
    const these = allKeys.filter((k) => k.queryLength === length);
    keystroke[length] = {
      // Letters posted that left the field this long: the ones that did not pair were coalesced by the
      // debounce, and are likelier the slow ones, so the count is said beside the figures (review I3).
      posted: allPosted.filter((letter) => letter.length === length).length,
      inPage: summary(these.map((k) => k.inPageMs)),
      endToEnd: summary(these.map((k) => k.endToEndMs)),
    };
  }
  const firstAndAgain = launches.map((launch) => summons(launch.probe, launch.marks));
  const later = firstAndAgain.map((times) => times.slice(1).filter((time) => time !== null));
  return {
    launches: launches.length,
    launch: { warm: launchOf(pick(false)), cold: launchOf(pick(true)) },
    memory,
    summonToPaint: {
      first: summary(firstAndAgain.map((times) => times[0] ?? null)),
      // Three a launch, so `n` is summons; `launches` is how many launches they came from (review N1).
      again: { ...summary(later.flat()), launches: later.filter((times) => times.length > 0).length },
    },
    keystroke,
    settle,
  };
}

// ── rendering ───────────────────────────────────────────────────────────────

// A hole is a dash, never the word `null` in a sentence.
const mb = (bytes) => (bytes == null ? '—' : `${Math.round(bytes / MIB)} MB`);
const ms = (value) => (value == null ? '—' : value < 10 ? `${value.toFixed(1)} ms` : `${Math.round(value)} ms`);

function cell(stat, unit) {
  if (stat === null || stat === undefined || stat.n === 0) return '—';
  return `${unit(stat.median)} (p95 ${unit(stat.p95)})`;
}

/**
 * The table's rows taken over launches, in its order: each one's label, unit and figure, and how many
 * launches that figure is over — its `n` for all but "again", which is up to three a launch (review N1).
 * `optional` is the cold row, a dash when the account could not `sudo`: none is allowed, a few is not.
 */
const LAUNCH_ROWS = [
  ...[
    ['idle', 'Memory, panel hidden'],
    ['shown', 'Memory, panel open'],
    ['afterSearch', 'Memory, after a search'],
    ['afterScroll2000', 'Memory, after scrolling 2,000 rows'],
    ['hiddenAgain', 'Memory, panel hidden again'],
  ].map(([phase, label]) => ({ label, unit: mb, stat: (x) => x?.memory?.[phase] })),
  { label: 'Launch to capturing, warm', unit: ms, stat: (x) => x?.launch?.warm?.toReady },
  { label: 'Launch to capturing, cold (after `purge`)', unit: ms, stat: (x) => x?.launch?.cold?.toReady, optional: true },
  { label: 'Summon to panel painted, first', unit: ms, stat: (x) => x?.summonToPaint?.first },
  {
    label: 'Summon to panel painted, again',
    unit: ms,
    stat: (x) => x?.summonToPaint?.again,
    over: (stat) => stat?.launches ?? 0,
  },
];

function rows(report) {
  const h = report.histories;
  const both = (get, unit) => [cell(get(h.empty), unit), cell(get(h.seeded), unit)];
  const out = LAUNCH_ROWS.map((row) => [row.label, ...both(row.stat, row.unit)]);
  for (let length = 1; length <= 5; length += 1) {
    const label = `Keystroke to paint, ${length} character${length === 1 ? '' : 's'}`;
    out.push([label, ...both((x) => x?.keystroke?.[length]?.endToEnd, ms)]);
  }
  return out;
}

function table(report) {
  const head = '| | Empty history | 100,000 clips |\n|---|---|---|';
  return [head, ...rows(report).map((r) => `| ${r.join(' | ')} |`)].join('\n');
}

function counts(report) {
  const h = report.histories;
  const launches = [h.empty?.launches ?? 0, h.seeded?.launches ?? 0];
  const lengths = [1, 2, 3, 4, 5];
  const keys = [h.empty, h.seeded].map((x) => Math.min(...lengths.map((l) => x?.keystroke?.[l]?.endToEnd?.n ?? 0)));
  const posted = [h.empty, h.seeded].reduce(
    (sum, x) => sum + lengths.reduce((n, l) => n + (x?.keystroke?.[l]?.posted ?? 0), 0),
    0,
  );
  const paired = [h.empty, h.seeded].reduce(
    (sum, x) => sum + lengths.reduce((n, l) => n + (x?.keystroke?.[l]?.endToEnd?.n ?? 0), 0),
    0,
  );
  return { launches, keys, posted, paired };
}

function where(report) {
  const { machine, build } = report;
  return `${machine.model}, ${machine.chip}, ${machine.ramGiB} GB, macOS ${machine.macos}; Dibs ${build.version} (\`${build.describe}\`)`;
}

/**
 * `{ readmeBlock, docsTable, siteParagraph }` from one report. The README's block is the table and
 * one line saying where, when and over how much; `docs/numbers.md` carries the same table and its
 * method; the paragraph is for the product page and states only numbers — no word of speed or weight
 * without its figure beside it.
 */
export function render(report) {
  const { launches, keys, posted, paired } = counts(report);
  const seeded = report.histories.seeded;
  const settle = seeded?.settle;
  const settleLine = settle
    ? ` After seeding, the first launch took ${Math.round(settle.seconds / 60)} min to settle (indexing and text recognition), peaking at ${mb(settle.peakBytes)}.`
    : '';
  const footer =
    `Median (p95) over ${launches[0]} launches empty and ${launches[1]} at 100,000 clips, warm and cold ` +
    `together except launch to capturing, and at least ${Math.min(...keys)} keystrokes of each length ` +
    `(${paired} of the ${posted} posted paired with their own paint). Memory is Dibs with its web views, deduplicated ` +
    `(\`footprint\`); 1 MB is 1,048,576 bytes. Keystroke times are end to end, key posted to list ` +
    `painted, and include the search's 60 ms debounce.${settleLine} Measured ${report.date} on ` +
    `${where(report)}. Method and per-process figures: [docs/numbers.md](docs/numbers.md).`;
  const docsTable = table(report);
  const readmeBlock = `${docsTable}\n\n${footer}`;
  const idle = seeded?.memory?.idle;
  const shown = seeded?.memory?.shown;
  const ready = seeded?.launch?.warm?.toReady;
  const key3 = seeded?.keystroke?.[3]?.endToEnd;
  const siteParagraph =
    `Holding 100,000 clips, Dibs used ${mb(idle?.median ?? null)} of memory with its panel hidden and ` +
    `${mb(shown?.median ?? null)} with it open, its web views included (median of ${launches[1]} launches). ` +
    `It was recording copies ${ms(ready?.median ?? null)} after it was opened, and a three-letter search's results ` +
    `reached the screen in ${ms(key3?.median ?? null)} (p95 ${ms(key3?.p95 ?? null)}), the 60 ms debounce ` +
    `included. Measured ${report.date} on ${report.machine.model}, ${report.machine.chip}, ` +
    `${report.machine.ramGiB} GB, macOS ${report.machine.macos}.`;
  return { readmeBlock, docsTable, siteParagraph };
}

/** `readme` with `block` between the numbers markers. Throws when they are missing, so a README that
 * lost them fails the publish rather than gaining a second copy of the table. */
export function spliceReadme(readme, block) {
  const begin = readme.indexOf(BEGIN);
  const end = readme.indexOf(END);
  if (begin < 0 || end < begin) throw new Error(`the numbers markers (${BEGIN} … ${END}) are missing`);
  return `${readme.slice(0, begin + BEGIN.length)}\n${block}\n${readme.slice(end)}`;
}

/**
 * The numbers to look at before publishing (the S-NUM plan's Task 7, step 3): memory settled above
 * 150 MB, a keystroke's p95 above 100 ms, capturing more than 2 s after a warm launch, a settle past 30
 * minutes. Not budgets — no number fails a build — but a figure nobody has looked at is not published.
 */
export function surprises(report) {
  const found = [];
  for (const [name, history] of Object.entries(report.histories)) {
    if (!history) continue;
    const idle = history.memory?.idle?.median;
    if (idle != null && idle > 150 * MIB) found.push(`${name}: memory with the panel hidden is ${mb(idle)}`);
    for (const [length, stat] of Object.entries(history.keystroke ?? {})) {
      const p95 = stat?.endToEnd?.p95;
      if (p95 != null && p95 > 100) found.push(`${name}: keystroke to paint at ${length} characters has a p95 of ${ms(p95)}`);
    }
    const ready = history.launch?.warm?.toReady?.median;
    if (ready != null && ready > 2000) found.push(`${name}: launch to capturing is ${ms(ready)}, warm`);
    const seconds = history.settle?.seconds;
    if (seconds != null && seconds > 30 * 60) found.push(`${name}: memory took ${Math.round(seconds / 60)} min to settle`);
  }
  return found;
}

/**
 * The measured binary's own name for itself, from its log (`~/Library/Logs/Dibs/dibs.log`):
 * the line `run()` writes at every launch, `Dibs <version> starting: <build>, pid <pid>, <exe>`, for
 * this launch's pid. `null` when the log has no such line. Truer than the checkout's `git describe`:
 * it is what the app that was measured was built from, and it carries whether that tree was dirty.
 */
export function buildFromLog(text, pid) {
  // The product's name has a space and so does the exe's path after it; the pattern is anchored
  // on the words around the version and on `pid <pid>, `, so neither cuts it short.
  const pattern = new RegExp(`Dibs (\\S+) starting: (.*), pid ${pid}, `);
  const found = text.split('\n').filter((line) => pattern.test(line)).at(-1);
  if (found === undefined) return null;
  const match = pattern.exec(found);
  return { version: match[1], label: match[2] };
}

/** The method's counts (`docs/numbers.md`): launches per history, keystrokes per query length. */
export const MIN_LAUNCHES = 10;
export const MIN_KEYSTROKES = 30;

const launchCount = (n) => `${n} launch${n === 1 ? '' : 'es'}`;

/**
 * Why a report may not be published under the method's own sentence — each figure "over at least ten
 * launches, and at least thirty keystrokes of each length" — or `[]`. A history with no launches is
 * one; so is one with fewer than ten, or a query length with fewer than thirty keystrokes paired
 * (review I3). So is any row of the table over fewer than ten launches of its own, though the history
 * has more: the cold row is over the cold launches, the first summon over the launches whose first
 * summon painted (review N1); the cold row may instead be empty. Unlike {@link surprises}, there is no
 * accepting these: the copy would be false.
 */
export function shortfalls(report) {
  const found = [];
  for (const name of ['empty', 'seeded']) {
    const history = report.histories?.[name];
    if (!history || history.launches === 0) {
      found.push(`${name}: no launches`);
      continue;
    }
    if (history.launches < MIN_LAUNCHES) {
      found.push(`${name}: ${launchCount(history.launches)}, not the ${MIN_LAUNCHES} the method states`);
    } else {
      // No row is over more launches than the history holds: under ten, the line above has said so.
      for (const row of LAUNCH_ROWS) {
        const stat = row.stat(history);
        const over = row.over ? row.over(stat) : (stat?.n ?? 0);
        if (over < MIN_LAUNCHES && !(row.optional && over === 0)) {
          found.push(`${name}: “${row.label}” is over ${launchCount(over)}, not the ${MIN_LAUNCHES} the method states`);
        }
      }
    }
    for (let length = 1; length <= 5; length += 1) {
      const key = history.keystroke?.[length];
      const n = key?.endToEnd?.n ?? 0;
      if (n < MIN_KEYSTROKES) {
        found.push(
          `${name}: ${n} keystroke${n === 1 ? '' : 's'} of ${length} character${length === 1 ? '' : 's'} paired ` +
            `(${key?.posted ?? 0} posted), not the ${MIN_KEYSTROKES} the method states`,
        );
      }
    }
  }
  return found;
}

/**
 * Whether the history was seeded by the build being measured: `.seeded.json`'s `commit` appears in the
 * label the measured binary logged (`buildFromLog`). A seeder from another commit can write a schema the
 * app refuses, or a history the method does not describe (review M9).
 */
export function seedMatchesBuild(seeded, logged) {
  const commit = typeof seeded?.commit === 'string' ? seeded.commit.trim() : '';
  if (commit === '' || !logged?.label) return false;
  return logged.label.split(' · ').includes(commit);
}
