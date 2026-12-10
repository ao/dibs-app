/**
 * The panel's chords that are no setting, for Settings to refuse a hotkey of the panel's recorded
 * onto one — read from the panel's own key tables, not listed again here.
 *
 * **One rule** (final hunt 040's nit, then ff1's re-check): none of the panel's own hotkeys — pin,
 * rename, delete, hide, preview, "Add to board…", the action panel's, the stack's, Ask's in-window
 * key — may be recorded onto one of these. The keymaps read a user's chord and these in a fixed
 * order, and either way one of the two dies: recorded onto ⌘⇧R, "Add to board…" took Rewrite from
 * every clip, since a clip's own keys are read before the verbs; recorded onto ⌘., any of them never
 * fired, since the stop key is read before every row's.
 *
 * **Every one of them** (the UI re-check, #19). A list written by hand had six, and missed ⌘Z, ⌘1–⌘9,
 * ⌘, ⌘Q and a file row's ⌘R ⌘C ⌘T ⌘[ ⌘] ⌘↑. So the list is built from what the panel answers:
 * - the keys every row answers (`everyRow.ts`: ⌘↵, ⌘Z, ⌘., ⌘6–⌘9, the AI verbs);
 * - each kind of row's own fixed keys (`rowChords.ts`'s `ROW_CHORDS`: a chord whose spec does not
 *   follow the user's settings);
 * - an open board's and `;`'s (`levelKeys.ts`);
 * - and the hub's, which live in `ClipboardSurface`'s `onHubKeyDown` (⌘1–⌘5, ⌘, ⌘Q) and the search
 *   field's own editing keys (⌘A ⌘C ⌘V ⌘X), matched here as they are matched there.
 *
 * **A keystroke is judged by the panel's own matcher alone** — which knows the character the key
 * types on this layout — and a stored chord, with no keystroke to ask, only against the chords the
 * panel matches by physical key ([`FixedChord.stored`]). ⌘. is the cancel key whichever key types
 * a full stop (`isStopChord`), so on French AZERTY ⇧ and the US comma's key is refused while ⌘ and
 * the US full stop's key, which types `:` there, is free.
 */
import { matchesChord, numericShortcutIndex, parseAccelerator } from '../accelerator';
import { VERB_KEYS } from '../aiVerbs';
import { rowTypeLabel } from '../rows';
import { everyRowKeys } from './everyRow';
import { LEVEL_KEYS } from './levelKeys';
import { ROW_CHORDS, type ChordAccelerators, type RowChord, type RowKind } from './rowChords';

export interface FixedChord {
  /** What owns it, as the refusal names it: "⇧⌘R is the panel's own key for “Rewrite with AI”…". */
  readonly label: string;
  /**
   * The kind of row it is a key of, for one from a row's own table: it stands in the way only of a
   * hotkey that row also answers. A settings pane's ⌥↵ and the shipped "Paste a table as…" on ⌥↵
   * never meet — that one is a clip's and a file's.
   */
  readonly row?: RowKind;
  /**
   * The chord as Settings stores it, for a stored chord with no keystroke to ask — only when the
   * panel matches it by physical key. Empty for one matched by the character it types (⌘Z, ⌘., ⌘,),
   * which is a different key on another layout.
   */
  readonly stored: readonly string[];
  /** The panel's own matcher for it. */
  readonly matches: (event: KeyboardEvent) => boolean;
}

const VERB_NAMES: Readonly<Record<(typeof VERB_KEYS)[number]['verb'], string>> = {
  rewrite: 'Rewrite with AI',
  summarise: 'Summarise with AI',
  translate: 'Translate',
};

/** The every-row keys' names and stored chords (`everyRow.ts` ids); a new id is matched live only. */
const EVERY_ROW: Readonly<Record<string, Omit<FixedChord, 'matches'>>> = {
  ask: { label: 'Ask about the row', stored: ['Cmd+Enter'] },
  undo: { label: 'Undo', stored: [] },
  stop: { label: 'Stop a running shortcut', stored: [] },
  'paste-nth': { label: 'Paste a clip by its number', stored: ['Cmd+6', 'Cmd+7', 'Cmd+8', 'Cmd+9'] },
  ...Object.fromEntries(
    VERB_KEYS.map((entry) => [`verb.${entry.verb}`, { label: VERB_NAMES[entry.verb], stored: [`Cmd+Shift+${entry.code.replace(/^Key/u, '')}`] }]),
  ),
};

const commandOnly = (event: KeyboardEvent) => event.metaKey && !event.altKey && !event.ctrlKey && !event.shiftKey;

/**
 * A ⌘ letter as text fields match it: by the character, and by position only where the layout's
 * letters are not Latin — as `undoDelete.ts`'s `isUndoChord` does for ⌘Z.
 */
function commandLetter(letter: string): (event: KeyboardEvent) => boolean {
  return (event) => {
    if (!commandOnly(event)) return false;
    if (event.key.toLowerCase() === letter) return true;
    const nonLatin = /^\p{L}$/u.test(event.key) && !/^\p{Script=Latin}$/u.test(event.key);
    return nonLatin && event.code === `Key${letter.toUpperCase()}`;
  };
}

/** The hub's own keys and the field's (`ClipboardSurface`'s `onHubKeyDown`; WebKit's text editing). */
const HUB_AND_FIELD: readonly FixedChord[] = [
  {
    label: 'Switch tabs',
    stored: ['Cmd+1', 'Cmd+2', 'Cmd+3', 'Cmd+4', 'Cmd+5'],
    matches: (event) => (numericShortcutIndex(event) ?? 9) < 5,
  },
  { label: 'Open Settings', stored: [], matches: (event) => event.key === ',' && event.metaKey && !event.altKey && !event.ctrlKey },
  { label: 'Quit Dibs', stored: ['Cmd+Q'], matches: (event) => commandOnly(event) && event.code === 'KeyQ' },
  { label: 'Select all, in the search field', stored: [], matches: commandLetter('a') },
  { label: 'Copy', stored: [], matches: commandLetter('c') },
  { label: 'Paste, in the search field', stored: [], matches: commandLetter('v') },
  { label: 'Cut, in the search field', stored: [], matches: commandLetter('x') },
];

/** Two sets of hotkey settings with nothing in common: a row chord whose spec is the same under both is fixed. */
function probeAccelerators(tag: string): ChordAccelerators {
  const keys: (keyof ChordAccelerators)[] = ['preview', 'pin', 'rename', 'secret', 'openSource', 'pasteAs', 'remove', 'actions', 'addToBoard'];
  return Object.fromEntries(keys.map((key) => [key, `probe-${tag}-${key}`])) as unknown as ChordAccelerators;
}

function rowChordsFixed(): FixedChord[] {
  const a = probeAccelerators('a');
  const b = probeAccelerators('b');
  const out: FixedChord[] = [];
  for (const [kind, chords] of Object.entries(ROW_CHORDS) as [RowKind, readonly RowChord<RowKind>[]][]) {
    for (const chord of chords) {
      const one = chord.spec(a);
      const other = chord.spec(b);
      if (one.kind !== 'accelerator' || other.kind !== 'accelerator' || one.accel !== other.accel) continue;
      const parsed = parseAccelerator(one.accel);
      if (parsed === null) continue;
      const label = `${chord.label.charAt(0).toUpperCase()}${chord.label.slice(1)}, on ${article(rowTypeLabel(kind))}`;
      // A chord matched by what its key types (⌥⌘S on a note, stickies re-check #20) is judged by
      // that, and like ⌘Z has no stored chord to compare: on another layout it is another key.
      const typed = chord.typed;
      out.push(
        typed !== undefined
          ? { label, row: kind, stored: [], matches: typed }
          : { label, row: kind, stored: [one.accel], matches: (event) => matchesChord(event, parsed) },
      );
    }
  }
  return out;
}

/** "a file", "an answer". */
function article(noun: string): string {
  const lower = noun.toLowerCase();
  return `${/^[aeiou]/u.test(lower) ? 'an' : 'a'} ${lower}`;
}

/** In the order the refusal looks: the hub and the field first, then every row's, then each row's. */
export const FIXED_PANEL_CHORDS: readonly FixedChord[] = [
  ...HUB_AND_FIELD,
  ...everyRowKeys({ numeric: true, translates: true, shortcuts: true }).map(
    (key): FixedChord => ({ label: EVERY_ROW[key.id]?.label ?? key.label, stored: EVERY_ROW[key.id]?.stored ?? [], matches: key.matches }),
  ),
  ...LEVEL_KEYS.map(
    (key): FixedChord => ({
      label: `${key.label.charAt(0).toUpperCase()}${key.label.slice(1)}, in ${key.level === 'board' ? 'an open board' : 'Snippets'}`,
      stored: key.id === 'board.up' ? ['Cmd+Up'] : [],
      matches: (event) => key.matches(event, true) || key.matches(event, false),
    }),
  ),
  ...rowChordsFixed(),
];

/**
 * The hotkey settings the system registers for every app (`SurfaceId::hotkey_setting_key`, and the
 * stickies' `stickies::commands::HOTKEY_KEY`), named one by one: a global one is no key of the
 * panel's, and the rule above is not about it. `src-tauri/tests/architecture.rs` holds this list to
 * what Rust registers, and `fixedChords.test.ts` holds every hotkey setting to one side or the other.
 */
export const GLOBAL_HOTKEYS: ReadonlySet<string> = new Set([
  'hotkey.surface.clipboard',
  'hotkey.surface.ask',
  'hotkey.surface.settings',
  'hotkey.stickies.toggle',
]);

/** Whether a hotkey setting is one of the panel's: read by its keymaps, beside these chords. */
export function isPanelHotkey(key: string): boolean {
  return key.startsWith('hotkey.') && !GLOBAL_HOTKEYS.has(key);
}

/** The hotkey settings a row's table reads (`RowAccelerators`'s own notes), by setting key. */
const ROW_VERBS: Readonly<Record<string, keyof ChordAccelerators>> = {
  'hotkey.togglePreview': 'preview',
  'hotkey.pin': 'pin',
  'hotkey.rename': 'rename',
  'hotkey.secret': 'secret',
  'hotkey.openSource': 'openSource',
  'hotkey.pasteAs': 'pasteAs',
  'hotkey.delete': 'remove',
  'hotkey.actions': 'actions',
  'hotkey.addToBoard': 'addToBoard',
};

/** The kinds of row whose table answers the hotkey setting `name` (a spec that reads it). */
function rowsAnswering(name: keyof ChordAccelerators): ReadonlySet<RowKind> {
  const probe = probeAccelerators('a');
  const rows = new Set<RowKind>();
  for (const [kind, chords] of Object.entries(ROW_CHORDS) as [RowKind, readonly RowChord<RowKind>[]][]) {
    if (chords.some((chord) => { const spec = chord.spec(probe); return spec.kind === 'accelerator' && spec.accel === probe[name]; })) rows.add(kind);
  }
  return rows;
}

/**
 * The fixed chords the panel hotkey `key` may not be recorded onto: every one but a row's own that
 * the row never answers it on. Hotkeys the rows do not read (`hotkey.ask`, the stack's) are read by
 * the panel before any row, so every row's keys stand in their way.
 */
export function fixedChordsFor(key: string): readonly FixedChord[] {
  if (!isPanelHotkey(key)) return [];
  const verb = ROW_VERBS[key];
  if (verb === undefined) return FIXED_PANEL_CHORDS;
  const rows = rowsAnswering(verb);
  return FIXED_PANEL_CHORDS.filter((chord) => chord.row === undefined || rows.has(chord.row));
}
