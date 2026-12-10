/**
 * System Settings in the field: All's rows, `@settings`' list, and one pane's pages after →.
 *
 * ## A keystroke reads, never builds
 *
 * Rust reads the panes on a thread of its own at launch and keeps them in memory
 * (`settings_panes::SettingsPanes::warm`). This hook asks for the status when it mounts and when
 * the panel is shown (`surface:shown`) — which is when Rust checks whether the catalogue is stale —
 * and per settled keystroke asks `settings_panes_search`, which reads the snapshot only. While the
 * first build is still running the reply says `ready: false`, and the hook asks again a bounded
 * number of times so the rows appear when it lands.
 *
 * ## Rows only for the text they answer
 *
 * `useShortcuts`' rule: a reply is drawn only while its text, scope and pane are the field's, so a
 * row from `disp` is never drawn — or opened — under `displ`.
 *
 * ## The keys' state is read from refs
 *
 * → (into a pane), ← ⌫ ⎋ (back out of it) and ↵ act on the pane open *now*, not the one an older
 * render closed over (COMMON.md's bug class 2): `drilledRef` is written in the same call that sets
 * the state, so a handler bound by any render reads the current pane.
 *
 * ## One open at a time
 *
 * ↵, a double-click and a held key all reach `activate`; a second press while the first open is
 * on its way does nothing (bug class 5). An open that fails says so where the user is looking —
 * the panel stays up, so the toast is seen (bug class 11) — and one that works hides the panel.
 */
import { useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react';
import { onDibsEvent } from '../../../ipc/events';
import { isImeKeystroke } from '../../../ui/ime';
import type { SettingsPaneChordEnv } from './paneChords';
import type { SettingsPaneRowItem } from './sections';
import {
  copySettingsPaneLink,
  openSettingsPane,
  searchSettingsPanes,
  settingsPanesStatus,
  type SettingsPaneRow,
  type SettingsPanesStatus,
} from './settingsPanesIpc';

/** The other searches' debounce: these rows are in All's first screen. */
const DEBOUNCE_MS = 60;
/** While the first catalogue is being read, how often and how many times to ask again. */
const RECHECK_MS = 250;
const RECHECKS = 20;

/** The one empty answer — a fresh `[]` per render would rebuild every memo that reads it. */
const NO_ROWS: readonly SettingsPaneRow[] = [];

/** Where the rows are for: All, `@settings`, or nowhere (another tab, another chip). */
export type SettingsPanesScope = 'all' | 'scoped' | 'off';

/** The pane → opened under `@settings`. */
export interface DrilledPane {
  readonly id: string;
  readonly title: string;
}

/** What a verb needs of the surface: its toast, and hiding the panel. */
export interface PaneSurface {
  readonly notify: (message: string, variant?: 'info' | 'error') => void;
  readonly close: () => void;
}

export interface UseSettingsPanesArgs {
  readonly query: string;
  readonly scope: SettingsPanesScope;
  /** `launcher.systemSettings`. */
  readonly enabled: boolean;
  /** Put the `@settings` chip on (→ from All). */
  readonly enterScope: () => void;
  /** Empty the field (→ into a pane starts its list unfiltered). */
  readonly clearField: () => void;
}

export interface UseSettingsPanes {
  /** The rows for the field's text now — empty while a reply for it is on its way. */
  readonly rows: readonly SettingsPaneRow[];
  /** Whether a catalogue has been read (the last reply said so). */
  readonly ready: boolean;
  /**
   * A reply for the field's text is still to come — on its way, or waiting for the first catalogue
   * to be read. While it is, ↵ on a cursor nobody moved waits (`ClipboardSurface`): the rows it
   * brings can outrank the one under the cursor (`display` puts Displays above Sleep Displays).
   */
  readonly pending: boolean;
  readonly status: SettingsPanesStatus | null;
  /** The pane → opened, under `@settings`. */
  readonly drilled: DrilledPane | null;
  /** ↵ on a row. */
  readonly activate: (row: SettingsPaneRowItem, surface: PaneSurface) => void;
  /** The row chords' verbs (`paneChords.ts`). */
  readonly chordEnv: (surface: PaneSurface) => SettingsPaneChordEnv;
  /** ← and ⎋ in the empty field leave the pane: `true` when the key was taken. */
  readonly onKeyDown: (event: KeyboardEvent, fieldEmpty: boolean) => boolean;
  /** ⌫ in the empty field leaves the pane before the chip goes. */
  readonly onFieldKeyDown: (event: React.KeyboardEvent<HTMLInputElement>, fieldEmpty: boolean) => boolean;
  /** Forget the pane (the chip went). */
  readonly leave: () => void;
}

function plain(event: { metaKey: boolean; altKey: boolean; ctrlKey: boolean; shiftKey: boolean }): boolean {
  return !event.metaKey && !event.altKey && !event.ctrlKey && !event.shiftKey;
}

function refusal(err: unknown): string {
  const text = err instanceof Error ? err.message : typeof err === 'string' ? err : '';
  return text.trim() === '' ? 'System Settings would not open that.' : text;
}

export function useSettingsPanes({ query, scope, enabled, enterScope, clearField }: UseSettingsPanesArgs): UseSettingsPanes {
  const [status, setStatus] = useState<SettingsPanesStatus | null>(null);
  const [drilled, setDrilledState] = useState<DrilledPane | null>(null);
  const drilledRef = useRef<DrilledPane | null>(null);
  const setDrilled = useCallback((next: DrilledPane | null) => {
    drilledRef.current = next;
    setDrilledState(next);
  }, []);
  const [reply, setReply] = useState<{
    query: string;
    scope: SettingsPanesScope;
    pane: string | null;
    rows: readonly SettingsPaneRow[];
    ready: boolean;
    /** Nothing more is coming for this text: ready, failed, or the rechecks spent. */
    settled: boolean;
  } | null>(null);
  /** Bumped while the first catalogue is being read, so the same text is asked again. */
  const [generation, setGeneration] = useState(0);
  const latest = useRef(0);
  const rechecks = useRef(0);
  const opening = useRef(false);
  const active = enabled && scope !== 'off';
  const pane = scope === 'scoped' ? (drilled?.id ?? null) : null;

  // The chip went (another tab, ⌘1, a click on it): the pane goes with it — before the next key,
  // so no handler finds a pane the list no longer shows.
  useLayoutEffect(() => {
    if (scope !== 'scoped' && drilledRef.current !== null) setDrilled(null);
  }, [scope, setDrilled]);

  // The status: on mount, and each time the panel is shown — never on a keystroke.
  useEffect(() => {
    if (!enabled) {
      setStatus(null);
      return;
    }
    let cancelled = false;
    const ask = () => {
      settingsPanesStatus()
        .then((next) => {
          if (!cancelled) setStatus(next);
        })
        .catch((err: unknown) => console.debug('[settings panes] status unavailable', err));
    };
    ask();
    let unlisten: (() => void) | undefined;
    void onDibsEvent('surface:shown', (payload) => {
      if (payload.surface === 'clipboard') {
        rechecks.current = 0;
        ask();
      }
    }).then((off) => {
      if (cancelled) off();
      else unlisten = off;
    });
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, [enabled]);

  // The search: per settled keystroke, from Rust's snapshot.
  useEffect(() => {
    const seq = ++latest.current;
    if (!active || (scope === 'all' && query.trim() === '')) {
      setReply(null);
      return;
    }
    let recheck: ReturnType<typeof setTimeout> | undefined;
    const timer = setTimeout(() => {
      searchSettingsPanes(query, scope === 'scoped', pane)
        .then((answer) => {
          if (seq !== latest.current) return;
          const again = !answer.ready && rechecks.current < RECHECKS;
          setReply({ query, scope, pane, rows: answer.rows, ready: answer.ready, settled: !again });
          // Still reading the panes: ask again, a bounded number of times.
          if (again) {
            rechecks.current += 1;
            recheck = setTimeout(() => setGeneration((g) => g + 1), RECHECK_MS);
          }
        })
        .catch((err: unknown) => {
          if (seq === latest.current) setReply({ query, scope, pane, rows: [], ready: true, settled: true });
          console.debug('[settings panes] search unavailable', err);
        });
    }, DEBOUNCE_MS);
    return () => {
      clearTimeout(timer);
      if (recheck !== undefined) clearTimeout(recheck);
    };
  }, [active, generation, pane, query, scope]);

  const current = reply !== null && reply.query === query && reply.scope === scope && reply.pane === pane;
  const rows = active && current ? reply.rows : NO_ROWS;
  const ready = current ? reply.ready : (status?.ready ?? false);
  // Asked for (All with text, or `@settings`) and not yet answered for good.
  const asked = active && (scope !== 'all' || query.trim() !== '');
  const pending = asked && !(current && reply.settled);

  const open = useCallback((row: SettingsPaneRowItem, surface: PaneSurface, wholePane: boolean) => {
    if (opening.current) return;
    opening.current = true;
    openSettingsPane(row.id, wholePane)
      .then(() => surface.close())
      .catch((err: unknown) => surface.notify(refusal(err), 'error'))
      .finally(() => {
        opening.current = false;
      });
  }, []);

  const activate = useCallback((row: SettingsPaneRowItem, surface: PaneSurface) => open(row, surface, false), [open]);

  const chordEnv = useCallback(
    (surface: PaneSurface): SettingsPaneChordEnv => ({
      pages: (row) => {
        if (!row.pane.isPane || !row.pane.hasPages) return;
        if (scope !== 'scoped') enterScope();
        clearField();
        setDrilled({ id: row.id, title: row.pane.title });
      },
      openPane: (row) => open(row, surface, true),
      copyLink: (row) => {
        copySettingsPaneLink(row.id)
          .then(() => surface.notify('Link copied.'))
          .catch((err: unknown) => surface.notify(refusal(err), 'error'));
      },
    }),
    [clearField, enterScope, open, scope, setDrilled],
  );

  const onKeyDown = useCallback(
    (event: KeyboardEvent, fieldEmpty: boolean): boolean => {
      if (drilledRef.current === null || !fieldEmpty || !plain(event) || isImeKeystroke(event)) return false;
      if (event.key !== 'ArrowLeft' && event.key !== 'Escape') return false;
      event.preventDefault();
      setDrilled(null);
      return true;
    },
    [setDrilled],
  );

  const onFieldKeyDown = useCallback(
    (event: React.KeyboardEvent<HTMLInputElement>, fieldEmpty: boolean): boolean => {
      if (drilledRef.current === null || !fieldEmpty || event.key !== 'Backspace' || !plain(event)) return false;
      // An input method's ⌫ edits what it is composing.
      if (isImeKeystroke(event.nativeEvent)) return false;
      event.preventDefault();
      setDrilled(null);
      return true;
    },
    [setDrilled],
  );

  const leave = useCallback(() => setDrilled(null), [setDrilled]);

  return { rows, ready, pending, status, drilled, activate, chordEnv, onKeyDown, onFieldKeyDown, leave };
}
