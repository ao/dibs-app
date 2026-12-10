/**
 * A file row's keys — `ROW_CHORDS.file` (`keymap/rowChords.ts`), kept here beside the verbs they
 * reach so the file feature is one folder.
 *
 * | Key | On a file row |
 * |---|---|
 * | ⌘R | reveal in Finder |
 * | ⌘C | copy its path (the field's own copy while it holds a selection) |
 * | → (with the caret at the end of the field) | into a folder — the field becomes its path; on a file, its actions |
 * | ⌘↑, or ← at the end of a path ending in `/` | up a folder |
 * | ⌘[ ⌘] | back and forward through the folders visited |
 * | ⌘Y (`hotkey.togglePreview`) | Quick Look, over the panel |
 * | ⌘T | a terminal there |
 * | ⌥↵ (`hotkey.pasteAs`) | paste as… — path, `~` path, quoted, the file, a Markdown link, `[[link]]` |
 *
 * ↵ (open, or reveal anything that would run), ⌘↵ (attach to Ask) and ⌘K (the actions) are keys
 * every row has, so they are the surface's, not this table's — `rowChords.test.ts` holds that.
 *
 * Each matcher answers its key whatever the state, and each `run` decides what the key does now:
 * ← goes up only at the end of a folder path, and → goes in only with the caret at the end of the
 * field; otherwise each leaves the caret to move as it always did (no `preventDefault`), so a path
 * being edited can be. So the Help sheet's keys and the matchers can be held to each other.
 */
import type { FileHit } from '@dibs/api';
import { matchesChord, parseAccelerator } from '../accelerator';
import type { ChordSpec, RowAccelerators, RowChord, RowChordEnv } from '../keymap/rowChords';

/** The file verbs the keys reach — the surface's (`useFileMode`). */
export interface FileChordEnv {
  /** → on a folder: the field becomes its path. */
  readonly into: (file: FileHit) => void;
  /** → on a file: its verbs, the ⌘K panel. */
  readonly actions: (file: FileHit) => void;
  /** ⌘↑ — or ← when it may. Whether the field went up. */
  readonly up: () => boolean;
  /** Whether ← goes up now: the field ends in `/` and the caret is at its end. */
  readonly leftGoesUp: () => boolean;
  /** Whether the caret is at the end of the field, with nothing selected — where → acts. */
  readonly caretAtEnd: () => boolean;
  readonly back: () => void;
  readonly forward: () => void;
  readonly quickLook: (file: FileHit) => void;
  readonly terminal: (file: FileHit) => void;
  readonly pasteAs: (file: FileHit) => void;
}

const accel = (value: string): ChordSpec => ({ kind: 'accelerator', accel: value });

/** ⌘ and nothing else held, by physical key. */
function commandOnly(event: KeyboardEvent): boolean {
  return event.metaKey && !event.altKey && !event.ctrlKey && !event.shiftKey;
}

function plain(event: KeyboardEvent): boolean {
  return !event.metaKey && !event.altKey && !event.ctrlKey && !event.shiftKey;
}

/** A fixed chord, matched by physical key. */
function fixed(
  id: string,
  label: string,
  spec: string,
  run: (env: RowChordEnv, file: FileHit) => void,
): RowChord<'file'> {
  const chord = parseAccelerator(spec);
  return {
    id,
    label,
    spec: () => accel(spec),
    matches: (event) => matchesChord(event, chord),
    run: (event, row, env) => {
      event.preventDefault();
      run(env, row.file);
    },
  };
}

/** A chord that follows one of the user's settings, as the clip's verbs do. */
function setting(
  id: string,
  label: string,
  key: keyof RowAccelerators,
  run: (env: RowChordEnv, file: FileHit) => void,
): RowChord<'file'> {
  return {
    id,
    label,
    spec: (accels) => accel(accels[key]),
    matches: (event, _row, env) => matchesChord(event, env.chords[key]),
    run: (event, row, env) => {
      event.preventDefault();
      run(env, row.file);
    },
  };
}

/** In precedence order; ids stable for tests and the Help sheet's React keys. */
export const FILE_CHORDS: readonly RowChord<'file'>[] = [
  {
    id: 'file.reveal',
    label: 'reveal in Finder',
    spec: () => accel('Cmd+R'),
    matches: (event) => commandOnly(event) && event.code === 'KeyR',
    run: (event, row, env) => {
      event.preventDefault();
      env.revealFile(row.file);
    },
  },
  {
    id: 'file.copyPath',
    label: 'copy path',
    spec: () => accel('Cmd+C'),
    matches: (event, _row, env) => commandOnly(event) && event.code === 'KeyC' && !env.fieldSelecting(),
    run: (event, row, env) => {
      event.preventDefault();
      env.copyFilePath(row.file);
    },
  },
  {
    id: 'file.into',
    label: 'into a folder, or a file’s actions',
    spec: () => accel('Right'),
    matches: (event) => event.key === 'ArrowRight' && plain(event),
    run: (event, row, env) => {
      // Anywhere but the end of the field, → is the caret's, as ← is.
      if (env.files === undefined || !env.files.caretAtEnd()) return;
      event.preventDefault();
      if (row.file.isDir && !row.file.reveals) env.files.into(row.file);
      else env.files.actions(row.file);
    },
  },
  fixed('file.up', 'up a folder', 'Cmd+Up', (env) => {
    env.files?.up();
  }),
  {
    id: 'file.upLeft',
    label: 'up a folder, at the end of a folder path',
    spec: () => accel('Left'),
    matches: (event) => event.key === 'ArrowLeft' && plain(event),
    run: (event, _row, env) => {
      // Anywhere else ← is the caret's, and it moves as it always did.
      if (env.files === undefined || !env.files.leftGoesUp()) return;
      event.preventDefault();
      env.files.up();
    },
  },
  fixed('file.back', 'back', 'Cmd+BracketLeft', (env) => env.files?.back()),
  fixed('file.forward', 'forward', 'Cmd+BracketRight', (env) => env.files?.forward()),
  setting('file.quickLook', 'Quick Look', 'preview', (env, file) => env.files?.quickLook(file)),
  fixed('file.terminal', 'Terminal there', 'Cmd+T', (env, file) => env.files?.terminal(file)),
  setting('file.pasteAs', 'paste as…', 'pasteAs', (env, file) => env.files?.pasteAs(file)),
];
