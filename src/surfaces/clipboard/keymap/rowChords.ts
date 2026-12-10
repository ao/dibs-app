/**
 * All's per-row chords, as one table: which key does what on which kind of row.
 *
 * ## Why a table
 *
 * These used to be a run of `if`s inside `onMixedKeyDown` (`ClipboardSurface.tsx`), one block per
 * row kind. That shape had three costs, and the next features — files with a dozen keys of their
 * own (→ into a folder, ⌘↑ up, ⌘Y Quick Look, ⌘T Terminal), ask-or-attach on every row — would
 * have paid all three again:
 *
 * 1. **A chord could mean two things on one row and nothing said so.** Two `if`s that match the
 *    same key on the same row kind compile, and the second is dead code no reader notices.
 *    `rowChords.test.ts` now asserts it cannot happen, for every row kind, at the shipped
 *    settings.
 * 2. **The Help sheet could not list the keys without a second copy of them.** It reads this
 *    table ([`helpKeys`]), so a key added here is a key the sheet shows, and one removed is gone
 *    from both.
 * 3. **Each new row kind needed a new block in the one file every stream collides on.** A row
 *    kind's keys are now one entry in [`ROW_CHORDS`].
 *
 * ## What is here and what is not
 *
 * The keys whose meaning depends on the row under the cursor — and only those. ⌘Z (undo a delete),
 * ⌘↵ (ask, from any row), ⌘6–⌘9 (paste the nth clip), the arrows, ↵, ⇥ and ⎋ mean the same thing
 * on every row and stay in `onMixedKeyDown`, in the order they always ran: undo first, then this
 * table, then the ask — so a user who bound a clip verb to ⌘↵ keeps it, as before.
 *
 * **Order within a row kind is precedence**, and it is the order the `if`s ran in. The one place it
 * is load-bearing is ⌥<letter>: a clip's name (`pinAlias`) is reached by ⌥ and its letter, but
 * only after every configured ⌥ chord has been checked — so `hotkey.pin` (⌥P) costs P as an alias
 * and rebinding pin gives P back (`settings/schema.rs`'s `hotkey.rename` note). That is why the
 * alias entry is the last ⌥ entry on a clip row, and the test that holds it says so.
 *
 * ## The split
 *
 * The table says *which key on which row*; the surface says *what the verb does* ([`RowChordEnv`]),
 * because the verbs hold the surface's state — the selection, the preview, the toast. Each `run`
 * is the statement the old `if` ran, moved and not rewritten: the existing suite is the proof
 * that nothing a user can press changed.
 */
import type { Answer, Clip, FileHit } from '@dibs/api';
import {
  formatAccelerator,
  matchesChord,
  parseAccelerator,
  pinAliasLetter,
  type Chord,
} from '../accelerator';
import { isAnswerCopy } from '../AnswerRow';
import { ADD_TO_BOARD_CHORD, BOARD_CHORDS, CLIP_IN_BOARD_CHORDS, type BoardChordEnv } from '../boards/boardChords';
import { FILE_CHORDS, type FileChordEnv } from '../files/fileChords';
import { SNIPPET_CHORDS, type SnippetChordEnv } from '../snippets/snippetChords';
import { SETTINGS_PANE_CHORDS, type SettingsPaneChordEnv } from '../settingsPanes/paneChords';
import { rowTypeLabel, type Row } from '../rows';
import { isMakeStickyChord, MAKE_STICKY_ACCELERATOR } from '../../stickies/stickyChord';
import { noteTitle } from '../notesIpc';
import { fieldHasSelection, isCopyChord } from '../VaultRow';
import type { VaultHit } from '../vaultIpc';

export type RowKind = Row['type'];

/** The row of one kind. */
export type RowOf<K extends RowKind> = Extract<Row, { readonly type: K }>;

/**
 * The chords a clip's verbs are bound to — the `hotkey.*` settings, as stored (`Alt+P`).
 *
 * Strings, because they are what the Help sheet prints (`formatAccelerator`) and what
 * `rowChords.test.ts` reads the shipped defaults as; [`parseRowChords`] makes the matchers.
 */
export interface RowAccelerators {
  /** `hotkey.togglePreview` */
  readonly preview: string;
  /** `hotkey.pin` */
  readonly pin: string;
  /** `hotkey.rename` */
  readonly rename: string;
  /** `hotkey.secret` */
  readonly secret: string;
  /** `hotkey.openSource` */
  readonly openSource: string;
  /** `hotkey.pasteAs` */
  readonly pasteAs: string;
  /** `hotkey.delete` */
  readonly remove: string;
  /** `hotkey.actions` — ⌘K, the second key to a row's verbs beside → */
  readonly actions: string;
}

/**
 * [`RowAccelerators`] and the boards' one, `hotkey.addToBoard` — "Add to board…" on a clip,
 * unbound as shipped. Optional, so a surface with no boards (and every caller that names the
 * clip verbs by key) is unchanged: absent is unbound.
 */
export interface ChordAccelerators extends RowAccelerators {
  readonly addToBoard?: string;
}

/** [`RowAccelerators`], parsed. `null` for a setting that names no key, which then never fires. */
export type RowChordSet = { readonly [K in keyof ChordAccelerators]-?: Chord | null };

export function parseRowChords(accels: ChordAccelerators): RowChordSet {
  return {
    preview: parseAccelerator(accels.preview),
    pin: parseAccelerator(accels.pin),
    rename: parseAccelerator(accels.rename),
    secret: parseAccelerator(accels.secret),
    openSource: parseAccelerator(accels.openSource),
    pasteAs: parseAccelerator(accels.pasteAs),
    remove: parseAccelerator(accels.remove),
    actions: parseAccelerator(accels.actions),
    addToBoard: parseAccelerator(accels.addToBoard ?? ''),
  };
}

/** What the verbs do. The surface's; see the module header for why. */
export interface RowChordEnv {
  /** The user's chords, parsed once per settings change (`useMemo` in the surface). */
  readonly chords: RowChordSet;
  /** On an image, full size; on anything else, the preview pane opens or closes. */
  readonly preview: (clip: Clip) => void;
  readonly togglePin: (clip: Clip) => void;
  readonly startRename: (clip: Clip) => void;
  readonly toggleSecret: (clip: Clip) => void;
  /** *Open where I copied this* (`recall/back.rs`). */
  readonly openSource: (clip: Clip) => void;
  /** "Paste table as…". */
  readonly openPasteAs: (clip: Clip) => void;
  readonly removeClip: (clip: Clip) => void;
  /**
   * Paste the clip named `alias`, from anywhere in the list, putting the cursor on it. Whether
   * there was one — when not, the key is still spent but nothing is prevented, as before.
   */
  readonly pasteAliased: (alias: string) => boolean;
  /** → or ⌘K — the verbs for this clip or application (`ActionsPanel`). */
  readonly openActions: (row: RowOf<'clip'> | RowOf<'app'>) => void;
  /** ⌘C on the answer row: its value, copied, and said. */
  readonly copyAnswer: (answer: Answer) => void;
  /** ⌘C on a vault row: `claimVaultCopy`, which says whether it took the key. */
  readonly copyVaultLink: (event: KeyboardEvent, hit: VaultHit) => boolean;
  /** ⌘R on a file row: shown in Finder (`files_open` with reveal). */
  readonly revealFile: (file: FileHit) => void;
  /** ⌘C on a file row: its path, copied, and said. */
  readonly copyFilePath: (file: FileHit) => void;
  /** Whether the search field holds a selection — which ⌘C copies, not a file row's path. */
  readonly fieldSelecting: () => boolean;
  /**
   * A file row's other keys — into a folder, up, back and forward, Quick Look, a terminal, paste
   * as… (`files/fileChords.ts`). Absent, those keys are answered and do nothing.
   */
  readonly files?: FileChordEnv;
  /** A board open under the `@boards` chip: the chords `within: 'board'` answer only then. */
  readonly inBoard?: boolean;
  /** The board verbs (`boards/boardChords.ts`). Absent, a board row's keys do nothing. */
  readonly boards?: BoardChordEnv;
  /** The snippet verbs (`snippets/snippetChords.ts`). Absent, a snippet row's keys do nothing. */
  readonly snippets?: SnippetChordEnv;
  /** A System Settings row's verbs (`settingsPanes/paneChords.ts`). Absent, its keys do nothing. */
  readonly settingsPanes?: SettingsPaneChordEnv;
  /**
   * ⌥⌘S on a note row: make it a sticky (`stickies/hubHooks.ts`), with the note's name for what
   * the hub says if it cannot. Absent, the key is not a note row's and falls through.
   */
  readonly makeSticky?: (noteId: string, name: string) => void;
}

/**
 * How a chord is written down — for the Help sheet and for the test that no row kind has one
 * chord twice. The matcher is beside it in [`RowChord`]; `rowChords.test.ts` holds the two to
 * each other, so the sheet cannot name a key the row does not answer to.
 */
export type ChordSpec =
  /** An accelerator string: a setting's value, or a fixed one (`CmdOrCtrl+C`, `Right`). */
  | { readonly kind: 'accelerator'; readonly accel: string }
  /** ⌥ and any letter no chord above it on the row claims — a clip's name. */
  | { readonly kind: 'aliasLetters' };

export interface RowChord<K extends RowKind> {
  /** `clip.pin` — stable, for tests and for React keys on the Help sheet. */
  readonly id: string;
  /** What the Help sheet says it does, after the key: "pin". */
  readonly label: string;
  /** Which chord, given the user's settings. */
  readonly spec: (accels: ChordAccelerators) => ChordSpec;
  /** Whether this keystroke, on this row, is this chord. */
  readonly matches: (event: KeyboardEvent, row: RowOf<K>, env: RowChordEnv) => boolean;
  /**
   * For a chord matched by the character its key types rather than by the key's position (bug
   * class 4): that matcher, with no row to ask — what Settings judges a keystroke by
   * (`fixedChords.ts`). Absent, the chord is its key, as its spec says.
   */
  readonly typed?: (event: KeyboardEvent) => boolean;
  /** Do it. Calls `preventDefault` itself, exactly where the old code did. */
  readonly run: (event: KeyboardEvent, row: RowOf<K>, env: RowChordEnv) => void;
  /**
   * Where else the chord must be: `'board'`, a board open under the `@boards` chip
   * (`RowChordEnv.inBoard`). Earlier in its row's list than the chord it stands in for there, so
   * inside a board ⌥⌫ on a clip is "remove from board" and outside one it is "delete". The Help
   * sheet names the place.
   */
  readonly within?: 'board';
  /**
   * Where the chord answers, for the Help sheet, when its own `matches` already confines it to one
   * place: a board row's ⌥R ⌥⌫ ⌥⌘↑ ⌥⌘↓ work only under the `@boards` chip's list, not on a board
   * row in All's Boards section (final hunt 040 #14).
   */
  readonly helpWhere?: string;
  /**
   * A switch the chord's verb needs: while it is off the Help sheet leaves the chord out (see
   * [`helpKeys`]), and the surface passes no verb for it, so the key falls through. ⌥⌘S on a note
   * needs Stickies (`stickies.enabled`).
   */
  readonly needs?: keyof HelpOffers;
}

/** The switches a row chord can need, as the Help sheet is told them. Each is on unless `false`. */
export interface HelpOffers {
  readonly stickies?: boolean;
}

/** The ⌘C an answer row answers to. `CmdOrCtrl`, as it always was — ⌃C where there is no ⌘. */
const ANSWER_COPY = 'CmdOrCtrl+C';
const ANSWER_COPY_CHORD = parseAccelerator(ANSWER_COPY);

const accel = (value: string): ChordSpec => ({ kind: 'accelerator', accel: value });

/** One of a clip's `hotkey.*` verbs. */
function clipVerb(
  id: string,
  label: string,
  setting: keyof RowAccelerators,
  verb: (env: RowChordEnv, clip: Clip) => void,
): RowChord<'clip'> {
  return {
    id,
    label,
    spec: (accels) => accel(accels[setting]),
    matches: (event, _row, env) => matchesChord(event, env.chords[setting]),
    run: (event, row, env) => {
      event.preventDefault();
      verb(env, row.ranked.clip);
    },
  };
}

/**
 * → — "the applications show in the list, when i hover over them i am not able to press right
 * key to get to their actions... the hotkey is shown however." Verb-object, on a clip and on an
 * application. Not on a note: there is no `ActionKind::Note`, so → there would open a panel
 * reading "no actions apply" and teach the gesture not to work. `event.key`, as it always was.
 */
function actionsChord<K extends 'clip' | 'app'>(kind: K): RowChord<K> {
  return {
    id: `${kind}.actions`,
    label: 'actions',
    spec: () => accel('Right'),
    matches: (event) =>
      event.key === 'ArrowRight' && !event.metaKey && !event.altKey && !event.ctrlKey && !event.shiftKey,
    run: (event, row, env) => {
      event.preventDefault();
      env.openActions(row);
    },
  };
}

/**
 * `hotkey.actions` (⌘K) — the same verbs as →, on the same two kinds of row.
 *
 * Only the Clips keymap read this chord, so once All became the view people live in (0.2.0) ⌘K
 * did nothing there. It is a row's key and not every row's, as → is: a note or a command has no
 * verbs, and the chord stays unclaimed on them.
 */
function actionsHotkey<K extends 'clip' | 'app'>(kind: K): RowChord<K> {
  return {
    id: `${kind}.actionsHotkey`,
    label: 'actions',
    spec: (accels) => accel(accels.actions),
    matches: (event, _row, env) => matchesChord(event, env.chords.actions),
    run: (event, row, env) => {
      event.preventDefault();
      env.openActions(row);
    },
  };
}

/**
 * Every row kind's chords, in precedence order. A kind with no entry has no keys of its own.
 *
 * Mapped by kind rather than one flat list, so the dispatch reads one short list per keystroke and
 * so "no chord twice on one row kind" is a property of each list on its own.
 */
export const ROW_CHORDS: { readonly [K in RowKind]?: readonly RowChord<K>[] } = {
  /**
   * A clip is a clip wherever it appears — "in that 'all' view, not all the hotkeys are there, for
   * example the 'name' something or 'pin' something." All is the view people live in, so
   * withholding a clip's verbs there withheld them in practice.
   */
  clip: [
    // On an image the preview chord goes straight to full size: a 400pt sidebar cannot show a
    // screenshot of a screen (the surface's `preview`).
    clipVerb('clip.preview', 'preview', 'preview', (env, clip) => env.preview(clip)),
    clipVerb('clip.pin', 'pin', 'pin', (env, clip) => env.togglePin(clip)),
    clipVerb('clip.rename', 'name', 'rename', (env, clip) => env.startRename(clip)),
    clipVerb('clip.secret', 'hide or show', 'secret', (env, clip) => env.toggleSecret(clip)),
    clipVerb('clip.openSource', 'open where it was copied', 'openSource', (env, clip) => env.openSource(clip)),
    clipVerb('clip.pasteAs', 'paste as…', 'pasteAs', (env, clip) => env.openPasteAs(clip)),
    // Inside a board, before "delete": ⌥⌫ there takes the clip off the board (`boards/boardChords.ts`).
    ...CLIP_IN_BOARD_CHORDS,
    // The clip this row carries — never a number. The mixed cursor's index is a position in a
    // mixed sequence, and `flat` drops the pins while ⌘2 has them collapsed (`allClips`).
    clipVerb('clip.remove', 'delete', 'remove', (env, clip) => env.removeClip(clip)),
    // Before the alias letters, like every configured chord: bound to an ⌥ letter, it costs it.
    ADD_TO_BOARD_CHORD,
    // Before the alias letters, like every configured chord: bound to ⌥K, it costs K as a name.
    actionsHotkey('clip'),
    {
      // ⌥<letter> jumps to the clip you named that letter — from anywhere in the mixed list,
      // because an alias is a promise that the letter reaches the thing. Last of the ⌥ chords:
      // see the module header.
      id: 'clip.alias',
      label: 'paste the clip you named with that letter',
      spec: () => ({ kind: 'aliasLetters' }),
      matches: (event) => pinAliasLetter(event) !== null,
      run: (event, _row, env) => {
        const alias = pinAliasLetter(event);
        if (alias !== null && env.pasteAliased(alias)) event.preventDefault();
      },
    },
    actionsChord('clip'),
  ],
  app: [actionsHotkey('app'), actionsChord('app')],
  /** The answer row: ⌘C copies its value and leaves the panel open — unless the field has a selection. */
  calc: [
    {
      id: 'calc.copy',
      label: 'copy',
      spec: () => accel(ANSWER_COPY),
      matches: (event, row) => isAnswerCopy(event, row.calc, (e) => matchesChord(e, ANSWER_COPY_CHORD)),
      run: (event, row, env) => {
        event.preventDefault();
        env.copyAnswer(row.calc);
      },
    },
  ],
  /** A vault row: ⌘C copies its `[[link]]` — unless the field has a selection. */
  vault: [
    {
      id: 'vault.copyLink',
      label: 'copy link',
      spec: () => accel('Cmd+C'),
      matches: (event) => isCopyChord(event) && !fieldHasSelection(),
      run: (event, row, env) => {
        env.copyVaultLink(event, row.hit);
      },
    },
  ],
  /**
   * A file row (`/…`, `~…`): ⌘R reveals it, ⌘C copies its path, → goes into a folder, ⌘↑ up, ⌘[ ⌘]
   * back and forward, ⌘Y Quick Look, ⌘T a terminal, ⌥↵ paste as… — `files/fileChords.ts`, beside
   * the verbs — and ⌘K its verbs, last, as the surface checked it after them. ⌘↵ stays the ask it
   * is on every row.
   */
  file: [...FILE_CHORDS, fileActionsHotkey()],
  /** A board in the `@boards` list: → opens it, ⌥R renames, ⌥⌫ deletes the board, ⌥⌘↑ ⌥⌘↓ move it. */
  board: BOARD_CHORDS,
  /** A snippet under `;`: → or ⌘E edits, ⌥R its name, ⌥S hides, ⌥⌫ deletes, ⌘C copies it filled in. */
  snippet: SNIPPET_CHORDS,
  /** A System Settings row: → a pane's pages, ⌥↵ a page's pane, ⌘C its link. */
  settingsPane: SETTINGS_PANE_CHORDS,
  /**
   * A Dibs note: ⌥⌘S keeps it on screen as a sticky (`stickies/`). Its only key of its own — ↵
   * opens it and the AI verbs are every row's — and the reason ⌘K is not one: there is no
   * `ActionKind::Note`, so a note has no verb list to open.
   */
  note: [
    {
      id: 'note.makeSticky',
      label: 'make it a sticky',
      needs: 'stickies',
      spec: () => accel(MAKE_STICKY_ACCELERATOR),
      matches: (event, _row, env) => env.makeSticky !== undefined && isMakeStickyChord(event),
      typed: isMakeStickyChord,
      run: (event, row, env) => {
        event.preventDefault();
        env.makeSticky?.(row.id, noteTitle(row.note));
      },
    },
  ],
};

/**
 * `hotkey.actions` (⌘K) on a file row: its verbs (`actions::fileverbs`), as → opens them on a file.
 * It was the surface's own `if`, after this table — so the Help sheet, which reads only the table,
 * never listed it (bug hunt 030, I9). Last in the file list, where that `if` ran.
 */
function fileActionsHotkey(): RowChord<'file'> {
  return {
    id: 'file.actionsHotkey',
    label: 'actions',
    spec: (accels) => accel(accels.actions),
    matches: (event, _row, env) => matchesChord(event, env.chords.actions),
    run: (event, row, env) => {
      event.preventDefault();
      env.files?.actions(row.file);
    },
  };
}

/** The chords of one row kind, typed to it. One cast, here, rather than one per caller. */
export function chordsFor<K extends RowKind>(kind: K): readonly RowChord<K>[] {
  return (ROW_CHORDS[kind] ?? []) as readonly RowChord<K>[];
}

/**
 * Run the first chord on `row`'s list that this keystroke is, and say whether one was. `false`
 * means the key is not a row chord here, and the caller goes on to the keys every row shares.
 */
export function dispatchRowChord(event: KeyboardEvent, row: Row | undefined, env: RowChordEnv): boolean {
  if (row === undefined) return false;
  return dispatchFor(event, row, env);
}

function dispatchFor<K extends RowKind>(event: KeyboardEvent, row: RowOf<K>, env: RowChordEnv): boolean {
  for (const chord of chordsFor(row.type as K)) {
    if (chord.within === 'board' && env.inBoard !== true) continue;
    if (chord.matches(event, row, env)) {
      chord.run(event, row, env);
      return true;
    }
  }
  return false;
}

/**
 * A spec as the Help sheet prints it: `⌥P`, `⌘C`, `→`, `⌥ letter`. Empty for a key that is unbound.
 *
 * `⌥ letter`, not `⌥A–Z`: the letters a configured chord holds (⌥P, ⌥R, ⌥S as shipped) are not
 * names, and ⌥E ⌥I ⌥U ⌥N and ⌥backtick are dead keys that leave an accent in the field (AGENTS.md §2) —
 * a range would name chords that do something else, or nothing.
 */
export function chordLabel(spec: ChordSpec): string {
  return spec.kind === 'aliasLetters' ? '⌥ letter' : formatAccelerator(spec.accel);
}

/** One row kind's keys, for the Help sheet. */
export interface HelpKeyGroup {
  readonly kind: RowKind;
  /** "Clip", "File" — `rowTypeLabel`, the words the footer's count already uses. */
  readonly title: string;
  readonly keys: readonly { readonly id: string; readonly keys: string; readonly label: string }[];
}

/** The order the Help sheet lists the row kinds in: the commonest row first. */
const HELP_ORDER: readonly RowKind[] = ['clip', 'app', 'note', 'file', 'calc', 'vault', 'board', 'snippet'];

/** What the Help sheet says a chord does — with where, for one that answers only in one place. */
function helpLabel(chord: { readonly label: string; readonly within?: 'board'; readonly helpWhere?: string }): string {
  if (chord.within === 'board') return `in a board: ${chord.label}`;
  return chord.helpWhere !== undefined ? `${chord.helpWhere}: ${chord.label}` : chord.label;
}

/**
 * The Help sheet's key list, generated from [`ROW_CHORDS`] at the user's own chords. A key that is
 * unbound (a setting that names no key), or whose verb needs a switch that is off (`offers`), is
 * left out rather than printed blank, since a key the sheet names must be one that works.
 */
export function helpKeys(accels: ChordAccelerators, offers: HelpOffers = {}): readonly HelpKeyGroup[] {
  const kinds = [...HELP_ORDER, ...(Object.keys(ROW_CHORDS) as RowKind[]).filter((k) => !HELP_ORDER.includes(k))];
  return kinds
    .map((kind) => ({
      kind,
      title: rowTypeLabel(kind),
      keys: chordsFor(kind)
        .filter((chord) => chord.needs === undefined || offers[chord.needs] !== false)
        .map((chord) => ({ id: chord.id, keys: chordLabel(chord.spec(accels)), label: helpLabel(chord) }))
        .filter((key) => key.keys !== ''),
    }))
    .filter((group) => group.keys.length > 0);
}
