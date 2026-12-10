/**
 * Undo and redo for the note editor, as a bounded ring of snapshots.
 *
 * ## Why the editor cannot use the textarea's own undo stack
 *
 * A `<textarea>` has a native undo stack, and it is unusable here — for two reasons that
 * both follow from this editor being a *controlled* React field that autosaves:
 *
 * 1. Assigning `value` from script resets the element's undo stack. Every keystroke in a
 *    controlled field is such an assignment, so the stack is cleared on the way in and ⌘Z
 *    either does nothing or takes back a whole phrase at once, depending on how the engine
 *    happened to batch.
 * 2. Every edit the editor makes *for* the user — a task toggle, a continued list, a ⌘B
 *    wrap — is also an assignment from script, so even a well-behaved native stack would
 *    not contain them.
 *
 * The history is therefore explicit. Tinycast ships its floating notes with no undo at all
 * (`No Undo Functionality in Floating Notes`, open, no maintainer reply), which is what
 * happens when this is left to the platform.
 *
 * ## Why snapshots, and why they are bounded
 *
 * Whole snapshots rather than a diff/patch log: a note is a few kilobytes, and a patch log
 * is a second text model that has to stay correct — its failure mode (a patch that no
 * longer applies, so ⌘Z silently corrupts the note) is far worse than the memory it saves.
 *
 * But snapshots of a long note are exactly where "keep everything" becomes a leak: 100
 * entries of a 100 KB note is 20 MB of UTF-16 held for as long as the panel lives, and the
 * panel lives until quit. So there are **two** ceilings — an entry count *and* a character
 * budget — and the oldest entries are dropped when either is passed. One ceiling would not
 * do: an entry count alone is unbounded in bytes, and a byte budget alone would let a short
 * note accumulate entries forever.
 *
 * ## Why coalescing, and where the seams are
 *
 * One entry per keystroke makes ⌘Z useless — taking back a sentence would be forty presses.
 * One entry per save makes it useless from the other end. The seams that matter are the
 * ones a person would call "a thing I did": a pause, a newline, a paste, a change of
 * direction (typing, then deleting), a jump to a different place in the text, and a move
 * between the title and the body. Everything between two seams is one entry.
 *
 * Pure, and every seam is asserted in `noteHistory.test.ts`, because "how much does one ⌘Z
 * take back" is a feel question that cannot be checked by looking at the screen.
 */

export type NoteField = 'title' | 'body';

/**
 * A whole editor state, including where the caret was when it was reached.
 *
 * The caret is part of the snapshot rather than an afterthought: an undo that restores the
 * text but drops the caret to the end of the note leaves the user hunting for where they
 * were, which is most of what makes undo feel broken in editors that get this wrong.
 */
export interface NoteSnapshot {
  readonly title: string;
  readonly body: string;
  /** Which field this state's caret belongs to. */
  readonly field: NoteField;
  readonly start: number;
  readonly end: number;
}

/**
 * The direction of the run `entries[index]` is currently absorbing, or `null` for
 * "closed" — which is what an undo, a redo, or a programmatic edit leaves behind.
 */
type Run = 'insert' | 'delete' | null;

export interface NoteHistory {
  /** Oldest first. `entries[index]` is the state on screen; never empty. */
  readonly entries: readonly NoteSnapshot[];
  readonly index: number;
  /** When `entries[index]` was last written, for the pause seam. */
  readonly at: number;
  readonly run: Run;
}

/** How many states are kept. Roughly a session's worth of distinct actions. */
export const HISTORY_ENTRY_LIMIT = 100;

/**
 * The other ceiling, in UTF-16 code units across every entry — about 800 KB of memory.
 * A note long enough to hit this gets a shorter history rather than a growing heap.
 */
export const HISTORY_CHAR_BUDGET = 400_000;

/**
 * How long a gap ends a typing run.
 *
 * Longer than the 400ms autosave debounce on purpose: a save is not a seam, and a history
 * whose entries lined up with writes would be a history of the network rather than of the
 * user. 700ms is about the pause between two words when someone stops to think.
 */
export const COALESCE_MS = 700;

/**
 * The largest single change that can join a run. Anything bigger is a paste, a drag, or a
 * cut — one gesture the user will expect one ⌘Z to reverse whole.
 */
export const COALESCE_MAX_EDIT = 24;

export function newHistory(initial: NoteSnapshot): NoteHistory {
  return { entries: [initial], index: 0, at: 0, run: null };
}

export function currentSnapshot(history: NoteHistory): NoteSnapshot {
  // `entries` is never empty: `newHistory` seeds it and `trim` always keeps at least two.
  return history.entries[history.index] ?? history.entries[0]!;
}

export function canUndo(history: NoteHistory): boolean {
  return history.index > 0;
}

export function canRedo(history: NoteHistory): boolean {
  return history.index < history.entries.length - 1;
}

/**
 * Record a keystroke's worth of change, joining the open run when it belongs to it.
 *
 * A no-op when only the selection moved: moving the caret is not something ⌘Z should have
 * an opinion about, and recording it would spend the ring on nothing.
 */
export function recordEdit(history: NoteHistory, next: NoteSnapshot, at: number): NoteHistory {
  const top = currentSnapshot(history);
  if (top.title === next.title && top.body === next.body) return history;

  const change = describeChange(top, next);
  if (change !== null && absorbs(history, top, at, change)) {
    const entries = history.entries.slice(0, history.index + 1);
    entries[history.index] = next;
    return { entries, index: history.index, at, run: history.run };
  }
  return push(history, next, at, runOf(change));
}

/**
 * Record an edit the *editor* made — a task toggle, a continued list, a ⌘B wrap.
 *
 * Always its own entry, and it closes the run: these are discrete actions, and one ⌘Z has
 * to undo exactly one of them. Folding a toggle into the typing around it would make ⌘Z
 * take back a checkbox and a sentence together.
 */
export function recordStep(history: NoteHistory, next: NoteSnapshot, at: number): NoteHistory {
  const top = currentSnapshot(history);
  if (top.title === next.title && top.body === next.body) return history;
  return push(history, next, at, null);
}

export interface HistoryMove {
  readonly history: NoteHistory;
  readonly snapshot: NoteSnapshot;
}

/** One step back, or `null` at the oldest entry — which is the note as it was opened. */
export function undo(history: NoteHistory): HistoryMove | null {
  if (!canUndo(history)) return null;
  const index = history.index - 1;
  // `run: null`, so the next keystroke starts a fresh entry rather than overwriting the
  // state just restored — otherwise typing after an undo would eat the undo.
  return { history: { ...history, index, run: null }, snapshot: history.entries[index]! };
}

export function redo(history: NoteHistory): HistoryMove | null {
  if (!canRedo(history)) return null;
  const index = history.index + 1;
  return { history: { ...history, index, run: null }, snapshot: history.entries[index]! };
}

interface Change {
  readonly kind: 'insert' | 'delete' | 'replace';
  /** Offset of the first differing code unit. */
  readonly at: number;
  readonly removed: number;
  readonly inserted: string;
}

function runOf(change: Change | null): Run {
  if (change === null || change.kind === 'replace') return null;
  return change.kind;
}

/**
 * What changed between two snapshots of the *same* field, as one contiguous region.
 *
 * A common-prefix / common-suffix comparison, which is exact for the single-region edits a
 * keystroke or a paste produces — and that is all this is asked about. `null` means "not
 * describable as one region of one field", which every caller treats as a seam.
 */
function describeChange(before: NoteSnapshot, after: NoteSnapshot): Change | null {
  if (before.field !== after.field) return null;
  const was = before.field === 'title' ? before.title : before.body;
  const now = after.field === 'title' ? after.title : after.body;
  if (was === now) return null;

  const shortest = Math.min(was.length, now.length);
  let prefix = 0;
  while (prefix < shortest && was.charCodeAt(prefix) === now.charCodeAt(prefix)) prefix += 1;
  let suffix = 0;
  while (
    suffix < shortest - prefix &&
    was.charCodeAt(was.length - 1 - suffix) === now.charCodeAt(now.length - 1 - suffix)
  ) {
    suffix += 1;
  }

  const removed = was.length - prefix - suffix;
  const inserted = now.slice(prefix, now.length - suffix);
  const kind = removed === 0 ? 'insert' : inserted === '' ? 'delete' : 'replace';
  return { kind, at: prefix, removed, inserted };
}

/** Every seam, in one place, stated as the reasons a change does *not* join the run. */
function absorbs(
  history: NoteHistory,
  top: NoteSnapshot,
  at: number,
  change: Change,
): boolean {
  // A fresh run, a direction change (typing then deleting), or a select-and-replace.
  if (history.run === null || history.run !== change.kind) return false;
  // A pause. The user stopped, so this is a new thing they did.
  if (at - history.at > COALESCE_MS) return false;
  // A newline. A paragraph is the unit people expect one ⌘Z to take back.
  if (change.inserted.includes('\n')) return false;
  // A paste, a drag, or a cut of a selection.
  if (change.inserted.length + change.removed > COALESCE_MAX_EDIT) return false;

  // Contiguity: the run has to continue where it left off, or a click elsewhere followed by
  // typing would let one ⌘Z take back two edits in two places at once.
  //
  // Both arms hold for deletion because ⌫ and ⌦ leave the caret in different places — ⌫
  // moves it back over what it removed, ⌦ does not move it at all — and a run of either is
  // still one gesture.
  return change.at === top.start || change.at + change.removed === top.start;
}

function push(history: NoteHistory, next: NoteSnapshot, at: number, run: Run): NoteHistory {
  // Truncating at `index` is what makes redo a *branch* the next edit discards, rather than
  // a stale future that reappears after the user has typed something else.
  const entries = history.entries.slice(0, history.index + 1);
  entries.push(next);
  return trim({ entries, index: entries.length - 1, at, run });
}

function trim(history: NoteHistory): NoteHistory {
  const entries = history.entries;
  let drop = 0;
  let chars = 0;
  for (const entry of entries) chars += entry.title.length + entry.body.length;

  // Never below two entries: one is the state on screen and one is what ⌘Z goes back to, so
  // trimming past that would turn a long note's undo off rather than shorten it.
  while (
    entries.length - drop > 2 &&
    (entries.length - drop > HISTORY_ENTRY_LIMIT || chars > HISTORY_CHAR_BUDGET)
  ) {
    const oldest = entries[drop]!;
    chars -= oldest.title.length + oldest.body.length;
    drop += 1;
  }

  if (drop === 0) return history;
  return { ...history, entries: entries.slice(drop), index: Math.max(0, history.index - drop) };
}
