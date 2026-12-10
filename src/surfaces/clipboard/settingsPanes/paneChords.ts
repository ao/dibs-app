/**
 * A System Settings row's keys, as rows of the chord table (`keymap/rowChords.ts`), so the Help
 * sheet lists them from the keys themselves.
 *
 * | Key | On a pane | On a page |
 * |---|---|---|
 * | → | its pages (General: its panes), under `@settings` | — |
 * | ⌥↵ | itself, as ↵ (so the key means one thing on every row) | its pane, from the top |
 * | ⌘C | its `x-apple.systempreferences:` link, written by Rust | the same |
 *
 * ↵ (open) is every row's, in `onMixedKeyDown`. ⌘C is the field's own copy while it holds a
 * selection, as on a vault row. A third-party `.prefPane` has no link, so no ⌘C.
 */
import { matchesChord, parseAccelerator } from '../accelerator';
import type { ChordSpec, RowChord } from '../keymap/rowChords';
import { fieldHasSelection, isCopyChord } from '../VaultRow';
import type { SettingsPaneRowItem } from './sections';

/** What the keys reach — `useSettingsPanes`' verbs, with the surface's toast and hide. */
export interface SettingsPaneChordEnv {
  readonly pages: (row: SettingsPaneRowItem) => void;
  readonly openPane: (row: SettingsPaneRowItem) => void;
  readonly copyLink: (row: SettingsPaneRowItem) => void;
}

const accel = (value: string): ChordSpec => ({ kind: 'accelerator', accel: value });
const OPEN_PANE = parseAccelerator('Alt+Enter');

function plain(event: KeyboardEvent): boolean {
  return !event.metaKey && !event.altKey && !event.ctrlKey && !event.shiftKey;
}

export const SETTINGS_PANE_CHORDS: readonly RowChord<'settingsPane'>[] = [
  {
    id: 'settingsPane.pages',
    label: 'its pages',
    spec: () => accel('Right'),
    matches: (event, row) => event.key === 'ArrowRight' && plain(event) && row.pane.isPane && row.pane.hasPages,
    run: (event, row, env) => {
      event.preventDefault();
      env.settingsPanes?.pages(row);
    },
  },
  {
    id: 'settingsPane.openPane',
    label: 'open its pane',
    spec: () => accel('Alt+Enter'),
    // On a page, its pane from the top; on a pane — which ↵ already opens there — the same.
    matches: (event) => matchesChord(event, OPEN_PANE),
    run: (event, row, env) => {
      event.preventDefault();
      env.settingsPanes?.openPane(row);
    },
  },
  {
    id: 'settingsPane.copyLink',
    label: 'copy link',
    spec: () => accel('Cmd+C'),
    matches: (event, row) => row.pane.copyable && isCopyChord(event) && !fieldHasSelection(),
    run: (event, row, env) => {
      event.preventDefault();
      env.settingsPanes?.copyLink(row);
    },
  },
];
