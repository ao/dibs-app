/**
 * The Selection row: what was selected in the frontmost app when the panel opened, at the top of
 * All while Ask is on — one row, its own section named for the app ("Selected in Safari"), one
 * line of preview and the count of what would be sent.
 *
 * ## Where it sits, and why first
 *
 * It is not a result of the query. It is what the user was looking at a moment ago, read once per
 * panel show by Rust behind Ask's gates (`ask_selection`) and dropped on hide, so nothing the query
 * finds — an answer included — outranks its place. It stays while the panel is up and Ask is on,
 * whatever is typed, because "ask about what I selected" is a question the user may type *after*
 * looking at the list.
 *
 * ## And why it never takes the cursor
 *
 * ↵ on a freshly opened panel pastes the newest clip; it has since 0.1.0, and it is the reflex
 * the whole product is built round. A row drawn above it that took the cursor would turn that ↵
 * into "attach the selection" for every user, every time, with nothing on screen saying the
 * reflex had changed. So a cursor nobody moved starts on the first row *after* it, by the rest of
 * the list's own rule ([`startAfterSelection`]); ↑ reaches it. Only when it is the only row does
 * the cursor rest on it — and ↵ there attaches it and sends nothing, so even that cannot leave the
 * Mac on a reflex.
 */
import { formatCount } from '../ask/format';
import type { AskSelection } from '../ask/types';
import type { Row, Section } from './rows';

/** Constant, so the cursor and React's key follow it across rebuilds. There is only ever one. */
export const SELECTION_ROW_ID = 'selection';

/** The longest preview the row draws before it cuts with an ellipsis. */
export const SELECTION_PREVIEW_CHARS = 120;

/** "Selected in Safari", or "Selected text" when the app gave no name. */
export function selectionTitle(selection: AskSelection): string {
  const app = selection.appName?.trim() ?? '';
  return app === '' ? 'Selected text' : `Selected in ${app}`;
}

/**
 * The sections with the selection's leading them, or the sections as they were — always so under
 * the `?` (Help) sheet, which is a page of keys and prefixes, not a list of things to ask about: a
 * row of another app's text drawn above it was in the way of what the user asked to read.
 */
export function withSelection(sections: readonly Section[], selection: AskSelection | null): readonly Section[] {
  if (selection === null || sections.some((section) => section.id === 'help')) return sections;
  const row: Row = { type: 'selection', id: SELECTION_ROW_ID, selection };
  return [{ id: 'selection', title: selectionTitle(selection), rows: [row] }, ...sections];
}

/**
 * Where a cursor nobody moved starts: past the selection, at the index the rest of the list's own
 * rule gives (`topOfRest`, which sees only the rows after it). On the selection only when nothing
 * follows it.
 */
export function startAfterSelection(rows: readonly Row[], topOfRest: (rest: readonly Row[]) => number): number {
  const lead = rows[0]?.type === 'selection' && rows.length > 1 ? 1 : 0;
  return lead + topOfRest(rows.slice(lead));
}

/** One line: whitespace folded, cut with an ellipsis. */
export function selectionPreview(selection: AskSelection): string {
  const line = selection.text.replace(/\s+/g, ' ').trim();
  return line.length <= SELECTION_PREVIEW_CHARS ? line : `${line.slice(0, SELECTION_PREVIEW_CHARS - 1).trimEnd()}…`;
}

/** What would be sent: "1,204 characters", and "cut short" when Rust capped it. */
export function selectionCount(selection: AskSelection): string {
  const count = `${formatCount(selection.chars)} character${selection.chars === 1 ? '' : 's'}`;
  return selection.truncated ? `${count} · cut short` : count;
}
