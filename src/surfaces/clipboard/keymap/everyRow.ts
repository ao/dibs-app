/**
 * The keys every row of All answers the same way, for the Help sheet: the chords `onMixedKeyDown`
 * gives every row, each with the matcher that keymap asks — so the sheet cannot name a key the
 * keymap does not answer, and a key the keymap answers is not missing from the sheet.
 *
 * Before this, "Keys on every row" listed the one-key AI verbs and nothing else: ⌘↵, ⌘Z and
 * ⌘6–⌘9 were keys every row answered and no sheet named, and ⌘⇧T was named on a Mac where
 * nothing could translate (bug hunt 030, I9). `rowChords.test.ts` holds each entry to its matcher.
 */
import { numericShortcutIndex } from '../accelerator';
import { VERB_KEYS, verbChord } from '../aiVerbs';
import { NUMERIC_PASTE_FIRST_INDEX } from '../modes';
import { isUndoChord } from '../undoDelete';
import { isAskChord } from './askChord';
import { isStopChord, STOP_KEYS } from '../shortcuts/useShortcutRun';

/** One key, as the Help sheet prints it, and the matcher behind it. */
export interface EveryRowKey {
  readonly id: string;
  readonly keys: string;
  readonly label: string;
  /** The line it is printed on: every row's, or the AI verbs'. */
  readonly group: 'any' | 'ai';
  /** Whether this keystroke is the key — the keymap's own test. */
  readonly matches: (event: KeyboardEvent) => boolean;
}

export interface EveryRowOptions {
  /** `behavior.numericShortcutsEnabled`: ⌘6–⌘9 paste the nth clip. */
  readonly numeric: boolean;
  /** ⌘⇧T does something on this Mac: on-device translation (macOS 26), or Ask with a model. */
  readonly translates: boolean;
  /** `shortcuts.enabled`: ⌘. stops a running shortcut. */
  readonly shortcuts: boolean;
}

/** `⌘6–⌘9`: the first digit that pastes, to the last. */
const PASTE_RANGE = `⌘${NUMERIC_PASTE_FIRST_INDEX + 1}–⌘9`;

/** The keys every row answers, in the order the sheet lists them. */
export function everyRowKeys(options: EveryRowOptions): readonly EveryRowKey[] {
  const keys: EveryRowKey[] = [
    { id: 'ask', keys: '⌘↵', label: 'ask about it, or what is typed', group: 'any', matches: isAskChord },
    { id: 'undo', keys: '⌘Z', label: 'undo the last delete', group: 'any', matches: (event) => isUndoChord(event) },
  ];
  if (options.shortcuts) {
    // From any row and any tab while one runs (`ClipboardSurface`'s hub keys).
    keys.push({ id: 'stop', keys: STOP_KEYS, label: 'stop a running shortcut', group: 'any', matches: isStopChord });
  }
  if (options.numeric) {
    keys.push({
      id: 'paste-nth',
      keys: PASTE_RANGE,
      label: 'paste that clip',
      group: 'any',
      matches: (event) => (numericShortcutIndex(event) ?? -1) >= NUMERIC_PASTE_FIRST_INDEX,
    });
  }
  for (const entry of VERB_KEYS) {
    if (entry.verb === 'translate' && !options.translates) continue;
    keys.push({
      id: `verb.${entry.verb}`,
      keys: entry.keys,
      label: entry.label,
      group: 'ai',
      matches: (event) => verbChord(event) === entry.verb,
    });
  }
  return keys;
}
