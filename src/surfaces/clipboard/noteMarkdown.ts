/**
 * The Markdown a note understands, as line arithmetic over the note's own text.
 *
 * ## There is no new storage format
 *
 * A note is a string in `Note.body` and that does not change. A task is the six characters
 * `- [ ] `, a heading is a `#`, bold is a pair of asterisks — so a note written here opens
 * correctly in every other Markdown editor, and one pasted in from anywhere already works.
 * Checking a box is a **text edit**: it rewrites one line of the body, which is why undo
 * takes it back and autosave carries it out with no new IPC command and no schema change.
 *
 * Inline Markdown formatting is the single most-reacted open issue on the nearest rival, and
 * task checkboxes are open there too. Both are cheap *because* they are text.
 *
 * ## Why this is not `marked`
 *
 * `src/surfaces/ask/Markdown.tsx` already renders Markdown with marked's lexer, and it is
 * the wrong tool here. Its output is a token tree with no offsets back into the source, and
 * every operation in this file needs exactly that: clicking a checkbox has to know *which
 * line* of the body to rewrite, and ↵ has to know what the line under the caret is. A parser
 * that loses the source offsets cannot answer either question, and recovering them by
 * matching text back is a guess. So the read view is a line model — which is also all a note
 * needs, because the block structure of a note people actually write is lines.
 *
 * Pure, so the offset arithmetic is asserted directly. Every one of these functions returns
 * new text plus where the caret goes, and the caret is the half that is invisible in a
 * screenshot and immediately wrong in use.
 */

/** A logical line, with where it sits in the whole text. */
export interface LineSpan {
  readonly start: number;
  /** Exclusive, and never includes the newline. */
  readonly end: number;
  readonly text: string;
}

/** The line an offset falls on. A caret at a line's end belongs to that line, not the next. */
export function lineAt(text: string, offset: number): LineSpan {
  const at = Math.max(0, Math.min(offset, text.length));
  const start = text.lastIndexOf('\n', at - 1) + 1;
  const nl = text.indexOf('\n', at);
  const end = nl === -1 ? text.length : nl;
  return { start, end, text: text.slice(start, end) };
}

/** Every line, in order. An empty text is one empty line, the same as a textarea shows. */
export function lineSpans(text: string): readonly LineSpan[] {
  const out: LineSpan[] = [];
  let start = 0;
  for (;;) {
    const nl = text.indexOf('\n', start);
    const end = nl === -1 ? text.length : nl;
    out.push({ start, end, text: text.slice(start, end) });
    if (nl === -1) return out;
    start = nl + 1;
  }
}

const TASK = /^(\s*)([-*+])(\s+)\[([ xX])\](\s?)(.*)$/;
const BULLET = /^(\s*)([-*+])(\s+)(.*)$/;
const ORDERED = /^(\s*)(\d+)([.)])(\s+)(.*)$/;
const HEADING = /^(#{1,6})\s+(.*)$/;

export interface Task {
  readonly indent: string;
  readonly checked: boolean;
  /** The text after the box, which is what the read view shows beside the checkbox. */
  readonly label: string;
}

/** `- [x] ship it` → a task. Anything else → `null`. */
export function parseTask(line: string): Task | null {
  const m = TASK.exec(line);
  if (m === null) return null;
  return { indent: m[1]!, checked: m[4]! !== ' ', label: m[6]! };
}

interface LineEdit {
  readonly line: string;
  /** Offset *within the line* at which the change happened. */
  readonly at: number;
  /** How much longer the line got. Negative when it got shorter. */
  readonly shift: number;
}

/**
 * Make this line a task, or flip the box if it already is one.
 *
 * Deliberately a toggle of the *box* rather than of the marker: once a line is a task,
 * pressing the chord again ticks it rather than removing the checkbox. Two presses therefore
 * return the line to how it was, which is what a toggle has to do — and taking the marker
 * away again is ⌘Z, which now exists.
 */
function toggleTaskLine(line: string): LineEdit {
  const task = TASK.exec(line);
  if (task !== null) {
    const box = task[1]!.length + task[2]!.length + task[3]!.length + 1;
    const flipped = task[4]! === ' ' ? 'x' : ' ';
    return { line: line.slice(0, box) + flipped + line.slice(box + 1), at: box, shift: 0 };
  }

  // An existing list item keeps its own marker — a checked ordered item is `1. [x] …`, which
  // GitHub-flavoured Markdown renders as a task, so switching it to a dash would be
  // rewriting the user's list style to say something the text already says.
  const bullet = BULLET.exec(line);
  if (bullet !== null) {
    const at = bullet[1]!.length + bullet[2]!.length + bullet[3]!.length;
    return { line: line.slice(0, at) + '[ ] ' + line.slice(at), at, shift: 4 };
  }
  const ordered = ORDERED.exec(line);
  if (ordered !== null) {
    const at = ordered[1]!.length + ordered[2]!.length + ordered[3]!.length + ordered[4]!.length;
    return { line: line.slice(0, at) + '[ ] ' + line.slice(at), at, shift: 4 };
  }

  const indent = /^\s*/.exec(line)![0];
  if (line.trim() === '') {
    // A blank line becomes an empty task rather than gaining one below it: the user put the
    // caret on an empty line and asked for a checkbox, and that is where it goes.
    const next = indent + '- [ ] ';
    return { line: next, at: indent.length, shift: next.length - line.length };
  }
  return { line: indent + '- [ ] ' + line.slice(indent.length), at: indent.length, shift: 6 };
}

export interface TextEdit {
  readonly text: string;
  readonly caret: number;
}

/** Toggle the task on the line `offset` falls on, keeping the caret with its words. */
export function toggleTaskAt(text: string, offset: number): TextEdit {
  const line = lineAt(text, offset);
  const edit = toggleTaskLine(line.text);
  const next = text.slice(0, line.start) + edit.line + text.slice(line.end);
  const caret = offset >= line.start + edit.at ? offset + edit.shift : offset;
  return { text: next, caret: Math.max(line.start, Math.min(caret, line.start + edit.line.length)) };
}

interface Marker {
  readonly indent: string;
  readonly label: string;
  /** What the *next* item's marker is, without the indent. */
  readonly next: string;
}

function listMarker(line: string): Marker | null {
  const task = TASK.exec(line);
  // Unchecked, always. Continuing a done list with a pre-ticked box would record work
  // nobody did.
  if (task !== null) return { indent: task[1]!, label: task[6]!, next: `${task[2]!} [ ] ` };

  const bullet = BULLET.exec(line);
  if (bullet !== null) return { indent: bullet[1]!, label: bullet[4]!, next: `${bullet[2]!} ` };

  const ordered = ORDERED.exec(line);
  if (ordered !== null) {
    return {
      indent: ordered[1]!,
      label: ordered[5]!,
      next: `${Number(ordered[2]!) + 1}${ordered[3]!} `,
    };
  }
  return null;
}

/**
 * What ↵ should do when the caret is in a list, or `null` to let the textarea insert its own
 * newline.
 *
 * Two behaviours, both of them what every Markdown editor does — and the second is the one
 * that matters: pressing ↵ on an *empty* item ends the list instead of adding another empty
 * one. Without it the only way out of a list is to delete a marker by hand, which is the
 * thing that makes auto-continuation feel like a trap rather than a help.
 *
 * Nothing happens mid-line. Splitting a line at the caret is what ↵ already means there, and
 * a split that also inserted a marker would move the user's second half into a bullet they
 * did not ask for.
 */
export function continueList(text: string, caret: number): TextEdit | null {
  const line = lineAt(text, caret);
  if (text.slice(caret, line.end).trim() !== '') return null;

  const marker = listMarker(line.text);
  if (marker === null) return null;

  if (marker.label.trim() === '') {
    const at = line.start + marker.indent.length;
    return { text: text.slice(0, at) + text.slice(line.end), caret: at };
  }

  const inserted = `\n${marker.indent}${marker.next}`;
  return { text: text.slice(0, caret) + inserted + text.slice(caret), caret: caret + inserted.length };
}

export const BOLD_MARKER = '**';
export const ITALIC_MARKER = '*';

export interface WrapEdit {
  readonly text: string;
  readonly start: number;
  readonly end: number;
}

/**
 * ⌘B / ⌘I over a selection: wrap it, or unwrap it if it is already wrapped.
 *
 * Toggling rather than always wrapping, because a chord that only ever adds asterisks turns
 * a second press into `****text****` — and the second press is how a user checks what the
 * first one did.
 */
export function wrapSelection(text: string, start: number, end: number, marker: string): WrapEdit {
  const len = marker.length;
  const lo = Math.max(0, Math.min(start, text.length));
  const hi = Math.max(lo, Math.min(end, text.length));

  // Whitespace moves outside the markers. `**foo **` is not emphasis in any Markdown
  // dialect, and double-clicking a word selects the space after it in most of them.
  let from = lo;
  let to = hi;
  while (from < to && /\s/.test(text.charAt(from))) from += 1;
  while (to > from && /\s/.test(text.charAt(to - 1))) to -= 1;

  if (from === to) {
    // Nothing selected: leave the caret between a fresh pair, so ⌘B and then typing produces
    // bold text — which is what the chord means in every editor that has it.
    return {
      text: text.slice(0, lo) + marker + marker + text.slice(lo),
      start: lo + len,
      end: lo + len,
    };
  }

  if (isWrapped(text, from, to, marker)) {
    return {
      text: text.slice(0, from - len) + text.slice(from, to) + text.slice(to + len),
      start: from - len,
      end: to - len,
    };
  }

  return {
    text: text.slice(0, from) + marker + text.slice(from, to) + marker + text.slice(to),
    start: from + len,
    end: to + len,
  };
}

function isWrapped(text: string, from: number, to: number, marker: string): boolean {
  const len = marker.length;
  if (from < len || to + len > text.length) return false;
  if (text.slice(from - len, from) !== marker || text.slice(to, to + len) !== marker) return false;
  // The single `*` inside `**bold**` is not italics. Unwrapping it there would silently
  // demote bold to italic — a chord that damages the text it was asked to describe.
  if (len === 1 && (text.charAt(from - 2) === marker || text.charAt(to + 1) === marker)) {
    return false;
  }
  return true;
}

export type ReadBlock =
  | { readonly kind: 'heading'; readonly level: number; readonly line: LineSpan; readonly text: string }
  | {
      readonly kind: 'task';
      readonly checked: boolean;
      readonly depth: number;
      readonly line: LineSpan;
      readonly text: string;
    }
  | { readonly kind: 'bullet'; readonly depth: number; readonly line: LineSpan; readonly text: string }
  | { readonly kind: 'blank'; readonly line: LineSpan }
  | { readonly kind: 'text'; readonly line: LineSpan; readonly text: string };

/** Nesting past this is drawn flat: a note is 480px wide and an indent costs a lot of it. */
const MAX_DEPTH = 3;

function depthOf(indent: string): number {
  // Two spaces or one tab per level, which is what every editor emits for a nested list.
  const columns = indent.replace(/\t/g, '  ').length;
  return Math.min(MAX_DEPTH, Math.floor(columns / 2));
}

/**
 * The note as blocks to draw, each carrying the line it came from.
 *
 * The `line` is the load-bearing part: it is what lets a click on a checkbox rewrite exactly
 * that line of the body, with no second copy of the text and no mapping to keep in step.
 */
export function readBlocks(text: string): readonly ReadBlock[] {
  return lineSpans(text).map((line): ReadBlock => {
    const heading = HEADING.exec(line.text);
    if (heading !== null) {
      return { kind: 'heading', level: heading[1]!.length, line, text: heading[2]! };
    }
    const task = parseTask(line.text);
    if (task !== null) {
      return {
        kind: 'task',
        checked: task.checked,
        depth: depthOf(task.indent),
        line,
        text: task.label,
      };
    }
    const bullet = BULLET.exec(line.text);
    if (bullet !== null) {
      return { kind: 'bullet', depth: depthOf(bullet[1]!), line, text: bullet[4]! };
    }
    if (line.text.trim() === '') return { kind: 'blank', line };
    return { kind: 'text', line, text: line.text };
  });
}

export interface InlineSpan {
  readonly kind: 'plain' | 'strong' | 'em' | 'code';
  readonly text: string;
}

/**
 * One line's inline emphasis, as a flat run of spans.
 *
 * Flat rather than nested, and that is a deliberate ceiling: bold-inside-italic is rare in a
 * note and a nested tokeniser is a parser. What this has to get right is the common case and
 * the *harmful* case — `snake_case_name` must not become two emphases, which is why `_`
 * cannot open or close inside a word (CommonMark's own rule, and the reason it has it).
 */
export function inlineSpans(text: string): readonly InlineSpan[] {
  const out: InlineSpan[] = [];
  let plain = '';
  let i = 0;

  const flush = () => {
    if (plain !== '') {
      out.push({ kind: 'plain', text: plain });
      plain = '';
    }
  };

  while (i < text.length) {
    const ch = text.charAt(i);

    // Code first: backticks are literal, so `**` inside them is two asterisks.
    if (ch === '`') {
      const close = text.indexOf('`', i + 1);
      if (close > i + 1) {
        flush();
        out.push({ kind: 'code', text: text.slice(i + 1, close) });
        i = close + 1;
        continue;
      }
    } else if (text.startsWith(BOLD_MARKER, i)) {
      const close = text.indexOf(BOLD_MARKER, i + 2);
      if (close > i + 2) {
        flush();
        out.push({ kind: 'strong', text: text.slice(i + 2, close) });
        i = close + 2;
        continue;
      }
    } else if ((ch === '*' || ch === '_') && canOpen(text, i, ch)) {
      const close = closingAt(text, i + 1, ch);
      if (close > i + 1) {
        flush();
        out.push({ kind: 'em', text: text.slice(i + 1, close) });
        i = close + 1;
        continue;
      }
    }

    plain += ch;
    i += 1;
  }

  flush();
  return out;
}

const WORD = /\w/;

function canOpen(text: string, at: number, marker: string): boolean {
  if (/\s/.test(text.charAt(at + 1)) || text.charAt(at + 1) === '') return false;
  // Intraword `_` is not emphasis — `snake_case_name`.
  return !(marker === '_' && WORD.test(text.charAt(at - 1)));
}

function closingAt(text: string, from: number, marker: string): number {
  for (let i = from; i < text.length; i += 1) {
    if (text.charAt(i) !== marker) continue;
    if (/\s/.test(text.charAt(i - 1))) continue;
    if (marker === '_' && WORD.test(text.charAt(i + 1))) continue;
    return i;
  }
  return -1;
}
