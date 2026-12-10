/**
 * The ⌘K panel's data: the registry, the frecency table, and live settings.
 *
 * Hooks are the only place this surface touches IPC, which is what lets every
 * pure module beside them be tested without a DOM and without a backend.
 */
import { useCallback, useEffect, useState } from 'react';
import { onDibsEvent } from '../../ipc/events';
import {
  errorMessage,
  listActionUsage,
  listActions,
  listActionsFor,
  listActionsForFile,
  readSettings,
  recordActionUse,
} from './actionsIpc';
import { usageTable, withUseRecorded } from './frecency';
import { defaultActionSettings } from './settings';
import type { ActionDescriptor, ActionUsage, ClipKind } from './types';

export interface Registry {
  readonly actions: readonly ActionDescriptor[];
  /**
   * The ids of the clip verbs Rust's `applies_to` accepts for the clip in hand — or, for a file,
   * the file verbs `applies_to_file` accepts — or `null` when there is no noun or Rust could not
   * say, and then the declared kinds are all there is to go on (`ranking.applies`).
   */
  readonly applicable: ReadonlySet<string> | null;
  /** Keyed by `usageKey` — ready for `rankActions`. */
  readonly usage: ReadonlyMap<string, ActionUsage>;
  readonly loading: boolean;
  /** The backend's real message, or `null`. Never a generic string (§10). */
  readonly error: string | null;
  readonly reload: () => void;
  /**
   * Record a run. Updates the local table immediately and tells Rust in the
   * background, so the ordering reflects the run before the round trip lands.
   */
  readonly noteUse: (actionId: string, clipKind: ClipKind | null) => void;
}

/**
 * The registry, ranked by the panel as the user types — and, for a clip, which of its verbs
 * apply to that clip, asked of Rust once alongside it (`listActionsFor`).
 */
export function useActionRegistry(clipId: string | null = null, filePath: string | null = null): Registry {
  const [actions, setActions] = useState<readonly ActionDescriptor[]>([]);
  const [applicable, setApplicable] = useState<ReadonlySet<string> | null>(null);
  const [usage, setUsage] = useState<ReadonlyMap<string, ActionUsage>>(() => new Map());
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [attempt, setAttempt] = useState(0);

  useEffect(() => {
    let live = true;
    setLoading(true);

    // One await pair rather than two effects: the panel is unusable without the
    // registry and merely unranked without the usage table, so a usage failure
    // must not be able to blank the list. `listActionUsage` already swallows its
    // own errors for that reason.
    //
    // The clip's own verdict rides along, and is tolerant like the usage table: without it the
    // panel narrows by declared kinds, which is worse but is what it did before Rust was asked.
    // A file's verdict the same way: `list_actions` with the path, ranked against
    // `applies_to_file` — *Eject* for a volume, *Copy text from PDF* for a PDF.
    const asked = clipId !== null ? listActionsFor(clipId) : filePath !== null ? listActionsForFile(filePath) : null;
    const verdict =
      asked === null
        ? Promise.resolve(null)
        : asked.then(
            (found) => new Set(found.map((action) => action.id)),
            (err: unknown) => {
              console.debug('[actions] list_actions for the noun unavailable', errorMessage(err));
              return null;
            },
          );
    void Promise.all([listActions(), listActionUsage(), verdict])
      .then(([loaded, usages, applies]) => {
        if (!live) return;
        setActions(loaded);
        setApplicable(applies);
        setUsage(usageTable(usages));
        setError(null);
      })
      .catch((err: unknown) => {
        if (live) setError(errorMessage(err));
      })
      .finally(() => {
        if (live) setLoading(false);
      });

    return () => {
      live = false;
    };
  }, [attempt, clipId, filePath]);

  const noteUse = useCallback((actionId: string, clipKind: ClipKind | null) => {
    setUsage((prev) => withUseRecorded(prev, actionId, clipKind, new Date().toISOString()));
    void recordActionUse(actionId, clipKind);
  }, []);

  const reload = useCallback(() => setAttempt((n) => n + 1), []);

  return { actions, applicable, usage, loading, error, reload, noteUse };
}

/**
 * Live settings for the panel.
 *
 * Reads once, then follows `settings:changed`, so rebinding `⌘⇧V` in the
 * Settings surface reaches an open panel without a reopen. Merged over the
 * fallbacks rather than replacing them: a backend that has not declared a key
 * yet (every `hotkey.stack.*` key, today) must not blank the binding this
 * surface needs.
 */
export function useActionSettings(): Record<string, unknown> {
  const [raw, setRaw] = useState<Record<string, unknown>>(defaultActionSettings);

  useEffect(() => {
    let live = true;
    void readSettings().then((loaded) => {
      if (live) setRaw((prev) => ({ ...prev, ...loaded }));
    });
    return () => {
      live = false;
    };
  }, []);

  useEffect(() => {
    let live = true;
    let unlisten: (() => void) | undefined;

    void onDibsEvent('settings:changed', ({ key, value }) => {
      setRaw((prev) => ({ ...prev, [key]: value }));
    }).then((off) => {
      if (live) unlisten = off;
      else off();
    });

    return () => {
      live = false;
      unlisten?.();
    };
  }, []);

  return raw;
}
