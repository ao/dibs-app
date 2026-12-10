/**
 * Apple Shortcuts for `npm run dev:web` and the tests — a small library in memory, and runs that
 * answer the way the real tool does (`src-tauri/src/shortcuts/`).
 *
 * Mirrors what the UI can see of the Rust side, and refuses what it refuses:
 *
 * - **Matching** is `shortcuts::matching`'s rule, ported: the start of the name or of one of its
 *   words, never a substring; All waits for two characters and shows three; `@shortcuts` lists the
 *   library; the whole name and then text hands the text over as the input. The Rust corpora are
 *   the specification — this is the harness's copy of the rule, kept as small as the rule.
 * - **Only a listed shortcut runs**, by the identifier its row carried; at most four at once.
 * - **The output pasted is the one kept for the run id**, never text sent back.
 * - **Shortcuts off** (`shortcuts.enabled`): nothing is found or run.
 *
 * The library's shortcuts each show one behaviour: Translate answers, Take a Break waits until it
 * is stopped (a shortcut asking a question), Quiet answers nothing, Broken fails with the tool's
 * own words.
 */
import type { ShortcutEvent } from '@dibs/api/generated/ShortcutEvent';
import type { ShortcutOutcome } from '@dibs/api/generated/ShortcutOutcome';
import type { ShortcutRow } from '@dibs/api/generated/ShortcutRow';
import type { ShortcutRunRequest } from '@dibs/api/generated/ShortcutRunRequest';
import type { ShortcutsStatus } from '@dibs/api/generated/ShortcutsStatus';
import type { ShortcutStarted } from '@dibs/api/generated/ShortcutStarted';
import type { MockChannel } from './channel';

interface MockShortcut {
  readonly name: string;
  readonly id: string;
  readonly behaviour: 'answer' | 'wait' | 'quiet' | 'fail';
}

const LIBRARY: readonly MockShortcut[] = [
  { name: 'Translate', id: '6BD27B46-3F85-4A42-B8B1-04781446C6A7', behaviour: 'answer' },
  { name: 'Translate Clipboard', id: 'F0BB15B4-65BE-4BB1-89FB-31EA7D5BB15C', behaviour: 'answer' },
  { name: 'Take a Break', id: 'BEF2B5E2-B6A2-4A97-8E08-5ECAA8726E94', behaviour: 'wait' },
  { name: 'Quiet', id: '206F9CE9-1652-402F-9B08-7083A95D4513', behaviour: 'quiet' },
  { name: 'Broken', id: '11111111-2222-4333-8444-555555555555', behaviour: 'fail' },
];

/** `matching::ALL_CAP`, `ALL_MIN_CHARS`, `SCOPED_CAP`, `MAX_LIVE`. */
const ALL_CAP = 3;
const ALL_MIN_CHARS = 2;
const SCOPED_CAP = 200;
const MAX_LIVE = 4;

let sequence = 0;
const live = new Map<string, { channel: MockChannel<ShortcutEvent> | undefined; name: string }>();
const kept = new Map<string, string>();
let library: readonly MockShortcut[] = LIBRARY;

/** For tests: the library and the runs as they were at the start. */
export function resetMockShortcuts(): void {
  sequence = 0;
  live.clear();
  kept.clear();
  library = LIBRARY;
}

/** For tests: a library with no shortcuts in it. */
export function emptyMockShortcuts(): void {
  library = [];
}

/** For tests: how many runs are going. */
export function liveMockShortcuts(): number {
  return live.size;
}

function words(name: string): string[] {
  return name.toLowerCase().split(/[^\p{L}\p{N}]+/u).filter((w) => w !== '');
}

/** `matching::matches`, as far as the UI can see it. */
export function mockMatchShortcuts(query: string, scoped: boolean): ShortcutRow[] {
  const typed = query.trim();
  if (!scoped && [...typed].length < ALL_MIN_CHARS) return [];
  const wanted = typed.toLowerCase();
  type Found = { tier: number; length: number; order: number; row: ShortcutRow };
  const found: Found[] = [];
  library.forEach((shortcut, order) => {
    const name = shortcut.name.toLowerCase();
    const head = typed.slice(0, shortcut.name.length);
    const rest = typed.slice(shortcut.name.length);
    if (head.toLowerCase() === name && rest.startsWith(' ') && rest.slice(1).trim() !== '') {
      found.push({ tier: 0, length: shortcut.name.length, order, row: { id: shortcut.id, name: shortcut.name, input: rest.slice(1) } });
    } else if (name === wanted) {
      found.push({ tier: 0, length: 0, order, row: { id: shortcut.id, name: shortcut.name, input: null } });
    } else if (name.startsWith(wanted)) {
      found.push({ tier: 1, length: 0, order, row: { id: shortcut.id, name: shortcut.name, input: null } });
    } else if (words(shortcut.name).some((w) => w.startsWith(wanted))) {
      found.push({ tier: 2, length: 0, order, row: { id: shortcut.id, name: shortcut.name, input: null } });
    }
  });
  found.sort((a, b) => a.tier - b.tier || b.length - a.length || a.order - b.order);
  return found.slice(0, scoped ? SCOPED_CAP : ALL_CAP).map((f) => f.row);
}

const OFF = 'Shortcuts are switched off in Settings › Shortcuts.';

function outcome(runId: string, name: string, partial: Partial<ShortcutOutcome>): ShortcutOutcome {
  return { runId, name, state: 'done', text: '', truncated: false, totalBytes: 0, message: null, ...partial };
}

function finish(runId: string, result: ShortcutOutcome): void {
  const run = live.get(runId);
  if (run === undefined) return;
  live.delete(runId);
  if (result.state === 'done') kept.set(runId, result.text);
  run.channel?.onmessage({ type: 'finished', outcome: result });
}

function start(request: ShortcutRunRequest, channel: MockChannel<ShortcutEvent> | undefined): ShortcutStarted {
  const shortcut = library.find((s) => s.id.toLowerCase() === request.shortcutId.toLowerCase());
  if (shortcut === undefined) throw new Error('That shortcut is not in your library any more.');
  if (live.size >= MAX_LIVE) throw new Error(`${MAX_LIVE} shortcuts are already running. Stop one first.`);
  sequence += 1;
  const runId = `shortcut-run-${sequence}`;
  live.set(runId, { channel, name: shortcut.name });
  const input = request.input.kind === 'text' && request.input.text.trim() !== '' ? request.input.text : null;
  if (shortcut.behaviour !== 'wait') {
    setTimeout(() => {
      switch (shortcut.behaviour) {
        case 'answer': {
          const text = input === null ? `${shortcut.name} ran` : `${input.toUpperCase()} (translated)`;
          finish(runId, outcome(runId, shortcut.name, { text, totalBytes: text.length }));
          return;
        }
        case 'quiet':
          finish(runId, outcome(runId, shortcut.name, {}));
          return;
        case 'fail':
          finish(runId, outcome(runId, shortcut.name, { state: 'failed', message: 'Error: The operation couldn’t be completed.' }));
          return;
      }
    }, 8);
  }
  return { runId, name: shortcut.name };
}

/** One `shortcuts_*` command, as `mock.ts`'s switch hands it over. */
export function mockShortcuts(cmd: string, args: Record<string, unknown>, enabled: boolean): unknown {
  switch (cmd) {
    case 'shortcuts_status': {
      const status: ShortcutsStatus = { enabled, count: library.length, refreshing: false, unlisted: false, error: null };
      return status;
    }
    case 'shortcuts_search':
      return enabled ? mockMatchShortcuts(String(args.query ?? ''), args.scoped === true) : [];
    case 'shortcuts_run':
      if (!enabled) throw new Error(OFF);
      return start(args.request as ShortcutRunRequest, args.onEvent as MockChannel<ShortcutEvent> | undefined);
    // ⌘. with no field run going: the dev harness runs nothing on a clip, so there is none to stop.
    case 'shortcuts_stop_verbs':
      return [];
    case 'shortcuts_cancel': {
      const runId = String(args.runId ?? '');
      const run = live.get(runId);
      if (run === undefined) throw new Error('That run is gone.');
      setTimeout(() => finish(runId, outcome(runId, run.name, { state: 'stopped' })), 4);
      return null;
    }
    case 'shortcuts_paste':
    case 'shortcuts_copy': {
      const text = kept.get(String(args.runId ?? ''));
      if (text === undefined) throw new Error('That run is gone.');
      if (text.trim() === '') throw new Error('That shortcut gave nothing back to paste.');
      console.info(`[mock ipc] ${cmd} ${JSON.stringify(text)}`);
      return null;
    }
    default:
      throw new Error(`mock IPC: '${cmd}' is not a shortcuts command`);
  }
}
