/**
 * A snippet row's keys, as rows of the chord table (`keymap/rowChords.ts`), so the Help sheet
 * lists them from the keys themselves.
 *
 * | Key on a snippet | Does |
 * |---|---|
 * | → or ⌘E | edits it |
 * | ⌥R (`hotkey.rename`) | edits it, on its name |
 * | ⌥S (`hotkey.secret`) | hides it, or shows it |
 * | ⌥⌫ (`hotkey.delete`) | deletes it — ⌘Z in `;` brings it back; a hidden one is erased at once |
 * | ⌘C | copies it, filled in — the field's own copy while it holds a selection |
 *
 * **While the field holds `name text`, → and ⌥⌫ are the field's**: the text is being typed, and
 * the caret's right and the word before it are what those keys do to text. ⌥⌫ there deleted the
 * snippet being filled in — erased it, when it was hidden (bug hunt 040 #3).
 *
 * ↵ (paste), ⇥ (complete the name), ⌘Z and ⌘↵ (which asks nothing here) mean the same on every
 * row of the chip, so they are `useSnippets`'s, not this table's.
 */
import { matchesChord, parseAccelerator } from '../accelerator';
import type { ChordAccelerators, ChordSpec, RowChord, RowOf } from '../keymap/rowChords';
import type { SnippetMatch } from './route';

/** What the snippet keys reach — `useSnippets`'s verbs, handed to the table by the surface. */
export interface SnippetChordEnv {
  readonly edit: (match: SnippetMatch, focus: 'body' | 'name') => void;
  readonly toggleSecret: (match: SnippetMatch) => void;
  readonly remove: (match: SnippetMatch) => void;
  readonly copy: (match: SnippetMatch) => void;
}

const accel = (value: string): ChordSpec => ({ kind: 'accelerator', accel: value });

function plain(event: KeyboardEvent): boolean {
  return !event.metaKey && !event.altKey && !event.ctrlKey && !event.shiftKey;
}

/** ⌘E — a snippet's editor. Settings refuses a hotkey recorded onto it (`keymap/fixedChords.ts`). */
export const SNIPPET_EDIT_CHORD = parseAccelerator('Cmd+E');
const COPY = parseAccelerator('Cmd+C');

/** The snippet under the cursor, when the row is one — not "New snippet…" or "nothing found". */
function matchOf(row: RowOf<'snippet'>): SnippetMatch | null {
  return row.snippet.kind === 'snippet' ? row.snippet.match : null;
}

/** The field holds `name text` (or `name `): the text after the name is being typed. */
function typingAfterTheName(row: RowOf<'snippet'>): boolean {
  return matchOf(row)?.input != null;
}

function snippetChord(
  id: string,
  label: string,
  spec: (accels: ChordAccelerators) => ChordSpec,
  matches: RowChord<'snippet'>['matches'],
  verb: (env: SnippetChordEnv, match: SnippetMatch) => void,
): RowChord<'snippet'> {
  return {
    id,
    label,
    spec,
    matches: (event, row, env) => matchOf(row) !== null && matches(event, row, env),
    run: (event, row, env) => {
      event.preventDefault();
      const match = matchOf(row);
      if (match !== null && env.snippets !== undefined) verb(env.snippets, match);
    },
  };
}

export const SNIPPET_CHORDS: readonly RowChord<'snippet'>[] = [
  snippetChord(
    'snippet.edit',
    'edit',
    () => accel('Right'),
    (event, row) => event.key === 'ArrowRight' && plain(event) && !typingAfterTheName(row),
    (env, m) => env.edit(m, 'body'),
  ),
  snippetChord('snippet.editKey', 'edit', () => accel('Cmd+E'), (event) => matchesChord(event, SNIPPET_EDIT_CHORD), (env, m) => env.edit(m, 'body')),
  snippetChord('snippet.rename', 'rename', (accels) => accel(accels.rename), (event, _row, env) => matchesChord(event, env.chords.rename), (env, m) =>
    env.edit(m, 'name'),
  ),
  snippetChord('snippet.secret', 'hide or show', (accels) => accel(accels.secret), (event, _row, env) => matchesChord(event, env.chords.secret), (env, m) =>
    env.toggleSecret(m),
  ),
  snippetChord(
    'snippet.delete',
    'delete',
    (accels) => accel(accels.remove),
    (event, row, env) => matchesChord(event, env.chords.remove) && !typingAfterTheName(row),
    (env, m) => env.remove(m),
  ),
  snippetChord(
    'snippet.copy',
    'copy, filled in',
    () => accel('Cmd+C'),
    (event, _row, env) => matchesChord(event, COPY) && !env.fieldSelecting(),
    (env, m) => env.copy(m),
  ),
];
