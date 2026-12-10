/**
 * The Shortcuts the field's text names — All's rows and `@shortcuts`' list.
 *
 * ## A keystroke never lists
 *
 * Listing runs `/usr/bin/shortcuts`, so it is Rust's to decide when (`catalog.rs`): this hook asks
 * for the library's status when the panel is shown (`surface:shown`) and when it mounts, which is
 * what lets Rust start a listing that is stale, off the keystroke path. Each keystroke only asks
 * `shortcuts_search`, which reads the cache. While a listing is running the status is asked again
 * a bounded number of times, so rows appear when it lands rather than at the next keystroke.
 *
 * **Keyed on the setting, never on the scope.** The scope moves with keys — `@vault ` and `>` turn
 * the rows off, ⌫ turns them back on, ⌘1 changes the tab — so a status asked whenever the rows came
 * back on was a listing started by a key. Only `shortcuts.enabled` turning on asks again.
 *
 * ## Rows only for the text they answer
 *
 * The same rule `useAnswer` keeps: a reply is drawn only while its query is the field's, so a row
 * from `tra` is never drawn — or run — under `trans`.
 */
import { useEffect, useRef, useState } from 'react';
import { onDibsEvent } from '../../../ipc/events';
import { searchShortcuts, shortcutsStatus, type ShortcutRow, type ShortcutsStatus } from './shortcutsIpc';

/** The clip and note searches' debounce, for their reason: these rows are among the first. */
const DEBOUNCE_MS = 60;

/** While a listing runs, how often and how many times its status is asked again. */
const RECHECK_MS = 300;
const RECHECKS = 20;

/**
 * The one empty answer. A fresh `[]` per render is a new dependency for every memo that reads the
 * rows — All's sections among them — and a list rebuilt on every render re-runs the cursor's
 * follow effects until React gives up (measured: "Maximum update depth exceeded" in `unified.test`).
 */
const NO_ROWS: readonly ShortcutRow[] = [];

/** Where the rows are for: All, `@shortcuts`, or nowhere (another tab, a different chip). */
export type ShortcutScope = 'all' | 'scoped' | 'off';

export interface UseShortcuts {
  /** The rows for the field's text now — empty while a reply for it is on its way. */
  readonly rows: readonly ShortcutRow[];
  /** The library's state, once asked. */
  readonly status: ShortcutsStatus | null;
}

/**
 * `enabled` is `shortcuts.enabled`, apart from `scope`: the status (and so a stale listing) follows
 * the panel's shows and the setting, never a keystroke that changes the scope.
 */
export function useShortcuts(query: string, scope: ShortcutScope, enabled: boolean): UseShortcuts {
  const [status, setStatus] = useState<ShortcutsStatus | null>(null);
  const [reply, setReply] = useState<{ query: string; scope: ShortcutScope; rows: readonly ShortcutRow[] } | null>(null);
  /** Bumped when a listing lands, so the search below asks again for the same text. */
  const [generation, setGeneration] = useState(0);
  const latest = useRef(0);
  const active = scope !== 'off';

  // The status: on mount, and each time the panel is shown — never on a keystroke.
  useEffect(() => {
    if (!enabled) return;
    let cancelled = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const ask = (left: number, before: ShortcutsStatus | null) => {
      shortcutsStatus()
        .then((next) => {
          if (cancelled) return;
          setStatus(next);
          if (before === null || before.count !== next.count || before.unlisted !== next.unlisted) {
            setGeneration((g) => g + 1);
          }
          if (next.refreshing && left > 0) timer = setTimeout(() => ask(left - 1, next), RECHECK_MS);
        })
        .catch((err: unknown) => console.debug('[shortcuts] status unavailable', err));
    };
    ask(RECHECKS, null);
    let unlisten: (() => void) | undefined;
    // The clipboard panel's own shows: Ask's or Settings' window opening is not this panel's.
    void onDibsEvent('surface:shown', (payload) => {
      if (payload.surface === 'clipboard') ask(RECHECKS, null);
    }).then((off) => {
      if (cancelled) off();
      else unlisten = off;
    });
    return () => {
      cancelled = true;
      if (timer !== undefined) clearTimeout(timer);
      unlisten?.();
    };
  }, [enabled]);

  // The search: per settled keystroke, from Rust's cache.
  useEffect(() => {
    const seq = ++latest.current;
    const trimmed = query.trim();
    if (!active || (scope === 'all' && trimmed === '')) {
      setReply(null);
      return;
    }
    const timer = setTimeout(() => {
      searchShortcuts(query, scope === 'scoped')
        .then((rows) => {
          if (seq === latest.current) setReply({ query, scope, rows });
        })
        .catch((err: unknown) => {
          if (seq === latest.current) setReply({ query, scope, rows: [] });
          console.debug('[shortcuts] search unavailable', err);
        });
    }, DEBOUNCE_MS);
    return () => clearTimeout(timer);
  }, [active, generation, query, scope]);

  const rows = reply !== null && reply.query === query && reply.scope === scope ? reply.rows : NO_ROWS;
  return { rows, status };
}
