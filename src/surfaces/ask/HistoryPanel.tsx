import { useEffect, useRef, useState, type KeyboardEvent } from 'react';
import { destructiveActivation, useDestructiveConfirmation } from '../../ui/DestructiveConfirmation';
import { formatAccelerator, isImeKeystroke, matchesChord, parseAccelerator, type Chord } from '../clipboard/accelerator';
import { PickerOverlay } from './PickerOverlay';
import { errorMessage, listConversations } from './askIpc';
import { timeAgo } from './format';
import type { ConversationSummary } from './types';

/** Long enough to skip a keystroke's worth of queries, short enough to feel live. */
const SEARCH_DEBOUNCE_MS = 100;

/** A modifier pressed on its own: the ⌥ held for the second ⌥⌫ is not "another key". */
const MODIFIER_KEYS = new Set(['Alt', 'Shift', 'Meta', 'Control', 'CapsLock', 'Fn']);

export interface HistoryPanelProps {
  /**
   * Rows already loaded for the empty query, so opening ⌘Y paints immediately
   * instead of showing a spinner for a list the surface has been holding since
   * mount.
   */
  initial: ConversationSummary[];
  onResume: (id: string) => void;
  /**
   * The user's delete chord as the setting holds it (`hotkey.delete`, `Alt+Backspace` as shipped),
   * or `null` for none — then no hint is drawn and nothing is deleted (AGENTS.md §1.1).
   */
  deleteAccel: string | null;
  /** Delete a row for good. Resolves whether it is gone now; the caller says what happened. */
  onDelete: (row: ConversationSummary) => Promise<boolean>;
}

/**
 * The chord ⌘Y may take from its filter field: one with ⌘, ⌃ or ⌥ held. ⌫ alone, or ⇧⌫, is how a
 * search is corrected, and a field that deleted a conversation instead could not be edited.
 */
function usableInTheField(chord: Chord | null): Chord | null {
  return chord !== null && (chord.meta || chord.ctrl || chord.alt) ? chord : null;
}

function plural(n: number, one: string): string {
  return `${n} ${one}${n === 1 ? '' : 's'}`;
}

/**
 * ⌘Y — the searchable, resumable conversation archive (spec §8.2).
 *
 * Search runs on the backend rather than over `initial`: the archive outgrows
 * whatever the empty state preloaded within a week of daily use, and a filter
 * that only searches the six titles you happen to have in memory is worse than
 * no search, because it answers "no matches" untruthfully.
 *
 * The delete chord on a row, with the field empty, asks first in the footer, and ↵ deletes
 * (AGENTS.md §1.2: a delete that cannot be undone asks, and says so). The yes is ↵ and not a
 * second press of the chord, because ⌥⌫ is the field's own word-delete and two of them are an edit
 * (REVIEW I2) — which is also why the chord is the field's whenever the field holds text, and
 * asks only if the field was already empty at the key before it (REREVIEW N2). ⎋, any
 * other key, typing or moving the selection takes the question back; a held key's auto-repeat is
 * not a yes, and nothing more is done while a delete is in flight.
 */
export function HistoryPanel({ initial, onResume, deleteAccel, onDelete }: HistoryPanelProps) {
  const [query, setQuery] = useState('');
  const [rows, setRows] = useState<ConversationSummary[]>(initial);
  const [loading, setLoading] = useState(false);
  const [failed, setFailed] = useState<string | null>(null);
  /** Incremented only by the visible Retry control, so the same query runs again. */
  const [attempt, setAttempt] = useState(0);
  /** The row a first press asked about. A ref beside it: two presses can land in one render. */
  const [armed, setArmedState] = useState<string | null>(null);
  const armedRef = useRef<string | null>(null);
  const confirmation = useDestructiveConfirmation(armed);
  const deleting = useRef(false);
  /**
   * The field was empty at the last key pressed in it — as it is when the sheet opens. A ref for the
   * handler (two keys can land in one render) and state for the hint, which names the chord only
   * where its next press asks (REREVIEW2 N11).
   */
  const emptyAtLastKey = useRef(true);
  const [emptyAtLastKeyDrawn, setEmptyAtLastKeyDrawn] = useState(true);
  const chord = usableInTheField(deleteAccel === null ? null : parseAccelerator(deleteAccel));
  const hint = chord === null || deleteAccel === null ? '' : formatAccelerator(deleteAccel);

  const setArmed = (id: string | null) => {
    if (id !== null && id !== armedRef.current) confirmation.close();
    armedRef.current = id;
    setArmedState(id);
  };

  useEffect(() => {
    if (query === '') {
      setRows(initial);
      setLoading(false);
      setFailed(null);
      return;
    }
    let cancelled = false;
    // The old unfiltered rows do not answer this query. Leaving them drawn while a search runs,
    // and especially after it fails, makes unrelated conversations look like matches.
    setRows([]);
    setLoading(true);
    setFailed(null);
    const handle = window.setTimeout(() => {
      listConversations(query, 60)
        .then((result) => {
          if (cancelled) return;
          setRows(result);
          setFailed(null);
        })
        .catch((err: unknown) => {
          if (!cancelled) setFailed(errorMessage(err));
        })
        .finally(() => {
          if (!cancelled) setLoading(false);
        });
    }, SEARCH_DEBOUNCE_MS);

    return () => {
      cancelled = true;
      window.clearTimeout(handle);
    };
  }, [attempt, initial, query]);

  const onKeyDown = (event: KeyboardEvent<HTMLInputElement>, row: ConversationSummary | undefined) => {
    if (MODIFIER_KEYS.has(event.key)) return;
    // Whether the field was already empty at the key before this one. A ⌥⌫ that has just emptied
    // the field is often followed by another from habit, which must not arm the top row for the ↵
    // meant to open it (REREVIEW N2). A bare modifier is not a key here: the ⌥ pressed again for
    // the second ⌥⌫ would otherwise make the field look long empty.
    const emptyBefore = emptyAtLastKey.current;
    emptyAtLastKey.current = query === '';
    setEmptyAtLastKeyDrawn(query === '');
    // ⌫, ↵ and ⎋ are how a candidate is edited, accepted and dismissed mid-composition
    // (`src/ui/ime.ts`).
    if (isImeKeystroke(event.nativeEvent)) return;
    const bare = !event.metaKey && !event.ctrlKey && !event.altKey && !event.shiftKey;
    const asked = armedRef.current !== null && row !== undefined && row.id === armedRef.current;
    if ((asked || deleting.current) && event.key === 'Enter' && bare) {
      // The yes. Taken from `List`, whose ↵ on the document would resume the row going away.
      event.preventDefault();
      event.stopPropagation();
      if (deleting.current || row === undefined) return;
      if (!confirmation.accept(destructiveActivation(event.nativeEvent, 'keyboard'))) return;
      deleting.current = true;
      void onDelete(row)
        .then((gone) => {
          if (gone) setRows((current) => current.filter((r) => r.id !== row.id));
        })
        .catch(() => {})
        .finally(() => {
          deleting.current = false;
          setArmed(null);
        });
      return;
    }
    if (asked && event.key === 'Escape') {
      // The no — and only that: the panel's own ⎋ would close the sheet as well.
      event.preventDefault();
      event.stopPropagation();
      setArmed(null);
      return;
    }
    // With text in the field the chord is the field's own (⌥⌫ deletes a word), and so it is with
    // nothing selected.
    if (chord === null || query !== '' || !emptyBefore || !matchesChord(event, chord)) {
      setArmed(null);
      return;
    }
    if (row === undefined) return;
    event.preventDefault();
    if (event.repeat) return;
    setArmed(row.id);
  };

  const armedRow = armed === null ? undefined : rows.find((r) => r.id === armed);

  return (
    <PickerOverlay<ConversationSummary>
      label="Recent conversations"
      placeholder="Search conversations…"
      query={query}
      onQueryChange={(next) => {
        setArmed(null);
        setQuery(next);
      }}
      items={rows}
      getKey={(row) => row.id}
      onActivate={(row) => onResume(row.id)}
      onKeyDown={onKeyDown}
      onSelectionChange={() => setArmed(null)}
      emptyMessage={
        failed ? (
          <div role="alert">
            <span>Could not search conversations: {failed}</span>{' '}
            <button type="button" className="ask-error-action" onClick={() => setAttempt((n) => n + 1)}>
              Retry search
            </button>
          </div>
        ) : loading ? (
          'Searching…'
        ) : query ? (
          'No conversation matches that.'
        ) : (
          'No conversations yet.'
        )
      }
      footer={
        armedRow !== undefined && chord !== null ? (
          <span role="status">
            Press <kbd>↵</kbd> to delete “{armedRow.title || armedRow.preview || 'Untitled'}” and its{' '}
            {plural(armedRow.messageCount, 'message')}. This cannot be undone. <kbd>⎋</kbd> keeps it.
          </span>
        ) : (
          <>
            {plural(rows.length, 'conversation')} · <kbd>↵</kbd> resume
            {chord !== null && query === '' && emptyAtLastKeyDrawn && rows.length > 0 && (
              <>
                {' '}
                · <kbd>{hint}</kbd> delete
              </>
            )}
          </>
        )
      }
      renderItem={(row) => (
        <>
          <span className="dibs-row-text" title={row.title}>
            <span className="ask-history-title">{row.title || row.preview}</span>
            <span className="ask-history-meta">
              {row.model} · {plural(row.messageCount, 'message')}
            </span>
          </span>
          <span className="dibs-row-badge" title={new Date(row.updatedAt).toLocaleString()}>
            {timeAgo(row.updatedAt)}
          </span>
        </>
      )}
    />
  );
}
