/**
 * Notes mode's list.
 *
 * Single-line 44px rows, the hub's own (`VirtualList`, `dibs-row`) — not a
 * two-line note card. Density is the feature (§15.4), and a title with its first
 * words trailing after it is the same shape `AppRow` already uses for a bundle and
 * its alias, so a note row reads as another row of this window rather than as a
 * widget from somewhere else. The full body is one ↵ away in the editor, which is
 * the right place to spend vertical space.
 *
 * Ordering is Rust's — pinned first, then most recently edited. Nothing here
 * reorders what arrives.
 */
import type { NoteSummary } from '@dibs/api';
import { ScopeEmptyLine } from './FieldRows';
import { noteSubtitle, noteTitle } from './notesIpc';
import { VirtualList } from './VirtualList';

export interface NoteListProps {
  readonly notes: readonly NoteSummary[];
  readonly selectedIndex: number;
  readonly rowHeight: number;
  readonly query: string;
  readonly loading: boolean;
  readonly error: string | null;
  readonly onSelect: (index: number) => void;
  readonly onActivate: (index: number) => void;
  readonly onTogglePin: (note: NoteSummary) => void;
  /** ⌘N, also offered as a button — see `NotesEmpty`. */
  readonly onCreate: () => void;
  /** In the hub: drop the Notes chip and search everything for the query (`AppList`'s twin). */
  readonly onWiden?: () => void;
}

export function NoteList({
  notes,
  selectedIndex,
  rowHeight,
  query,
  loading,
  error,
  onSelect,
  onActivate,
  onTogglePin,
  onCreate,
  onWiden,
}: NoteListProps) {
  if (notes.length === 0) {
    return <NotesEmpty error={error} loading={loading} query={query} onCreate={onCreate} onWiden={onWiden} />;
  }

  return (
    <VirtualList
      count={notes.length}
      rowHeight={rowHeight}
      selectedIndex={selectedIndex}
      getKey={(i) => notes[i]?.id ?? String(i)}
      renderRow={(i) => {
        const note = notes[i];
        return note ? <NoteRow note={note} onTogglePin={() => onTogglePin(note)} /> : null;
      }}
      onSelect={onSelect}
      onActivate={onActivate}
      ariaLabel="Notes"
    />
  );
}

/**
 * A note row's contents, without the pin control.
 *
 * Exported for `UnifiedList`, which draws notes inside the mixed ⌘1 list. The star is left
 * out there deliberately: in a list of three different kinds of thing, a control that only
 * some rows have reads as an inconsistency rather than as an affordance — and pinning a note
 * from the mixed list is `→` away like every other verb.
 */
export function NoteRowBody({ note }: { readonly note: NoteSummary }) {
  const subtitle = noteSubtitle(note);
  return (
    <div className="dibs-hub-noterow">
      <span className="dibs-row-kind" aria-hidden>
        <svg viewBox="0 0 16 16">
          <path
            d="M3.5 2h6L13 5.5V14H3.5z"
            fill="none"
            stroke="currentColor"
            strokeWidth="1.4"
            strokeLinejoin="round"
          />
          <path d="M9.25 2v3.75H13" fill="none" stroke="currentColor" strokeWidth="1.4" />
        </svg>
      </span>
      <span className="dibs-hub-notetitle">{noteTitle(note)}</span>
      {subtitle !== null && <span className="dibs-hub-notepreview">{subtitle}</span>}
      {note.pinned && (
        <span className="dibs-hub-notepin" data-pinned aria-label="Pinned">
          ★
        </span>
      )}
      <span className="dibs-hub-appkind">Note</span>
    </div>
  );
}

function NoteRow({
  note,
  onTogglePin,
}: {
  readonly note: NoteSummary;
  readonly onTogglePin: () => void;
}) {
  const subtitle = noteSubtitle(note);
  return (
    <div className="dibs-hub-noterow">
      {/* A page with a folded corner. Inline SVG for the same reason `AppRow`'s
          glyph is: it has to paint before anything loads, and `currentColor` keeps
          it right in both themes. `dibs-row-kind` is the shared leading slot — see
          `--dibs-icon`. */}
      <span className="dibs-row-kind" aria-hidden>
        <svg viewBox="0 0 16 16">
          <path
            d="M3.5 2h6L13 5.5V14H3.5z"
            fill="none"
            stroke="currentColor"
            strokeWidth="1.4"
            strokeLinejoin="round"
          />
          <path d="M9.25 2v3.75H13" fill="none" stroke="currentColor" strokeWidth="1.4" />
        </svg>
      </span>
      <span className="dibs-hub-notetitle">{noteTitle(note)}</span>
      {subtitle !== null && <span className="dibs-hub-notepreview">{subtitle}</span>}
      {/*
        The pin control, on the row rather than only on the selection — the same
        rule `ClipRow` follows: the pointer is over *this* row, and a mouse
        affordance that acted on the keyboard's selection would pin the wrong thing.

        `stopPropagation` because the row itself activates on click, and pinning a
        note must not also open it.
      */}
      <button
        type="button"
        className="dibs-hub-notepin"
        data-pinned={note.pinned || undefined}
        title={note.pinned ? 'Unpin this note' : 'Pin this note'}
        aria-label={note.pinned ? 'Unpin this note' : 'Pin this note'}
        onClick={(event) => {
          event.stopPropagation();
          onTogglePin();
        }}
      >
        {note.pinned ? '★' : '☆'}
      </button>
    </div>
  );
}

interface NotesEmptyProps {
  readonly error: string | null;
  readonly loading: boolean;
  readonly query: string;
  readonly onCreate: () => void;
  readonly onWiden?: () => void;
}

/**
 * Every reason the list can be empty, told apart — the discipline the clip and app
 * lists already use, because "you have written nothing" and "this build has no
 * notes commands" look identical otherwise.
 *
 * The no-notes-yet case is the only empty state in the window with a *button* in
 * it. An empty screen should be an invitation to act, and this is the one mode
 * where the thing to do next is create something rather than copy something.
 */
function NotesEmpty({ error, loading, query, onCreate, onWiden }: NotesEmptyProps) {
  if (error !== null) {
    return (
      <div className="dibs-empty">
        <p className="dibs-hub-error">Could not read your notes.</p>
        <p className="dibs-hub-meta">{error}</p>
      </div>
    );
  }

  if (loading) {
    return (
      <div className="dibs-empty">
        <p>Loading…</p>
      </div>
    );
  }

  if (query.trim() !== '') {
    return (
      <div className="dibs-empty">
        {onWiden ? <ScopeEmptyLine scope="notes" query={query} onWiden={onWiden} /> : <p>No note matches “{query}”</p>}
        <p className="dibs-hub-meta">
          <kbd>⌫</kbd> to widen the search, or <kbd>⌘N</kbd> to write this down.
        </p>
      </div>
    );
  }

  return (
    <div className="dibs-empty">
      <p>No notes yet</p>
      <p className="dibs-hub-meta">Somewhere to put the thing you would otherwise retype.</p>
      <button type="button" className="dibs-hub-retry" onClick={onCreate}>
        New note
      </button>
    </div>
  );
}
