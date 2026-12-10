/**
 * Notes mode's data: the list, and the four writes that change it.
 *
 * Shaped like `useLauncher` — debounced, sequence-guarded — because every
 * keystroke in the shared search field is an IPC round trip here too. It has to
 * be: matching a note means matching its body, and the rows deliberately do not
 * carry bodies (see `notesIpc`).
 *
 * Unlike `useLauncher`, an **empty query still fetches**. Apps mode shows nothing
 * until you type because a list of every installed bundle is noise; a list of every
 * note you have written is the point of the mode. It is also the one place in
 * Dibs that opens full rather than empty on purpose — showing what the user kept
 * is the strategy, not a default.
 */
import { useCallback, useEffect, useRef, useState } from 'react';
import type { Note, NoteSummary } from '@dibs/api';
import {
  createNote,
  deleteNote,
  listNotes,
  NoteChangedElsewhere,
  onNotesAnsweredLate,
  setNotePinned,
  updateNote,
} from './notesIpc';

/** Same as `useClips` and `useLauncher`: swallows a burst, feels absent. */
const DEBOUNCE_MS = 60;

export interface UseNotes {
  readonly notes: readonly NoteSummary[];
  readonly loading: boolean;
  /** The backend's real message, never a generic one (§10). */
  readonly error: string | null;
  /** Re-read the list. Called after every write, and by the retry button. */
  readonly reload: () => void;
  /** Start an empty note. Resolves to it, so the caller can open the editor on it. */
  readonly create: () => Promise<Note>;
  /**
   * `base` is the editor's copy (`updatedAt`): the save is refused with `NoteChangedElsewhere` if
   * someone else wrote the note since (`notesIpc.updateNote`).
   */
  readonly save: (id: string, title: string, body: string, base?: string) => Promise<Note | null>;
  readonly remove: (id: string) => Promise<boolean>;
  /**
   * Pin or unpin. Takes the **value**, not a toggle, matching `set_note_pinned` —
   * a toggle would have to read the current state, and two callers reading it from
   * two places is how a double-click ends up a no-op.
   */
  readonly setPinned: (id: string, pinned: boolean) => Promise<Note | null>;
}

export function useNotes(query: string, enabled: boolean): UseNotes {
  const [notes, setNotes] = useState<readonly NoteSummary[]>([]);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);

  /**
   * The sequence number of the newest request. An out-of-order reply is dropped
   * rather than applied, which is what typing fast produces.
   */
  const latest = useRef(0);
  /** Bumped by `reload` to re-run the fetch effect without changing the query. */
  const [generation, setGeneration] = useState(0);

  const reload = useCallback(() => setGeneration((n) => n + 1), []);

  // A note command Rust answered only after its caller was told it may still finish (`inTurn.ts`):
  // its answer went to nobody, so the list is read again.
  useEffect(() => onNotesAnsweredLate(reload), [reload]);

  useEffect(() => {
    // Nothing is asked of Rust until the mode is on screen — the same rule Apps
    // mode follows, for the same reason: mounting the hub must not cost a query
    // nobody is looking at.
    if (!enabled) return;

    setLoading(true);
    const timer = setTimeout(() => {
      const seq = ++latest.current;
      listNotes(query)
        .then((found) => {
          if (seq !== latest.current) return;
          setNotes(found);
          setError(null);
        })
        .catch((err: unknown) => {
          if (seq !== latest.current) return;
          // §10: the backend's own words. "No notes" and "this build has no notes
          // commands" look identical otherwise, and only one of them is fixed by
          // typing something else.
          setError(err instanceof Error ? err.message : String(err));
          setNotes([]);
        })
        .finally(() => {
          if (seq === latest.current) setLoading(false);
        });
    }, DEBOUNCE_MS);

    return () => clearTimeout(timer);
  }, [enabled, generation, query]);

  const create = useCallback(async () => {
    const note = await createNote();
    reload();
    return note;
  }, [reload]);

  /**
   * Save, and fold the result back into the list locally as well as reloading.
   *
   * Both, deliberately: the local splice keeps the row's text in step with the
   * editor on every autosave without waiting for a round trip, and the reload is
   * what re-sorts the list — a save moves a note to the front, and only Rust
   * knows the new order.
   */
  const save = useCallback(
    async (id: string, title: string, body: string, base?: string) => {
      let saved: Note | null;
      try {
        saved = await updateNote(id, title, body, base);
      } catch (err) {
        // A save refused because the note changed elsewhere: the row shows the other change.
        if (err instanceof NoteChangedElsewhere) reload();
        throw err;
      }
      if (saved === null) {
        // Deleted from under the editor. Drop the row rather than leave a stale
        // one, and let the caller decide what to do about the open editor.
        setNotes((rows) => rows.filter((row) => row.id !== id));
        return null;
      }
      reload();
      return saved;
    },
    [reload],
  );

  const remove = useCallback(
    async (id: string) => {
      const deleted = await deleteNote(id);
      // Optimistic even when it was already gone: either way the row should not
      // be on screen.
      setNotes((rows) => rows.filter((row) => row.id !== id));
      reload();
      return deleted;
    },
    [reload],
  );

  const setPinned = useCallback(
    async (id: string, pinned: boolean) => {
      const updated = await setNotePinned(id, pinned);
      reload();
      return updated;
    },
    [reload],
  );

  return { notes, loading, error, reload, create, save, remove, setPinned };
}
