/**
 * Measurement mode, the page's half (`src-tauri/src/measure.rs` is the other): when the list first
 * reached the screen, when the panel did after a summon, and when each keystroke's list did — for
 * `docs/numbers.md`, through `scripts/measure-app.mjs`.
 *
 * **Off unless the launch was asked to measure.** The first list commit asks Rust once
 * (`measure_enabled`), and only a `true` installs anything. A browser tab never asks: no launch
 * set `DIBS_MEASURE` for it. Every call before or without that answer is a no-op, so a user's
 * Dibs runs none of this beyond one question at launch.
 *
 * **Lengths and times, never the text.** A keystroke's mark carries the length of the query its
 * list answered, read as `.length` and nothing else; Rust refuses a name or a field outside its
 * lists (`PAGE_MARKS`, `PAGE_FIELDS`), so a mistake here cannot write a query either.
 *
 * **It only listens.** The listeners are passive, in the capture phase, never `preventDefault` or
 * `stopPropagation`, so no key — an input method's included — behaves differently while measured.
 * They are installed once, at module level when Rust says yes, never in an effect (bug class 2).
 *
 * **Clocks.** In-page times are `performance.now()`, and a keystroke's start is its event's
 * `timeStamp`, which is on the same timeline. `wallMs` is `Date.now()` at the paint, the clock the
 * probe (`scripts/probes/measure-keys.swift`) and Rust's marks read, so the harness can measure
 * end to end across processes.
 */
import { invoke, isTauri } from '../../ipc/client';
import { onDibsEvent } from '../../ipc/events';

type Field = 'typedAt' | 'paintedAt' | 'queryLength' | 'rows' | 'pageMs';
type Name = 'listPainted' | 'shownPainted' | 'keystrokePainted';

/** A keystroke in the search field whose list has not painted yet. */
interface Typed {
  typedAt: number;
  length: number;
}

let asked: Promise<boolean> | null = null;
let on = false;
/** The first commit's paint, held until Rust has answered — the commit usually comes first. */
let firstPaint: { rows: number; pageMs: number; wallMs: number } | null = null;
let firstSeen = false;
let listMarked = false;
/** The last keydown in the field, waiting for the `input` that says how long the field became. */
let keyAt: number | null = null;
/** How long the field is now: a commit for any other length answers an older query. */
let fieldLength = 0;
let pending: Typed[] = [];
let undo: (() => void)[] = [];

/** The clipboard surface's search field (`ClipboardSurface.tsx`'s `.dibs-search`). */
function searchField(target: EventTarget | null): HTMLInputElement | null {
  return target instanceof HTMLInputElement && target.classList.contains('dibs-search') ? target : null;
}

function send(name: Name, wallMs: number, fields: Partial<Record<Field, number>>): void {
  // A refusal is Rust's to explain (`measure_mark`'s error); a mark lost is a gap the harness
  // reports as a missing count, never a failure the user could act on.
  invoke('measure_mark', { name, wallMs, fields }).catch(() => {});
}

/**
 * Call `fn` once the frame that follows has been put on screen: the next animation frame, then
 * one task later — a `MessageChannel` turn, which runs after the frame's rendering. `pageMs` is
 * `performance.now()` then.
 */
export function afterNextPaint(fn: (pageMs: number) => void): void {
  requestAnimationFrame(() => {
    const channel = new MessageChannel();
    channel.port1.onmessage = () => {
      channel.port1.close();
      fn(performance.now());
    };
    channel.port2.postMessage(null);
  });
}

function onKeyDown(event: KeyboardEvent): void {
  if (searchField(event.target) === null) return;
  keyAt = event.timeStamp;
}

function onInput(event: Event): void {
  const field = searchField(event.target);
  if (field === null) return;
  fieldLength = field.value.length;
  // Typing only: a deletion, a paste or an input method's composition is not the keystroke the
  // published number describes, and it still moves `fieldLength`.
  const typed = (event as InputEvent).inputType === 'insertText' && keyAt !== null;
  if (typed) pending.push({ typedAt: keyAt as number, length: fieldLength });
  keyAt = null;
}

function install(): void {
  const options = { capture: true, passive: true } as const;
  document.addEventListener('keydown', onKeyDown, options);
  document.addEventListener('input', onInput, options);
  undo.push(() => {
    document.removeEventListener('keydown', onKeyDown, options);
    document.removeEventListener('input', onInput, options);
  });
  let unlisten: (() => void) | null = null;
  let gone = false;
  onDibsEvent('surface:shown', (payload) => {
    if (payload.surface !== 'clipboard') return;
    afterNextPaint((pageMs) => send('shownPainted', Date.now(), { pageMs }));
  })
    .then((stop) => {
      if (gone) stop();
      else unlisten = stop;
    })
    .catch(() => {});
  undo.push(() => {
    gone = true;
    unlisten?.();
  });
}

function markFirstList(): void {
  if (listMarked || !on || firstPaint === null) return;
  listMarked = true;
  const { rows, pageMs, wallMs } = firstPaint;
  send('listPainted', wallMs, { rows, pageMs });
}

/**
 * Whether this launch is being measured. Asks Rust once and remembers; installs the listeners on
 * `true`. Never asks outside Tauri.
 */
export function enabled(): Promise<boolean> {
  if (asked === null) {
    asked = !isTauri
      ? Promise.resolve(false)
      : invoke<boolean>('measure_enabled')
          .then((answer) => answer === true)
          .catch(() => false);
    void asked.then((yes) => {
      if (!yes || on) return;
      on = true;
      install();
      markFirstList();
    });
  }
  return asked;
}

/**
 * A page of the list was committed: `settledKey` is `useClips`'s `mode \u0000 query`, `rows` how
 * many it holds. Called from a layout effect, so the paint that follows is this commit's.
 *
 * The first one is the list reaching the screen at launch. After that, a commit closes the latest
 * keystroke typed to its query's length — and only while the field is that long: the debounce
 * coalesces keystrokes, so a commit can answer a query the field has already moved past, and
 * pairing it with the keystroke after it would publish a paint that never showed that keystroke's
 * result. The keystrokes before the one it closes were coalesced away and are dropped.
 */
export function listCommitted(settledKey: string, rows: number): void {
  // Outside Tauri nothing is ever measured, so not even a frame is asked for: a browser tab, and
  // every other test of the panel, runs as if this file were not there.
  if (!isTauri) return;
  if (!firstSeen) {
    firstSeen = true;
    afterNextPaint((pageMs) => {
      firstPaint = { rows, pageMs, wallMs: Date.now() };
      markFirstList();
    });
    void enabled();
    return;
  }
  if (!on) return;
  const cut = settledKey.indexOf('\u0000');
  const length = (cut < 0 ? settledKey : settledKey.slice(cut + 1)).length;
  if (length !== fieldLength) return;
  let at = pending.length - 1;
  while (at >= 0 && pending[at]?.length !== length) at -= 1;
  const closed = pending[at];
  if (closed === undefined) return;
  const { typedAt } = closed;
  pending = pending.slice(at + 1);
  afterNextPaint((paintedAt) =>
    send('keystrokePainted', Date.now(), { typedAt, paintedAt, queryLength: length, rows }),
  );
}

/** Back to a page that has asked nothing and listens to nothing. */
export function __resetForTests(): void {
  for (const step of undo) step();
  undo = [];
  asked = null;
  on = false;
  firstPaint = null;
  firstSeen = false;
  listMarked = false;
  keyAt = null;
  fieldLength = 0;
  pending = [];
}
