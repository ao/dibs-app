/**
 * The note editor — the one place in Dibs where the user types something long.
 *
 * ## It saves itself
 *
 * There is no Save button and no ⌘S. A note is a scratchpad you reach for mid-task,
 * and a scratchpad that can lose what you typed because a panel was dismissed by
 * clicking away is not a scratchpad. So: debounced autosave while typing, plus a
 * **flush on unmount** — which is what makes ⎋, ⌘1 and a mode switch safe, without
 * any of them knowing that a note is open. The two exits that are not an unmount —
 * a quit, and the window being hidden — call the host's `flushRef` instead.
 *
 * The flush reads the text out of a ref rather than from props or state, because an
 * unmount cleanup closes over the values from the render that installed it. Saving
 * on the way out is exactly the case where those are stale.
 *
 * ## Its own keys, on itself
 *
 * A local `onKeyDown` rather than a `document` listener. The hub unsubscribes the
 * Notes keymap while this is mounted (the same discipline `RenameField` and the ⌘K
 * overlay get), so nothing above needs to know which keys this claims — and the
 * hub's own chords stay live in the capture phase, which is deliberate: ⌘1 should
 * always get you out, and getting out saves.
 *
 * ⇥ cycles between the fields rather than leaving. A textarea has no use for a tab
 * stop out of the editor, and the browser default lands focus on a footer button
 * with an editor still open on top of it.
 *
 * ## Undo, find, and tasks are three pure modules and a thin shell
 *
 * `noteHistory`, `noteFind` and `noteMarkdown` hold every decision worth arguing
 * about — how much one ⌘Z takes back, where ⌘G wraps, what ↵ does inside a list —
 * and each is asserted without a DOM. What is left here is state, refs, and the two
 * things only a component can do: put the caret somewhere, and scroll.
 *
 * The chords, and why each one is free:
 *
 * | chord  | does                   | free because                                     |
 * |--------|------------------------|--------------------------------------------------|
 * | ⌘Z ⇧⌘Z | undo / redo            | unclaimed in the panel; universal                |
 * | ⌘F     | find in this note      | unclaimed; the list's own search is a bare field |
 * | ⌘G ⇧⌘G | next / previous hit    | unclaimed; macOS's own find-again chord          |
 * | ⌘E     | read view / write view | unclaimed; Obsidian's toggle for the same idea   |
 * | ⌘L     | task on this line      | unclaimed; Obsidian's "toggle checkbox status"   |
 * | ⌘B ⌘I  | bold / italic          | unclaimed; universal                             |
 *
 * **Not ⌘⇧C** for the task toggle, though it is the obvious letter: it was the shipped
 * default for `hotkey.surface.clipboard` until 0.1.5 (now ⌃⌘V, D40), and anyone who kept it
 * still reaches this window with it. A binding that fights the hotkey used to *reach* the
 * editor is the kind of collision a user reports as "the app opens twice".
 *
 * Every one of these matches on `event.code`, per `accelerator.ts`: on macOS ⌥-chords
 * compose and dead keys may never deliver a `keydown` at all, and matching on `key`
 * is the bug that made ⌥N type a `˜` instead of naming a note.
 */
import { Fragment, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import type { Note } from '@dibs/api';
import { isImeKeystroke } from './accelerator';
import {
  newHistory,
  recordEdit,
  recordStep,
  redo,
  undo,
  type NoteField,
  type NoteHistory,
  type NoteSnapshot,
} from './noteHistory';
import {
  findInNote,
  findStatus,
  firstIndexFrom,
  lineIndexAt,
  scrollTopFor,
  stepIndex,
} from './noteFind';
import {
  BOLD_MARKER,
  ITALIC_MARKER,
  continueList,
  inlineSpans,
  readBlocks,
  toggleTaskAt,
  wrapSelection,
  type ReadBlock,
} from './noteMarkdown';
import { segmentize } from './rowText';
import type { Span } from './search';
import { isMakeStickyChord, MAKE_STICKY_KEYS } from '../stickies/stickyChord';
import { NoteChangedElsewhere, noteTitle } from './notesIpc';
import './noteEditor.css';

/**
 * How long after the last keystroke a save goes out.
 *
 * Longer than the list's 60ms debounce on purpose: this one writes. 400ms is under
 * the ~1s at which people start to wonder whether anything is happening, and long
 * enough that ordinary typing produces one write per phrase rather than per letter.
 */
const AUTOSAVE_MS = 400;

export interface NoteEditorProps {
  readonly note: Note;
  /**
   * Resolves `null` when the note was deleted from under this editor, and rejects with
   * `NoteChangedElsewhere` when someone else wrote it after `base` — the `updatedAt` of the copy
   * this draft started from, which the host hands to `update_note` so the write is a
   * compare-and-set (`notesIpc.updateNote`).
   */
  readonly onSave: (id: string, title: string, body: string, base: string) => Promise<Note | null>;
  /** Leave the editor. The pending save is flushed by the unmount, not by this. */
  readonly onClose: () => void;
  /**
   * ⌘⌫. `name` is the note as the draft calls it, for what the host says. A host that answers
   * whether the delete happened (a promise — the hub's) keeps the draft until it has: refused, the
   * words typed since the last autosave are still here and are saved; done, nothing is written
   * after it. A host that answers nothing deletes at once.
   */
  readonly onDelete: (id: string, name: string) => void | Promise<boolean>;
  readonly onTogglePin: (id: string, pinned: boolean) => void;
  /** Something went wrong that the user has to be told about (§10). */
  readonly onError: (message: string) => void;
  /**
   * The host's handle on the body field.
   *
   * Optional, and the reason it exists is the panel: a hotkey that re-shows a hidden
   * window returns focus to `<body>`, and the hub has to be able to put the caret
   * back in the note. The editor autofocuses on mount, which covers every case
   * except that one.
   */
  readonly bodyRef?: React.RefObject<HTMLTextAreaElement | null>;
  /**
   * The host's handle on the pending save: write it now, and say whether it was written.
   *
   * The unmount flush makes every exit *inside* the window safe, and two exits are not inside
   * it. A quit ends the process with the 400 ms autosave still waiting, so a ⌘Q a moment after
   * typing took the last words with it; and a hide can be followed by a quit from the menu bar
   * inside the same 400 ms. The host calls this before both. It resolves `null` once the note is
   * saved (or nothing was pending), or the reason it was not — which has also been reported.
   */
  readonly flushRef?: React.RefObject<(() => Promise<string | null>) | null>;
  /**
   * Make this note a sticky (⌥⌘S, and a button beside the pin) — the hub's editor passes it; a
   * sticky's own editor does not, being one already (`stickies/`). Absent, neither is drawn.
   */
  readonly onMakeSticky?: () => void;
  /**
   * Which view the body opens in. The write view, unless the host says otherwise: a sticky with
   * text opens on the read view, where its `- [ ]` boxes can be ticked with one click.
   */
  readonly initialView?: 'write' | 'read';
  /**
   * The host asks before it deletes (a sticky's “Delete this note?”), so ⌘⌫ writes what was typed
   * first instead of dropping it: an answer of “Keep it” must not cost the last words. The delete
   * the host then sends waits in the notes queue behind that save (`notesIpc.ts`), so the note is
   * never saved after it is deleted. Absent, ⌘⌫ deletes at once, as the hub's does.
   */
  readonly deleteAsksFirst?: boolean;
  /**
   * The host's question: does this editor hold words not yet written — typing the autosave has not
   * sent, a save still with Rust, or a refused save on screen? A host that reads the note again
   * (a sticky brought to the front, a sync from another Mac) must not reopen the editor over them.
   */
  readonly pendingRef?: React.RefObject<(() => boolean) | null>;
  /**
   * The copy this editor now stands on: the note as a save of ours wrote it, or the other change
   * "Use the other" took. A host that compares what it reads with what the editor holds (a
   * sticky's `knownRef`) follows it, or it would take the editor's own copy for a change elsewhere.
   */
  readonly onCopyChanged?: (note: Note) => void;
  /**
   * The editor holds words it could not write (a refused save, a failed one) — the reason — or no
   * longer does (`null`). Only on a change, never per keystroke. A sticky tells Rust, so a quit
   * that cannot ask the sticky still says next time what was lost (`stickies::commands`).
   */
  readonly onHeld?: (reason: string | null) => void;
  /**
   * The editor went away holding words it could not write — a refused save left unresolved, a save
   * that failed again on the way out. What they were, and why, for a host that can keep them (the
   * hub's toast offers to copy them). Absent, the reason is said through `onError`.
   */
  readonly onLeftUnsaved?: (lost: { readonly title: string; readonly body: string; readonly reason: string }) => void;
  /** The host's read of the draft as typed — what a sticky keeps as a new note when its own goes. */
  readonly draftRef?: React.RefObject<(() => { readonly title: string; readonly body: string }) | null>;
  /**
   * The host's way to put text in where the caret is, as an edit of the editor's own — one undo
   * step, saved like typing. A clip pasted from the hub into a sticky (`stickies::commands::
   * paste_into_sticky`).
   */
  readonly insertRef?: React.RefObject<((text: string) => void) | null>;
}

/** The find bar's whole state. `null` is "closed", which is what ⎋ restores. */
interface FindState {
  readonly query: string;
  /** Index into the match list, or `-1` when there is nothing to be on. */
  readonly current: number;
  /**
   * Where the caret was when the bar opened.
   *
   * Kept so that *re-typing the query* re-derives the first hit from where the user
   * was reading, rather than from wherever the previous query happened to land.
   */
  readonly origin: number;
}

/** A caret the next commit has to install, because React has just replaced the value. */
interface PendingCaret {
  readonly field: NoteField;
  readonly start: number;
  readonly end: number;
}

export function NoteEditor({
  note,
  onSave,
  onClose,
  onDelete,
  onTogglePin,
  onError,
  bodyRef: hostBodyRef,
  flushRef,
  onMakeSticky,
  initialView = 'write',
  deleteAsksFirst = false,
  pendingRef,
  onCopyChanged,
  onHeld,
  onLeftUnsaved,
  draftRef,
  insertRef,
}: NoteEditorProps) {
  const [title, setTitle] = useState(note.title);
  const [body, setBody] = useState(note.body);
  /** `null` until the first save, then what the row says under the fields. */
  const [savedAt, setSavedAt] = useState<string | null>(null);
  /**
   * Which half of the editor the body pane is showing.
   *
   * The write view is a textarea and stays the default: "press the key and start
   * typing" is the premise of the mode, and a note that opened read-only would make
   * the first keystroke do nothing. The read view exists because a checkbox has to be
   * a real control to be clickable, and a `<textarea>` cannot contain one.
   */
  const [view, setView] = useState<'write' | 'read'>(initialView);
  const [find, setFind] = useState<FindState | null>(null);

  const titleRef = useRef<HTMLInputElement>(null);
  const ownBodyRef = useRef<HTMLTextAreaElement>(null);
  const bodyRef = hostBodyRef ?? ownBodyRef;
  const findRef = useRef<HTMLInputElement>(null);
  const marksRef = useRef<HTMLDivElement>(null);
  const readRef = useRef<HTMLDivElement>(null);

  /**
   * The latest text, and whether it differs from what is stored.
   *
   * In refs because the unmount flush needs *now*, not the render that installed
   * the cleanup — and because a save that fires with no changes is a write and a
   * list reload for nothing.
   */
  const draft = useRef({ title: note.title, body: note.body });
  const dirty = useRef(false);
  /**
   * The copy this draft started from: its `updatedAt`, moved on by every save of ours. A save
   * names it, and Rust writes only if nobody else has written the note since (`update_note`).
   */
  const base = useRef(note.updatedAt);
  /**
   * Someone else wrote the note after `base` — a sticky or the notes view, Ask, another Mac — and
   * this draft's save was refused. The note as it is now, until the user chooses: their text
   * stays on screen and is not saved again from the same copy, which would be refused again.
   */
  const [conflict, setConflict] = useState<Note | null>(null);
  const conflictRef = useRef<Note | null>(null);
  /** Whether the banner can still be shown — a refusal that arrives after the editor closed is said by the host. */
  const mounted = useRef(true);
  /**
   * ⌘⌫'s delete is with the host and has not answered: nothing is written meanwhile — a save that
   * landed after the delete is what final hunt 040 #1 fixed — and the draft is kept, in case it
   * is refused.
   */
  const deleting = useRef(false);
  const saveRef = useRef(onSave);
  saveRef.current = onSave;
  const errorRef = useRef(onError);
  errorRef.current = onError;
  const copyChangedRef = useRef(onCopyChanged);
  copyChangedRef.current = onCopyChanged;
  const heldCallbackRef = useRef(onHeld);
  heldCallbackRef.current = onHeld;
  const leftRef = useRef(onLeftUnsaved);
  leftRef.current = onLeftUnsaved;
  /** Saves sent and not yet answered. */
  const inFlight = useRef(0);
  /** Why this editor holds words it could not write, or `null` (`onHeld`). */
  const held = useRef<string | null>(null);
  const setHeld = useCallback((reason: string | null) => {
    if (held.current === reason) return;
    held.current = reason;
    heldCallbackRef.current?.(reason);
  }, []);
  /** Say that words could not be kept: to a host that can keep them, else as an error. */
  const lost = useCallback((reason: string) => {
    const keep = leftRef.current;
    if (keep !== undefined) keep({ ...draft.current, reason });
    else errorRef.current(reason);
  }, []);

  /**
   * The undo ring.
   *
   * A ref, not state: nothing on screen is derived from it, and putting it in state
   * would re-render the editor on every keystroke twice — once for the text and once
   * for a history nobody is looking at. It is seeded from the note as opened, so the
   * oldest ⌘Z always lands on "how it was when I got here".
   */
  const history = useRef<NoteHistory>(
    newHistory({
      title: note.title,
      body: note.body,
      field: 'body',
      start: note.body.length,
      end: note.body.length,
    }),
  );
  const pendingCaret = useRef<PendingCaret | null>(null);
  const wantFindFocus = useRef(false);
  /** Where to put the caret when the read view hands the text back. */
  const readReturn = useRef(0);

  /**
   * Write the draft out, if there is anything to write.
   *
   * Stable — it reads everything through refs — so the autosave effect below
   * re-runs on keystrokes rather than on identity churn, and the unmount flush is
   * installed once.
   */
  const flush = useCallback((id: string): Promise<string | null> => {
    if (!dirty.current || deleting.current) return Promise.resolve(null);
    const unresolved = conflictRef.current;
    // Not again from the same copy while the user has not chosen: it would be refused again.
    if (unresolved !== null) return Promise.resolve(new NoteChangedElsewhere(unresolved).message);
    dirty.current = false;
    inFlight.current += 1;
    const { title: t, body: b } = draft.current;
    return saveRef.current(id, t, b, base.current)
      .then((saved) => {
        if (saved === null) {
          // Deleted elsewhere while this editor had it open. Not an error — but
          // silence here would look like a successful save of a note that no
          // longer exists.
          const message = 'That note was deleted, so the change was not saved.';
          setHeld(null);
          errorRef.current(message);
          return message;
        }
        base.current = saved.updatedAt;
        setSavedAt(saved.updatedAt);
        if (!dirty.current) setHeld(null);
        copyChangedRef.current?.(saved);
        return null;
      })
      .catch((err: unknown) => {
        // Mark it dirty again so the next keystroke — or the unmount — tries
        // once more. A failed autosave that quietly gives up is how a note is
        // lost while the editor looks fine.
        dirty.current = true;
        if (err instanceof NoteChangedElsewhere) {
          // Lost a race: nothing was written, and the other change stands. Said on the editor,
          // with the choice (`ConflictBar`); an editor already closed has no bar, so it is said as
          // words not kept.
          if (mounted.current) {
            conflictRef.current = err.current;
            setConflict(err.current);
            setHeld(err.message);
          } else {
            lost(notKept(err.current));
          }
          return err.message;
        }
        const message = `Could not save this note: ${err instanceof Error ? err.message : String(err)}`;
        setHeld(message);
        if (mounted.current) errorRef.current(message);
        else lost(message);
        return message;
      })
      .finally(() => {
        inFlight.current -= 1;
      });
  }, [lost, setHeld]);

  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);

  // The host's handle — see `flushRef`. Withdrawn on the way out, when the unmount flush is
  // the one that runs.
  useEffect(() => {
    if (!flushRef) return;
    const handle = () => flush(note.id);
    flushRef.current = handle;
    return () => {
      if (flushRef.current === handle) flushRef.current = null;
    };
  }, [flush, flushRef, note.id]);

  // Debounced autosave. `title` and `body` are the dependencies rather than a
  // dirty flag, so a keystroke restarts the timer — which is what makes a burst of
  // typing one write.
  useEffect(() => {
    if (!dirty.current) return;
    const timer = setTimeout(() => flush(note.id), AUTOSAVE_MS);
    return () => clearTimeout(timer);
  }, [body, flush, note.id, title]);

  // The flush that makes every exit safe. Its own effect, keyed only on the id, so
  // it is installed once per note and not torn down and re-run on every keystroke
  // — a cleanup that ran on each character would save on each character. A refused save left
  // unresolved is not written over the other change on the way out — that is the user's choice to
  // make — but it is said, never dropped without a word (the re-check of st040, PROBE-3).
  useEffect(
    () => () => {
      const unresolved = conflictRef.current;
      if (unresolved !== null && dirty.current && !deleting.current) {
        lost(notKept(unresolved));
        return;
      }
      void flush(note.id);
    },
    [flush, lost, note.id],
  );

  // The host's read of the draft — see `draftRef`.
  useLayoutEffect(() => {
    if (!draftRef) return;
    const handle = () => ({ ...draft.current });
    draftRef.current = handle;
    return () => {
      if (draftRef.current === handle) draftRef.current = null;
    };
  }, [draftRef]);

  // The host's question — see `pendingRef`.
  useLayoutEffect(() => {
    if (!pendingRef) return;
    const handle = () => dirty.current || inFlight.current > 0 || conflictRef.current !== null;
    pendingRef.current = handle;
    return () => {
      if (pendingRef.current === handle) pendingRef.current = null;
    };
  }, [pendingRef]);

  /**
   * The keyboard starts in the body.
   *
   * Not the title: "press the key and start typing" is the whole premise, and a
   * caret in a field the user did not ask for means the first sentence they type
   * silently becomes a name. ⌥N moves to the title for the times they do want one.
   */
  useEffect(() => {
    const field = bodyRef.current;
    if (!field) return;
    field.focus();
    // At the end, so continuing an existing note continues it rather than typing
    // into the middle of its first word.
    field.setSelectionRange(field.value.length, field.value.length);
  }, [bodyRef, note.id]);

  /**
   * Install a caret the last commit asked for.
   *
   * `useLayoutEffect`, and with no dependency array on purpose: every one of these
   * comes from a *programmatic* text change — undo, a task toggle, a continued list,
   * a ⌘B wrap — where React has just replaced the field's value and the browser has
   * put the caret at the end of it. Restoring in a layout effect means the user never
   * sees the wrong caret, which they would with a passive effect.
   */
  useLayoutEffect(() => {
    const pending = pendingCaret.current;
    if (pending === null) return;
    const field = pending.field === 'title' ? titleRef.current : bodyRef.current;
    if (field === null) return;
    pendingCaret.current = null;
    field.focus();
    field.setSelectionRange(pending.start, pending.end);
  });

  /**
   * The read view takes focus when it appears, and that is not a nicety.
   *
   * This editor's keymap is a local `onKeyDown` (see the header), so it only sees keystrokes
   * that originate inside it and bubble up. Switching to the read view unmounts the textarea,
   * which drops focus to `<body>` — and from there ⌘E, ⎋ and ⌘Z would all be delivered
   * *outside* the editor and reach nothing at all, leaving a read view with no way out.
   *
   * `tabIndex={-1}`, so it is a focus target without becoming a tab stop; the arrow keys
   * then scroll the pane, which is what a reader wants anyway.
   */
  useLayoutEffect(() => {
    if (view !== 'read') return;
    readRef.current?.focus();
  }, [view]);

  /** The find field takes focus on the commit that mounts it, not before it exists. */
  useLayoutEffect(() => {
    if (!wantFindFocus.current) return;
    const input = findRef.current;
    if (input === null) return;
    wantFindFocus.current = false;
    input.focus();
    input.select();
  });

  /**
   * Fold one new state into the text, the draft, and the history.
   *
   * `kind` is the whole coalescing decision: `'typing'` may join the run in progress,
   * `'step'` is always its own entry. See `noteHistory` for where the seams are.
   */
  const commit = useCallback(
    (next: NoteSnapshot, kind: 'typing' | 'step', restoreCaret: boolean) => {
      const at = Date.now();
      history.current =
        kind === 'typing'
          ? recordEdit(history.current, next, at)
          : recordStep(history.current, next, at);
      draft.current = { title: next.title, body: next.body };
      dirty.current = true;
      setTitle(next.title);
      setBody(next.body);
      if (restoreCaret) {
        pendingCaret.current = { field: next.field, start: next.start, end: next.end };
      }
    },
    [],
  );

  /** A snapshot of the draft with one field replaced — the shape every edit produces. */
  const snapshotOf = useCallback(
    (field: NoteField, value: string, start: number, end: number): NoteSnapshot => ({
      title: field === 'title' ? value : draft.current.title,
      body: field === 'body' ? value : draft.current.body,
      field,
      start,
      end,
    }),
    [],
  );

  const stepHistory = useCallback(
    (direction: 'undo' | 'redo') => {
      const moved = direction === 'undo' ? undo(history.current) : redo(history.current);
      if (moved === null) return;
      history.current = moved.history;
      const snapshot = moved.snapshot;
      draft.current = { title: snapshot.title, body: snapshot.body };
      // Dirty even when the text is now identical to what is stored. Deciding otherwise
      // would mean the editor tracking what "stored" is, and the cost of being wrong the
      // other way is a lost undo; the cost of being wrong this way is one extra write.
      dirty.current = true;
      setTitle(snapshot.title);
      setBody(snapshot.body);
      // Back to the write view: undoing a task toggle from the read view has to show the
      // text it changed, and the caret has nowhere to go otherwise.
      setView('write');
      pendingCaret.current = { field: snapshot.field, start: snapshot.start, end: snapshot.end };
    },
    [],
  );

  /**
   * The banner's "Keep mine": write this draft over the other change, from the copy now stored —
   * and put the other change in the undo ring first, so it is not gone: ⌘Z brings it back (and
   * saving it then is the user's choice). The bar has shown it, on asking (`ConflictBar`).
   */
  const keepMine = useCallback(() => {
    const theirs = conflictRef.current;
    // A second click of a double-click finds nothing to resolve.
    if (theirs === null) return;
    conflictRef.current = null;
    setConflict(null);
    const at = Date.now();
    const mine: NoteSnapshot = { title: draft.current.title, body: draft.current.body, field: 'body', start: draft.current.body.length, end: draft.current.body.length };
    history.current = recordStep(
      history.current,
      { title: theirs.title, body: theirs.body, field: 'body', start: theirs.body.length, end: theirs.body.length },
      at,
    );
    history.current = recordStep(history.current, mine, at);
    base.current = theirs.updatedAt;
    void flush(note.id);
  }, [flush, note.id]);

  /**
   * The banner's "Use the other": the stored note replaces the draft, as one step of the undo ring,
   * so ⌘Z brings the user's text back (and saving it then is their choice, from the stored copy).
   */
  const takeTheirs = useCallback(() => {
    const theirs = conflictRef.current;
    if (theirs === null) return;
    conflictRef.current = null;
    setConflict(null);
    commit({ title: theirs.title, body: theirs.body, field: 'body', start: theirs.body.length, end: theirs.body.length }, 'step', true);
    // What is on screen is now what is stored: nothing to save.
    dirty.current = false;
    base.current = theirs.updatedAt;
    setSavedAt(theirs.updatedAt);
    setHeld(null);
    copyChangedRef.current?.(theirs);
  }, [commit, setHeld]);

  // The host's insert — see `insertRef`. In the write view at the caret; from the read view, at the
  // end of the text, and the write view shows where it went.
  const viewRef = useRef(view);
  viewRef.current = view;
  useLayoutEffect(() => {
    if (!insertRef) return;
    const handle = (text: string) => {
      const field = bodyRef.current;
      const current = draft.current.body;
      const writing = viewRef.current === 'write' && field !== null && document.activeElement === field;
      const start = writing ? field.selectionStart : current.length;
      const end = writing ? field.selectionEnd : current.length;
      const next = current.slice(0, start) + text + current.slice(end);
      const caret = start + text.length;
      commit({ title: draft.current.title, body: next, field: 'body', start: caret, end: caret }, 'step', true);
      setView('write');
    };
    insertRef.current = handle;
    return () => {
      if (insertRef.current === handle) insertRef.current = null;
    };
  }, [bodyRef, commit, insertRef]);

  // ── Find ──────────────────────────────────────────────────────────────

  const matches = useMemo(() => findInNote(body, find?.query ?? ''), [body, find?.query]);
  /**
   * The current hit, clamped rather than corrected in an effect.
   *
   * The body can change under an open find bar — the user can type in it — and the
   * match list shrinks with it. Clamping at the point of use means there is no window
   * in which `current` points past the end of the list.
   */
  const current = find === null ? -1 : Math.min(find.current, matches.matches.length - 1);

  /** Keep the highlight mirror on the same line as the text it sits behind. */
  const syncMarks = useCallback(() => {
    const field = bodyRef.current;
    const marks = marksRef.current;
    if (field === null || marks === null) return;
    marks.scrollTop = field.scrollTop;
    marks.scrollLeft = field.scrollLeft;
  }, [bodyRef]);

  const showMatch = useCallback(
    (all: readonly Span[], index: number, moveFocus: boolean) => {
      const field = bodyRef.current;
      const span = all[index];
      if (field === null || span === undefined) return;
      field.setSelectionRange(span.start, span.end);
      // A textarea does not scroll to a selection it was given while unfocused, so the
      // scroll is computed rather than hoped for. See `scrollTopFor` for why it is a
      // nudge and not a guarantee.
      const lineHeight = Number.parseFloat(getComputedStyle(field).lineHeight);
      field.scrollTop = scrollTopFor(
        lineIndexAt(field.value, span.start),
        lineHeight,
        field.clientHeight,
        field.scrollTop,
      );
      syncMarks();
      if (moveFocus) field.focus();
    },
    [bodyRef, syncMarks],
  );

  const openFind = useCallback(() => {
    const field = bodyRef.current;
    const selected =
      field !== null && field.selectionEnd > field.selectionStart
        ? field.value.slice(field.selectionStart, field.selectionEnd)
        : '';
    const origin = field?.selectionStart ?? 0;
    setFind((open) => {
      // A selection seeds the query. macOS spells that gesture ⌘E ("use selection for
      // find"), and ⌘E is the view toggle here — so it is folded into ⌘F instead, which is
      // where a user reaches anyway. A multi-line selection is not a find term.
      const query = selected !== '' && !selected.includes('\n') ? selected : open?.query ?? '';
      const found = findInNote(draft.current.body, query);
      return { query, current: firstIndexFrom(found.matches, origin), origin };
    });
    // The find bar is a control over the text, and the read view has no text to select.
    setView('write');
    wantFindFocus.current = true;
  }, [bodyRef]);

  const closeFind = useCallback(() => {
    setFind(null);
    // Focus back to the body with the hit still selected. ⎋ out of a find bar means "I
    // found it", so landing on the match is the point — and this is the layer that must
    // not reach `onClose`, because ⎋ closing the whole note out from under a find was
    // exactly the bug this app has already had once.
    bodyRef.current?.focus();
  }, [bodyRef]);

  const stepMatch = useCallback(
    (delta: number) => {
      if (find === null) return;
      const next = stepIndex(matches.matches.length, current, delta);
      if (next < 0) return;
      setFind({ ...find, current: next });
      showMatch(matches.matches, next, false);
    },
    [current, find, matches.matches, showMatch],
  );

  const onFindQuery = useCallback(
    (query: string) => {
      const found = findInNote(draft.current.body, query);
      const index = firstIndexFrom(found.matches, find?.origin ?? 0);
      setFind({ query, current: index, origin: find?.origin ?? 0 });
      // Incremental: the first hit lights up as the query is typed, from where the user
      // was reading rather than from the top of the note.
      showMatch(found.matches, index, false);
    },
    [find?.origin, showMatch],
  );

  // ── Markdown ──────────────────────────────────────────────────────────

  const toggleTaskOnLine = useCallback(
    (offset: number, restoreCaret: boolean) => {
      const edit = toggleTaskAt(draft.current.body, offset);
      commit(snapshotOf('body', edit.text, edit.caret, edit.caret), 'step', restoreCaret);
    },
    [commit, snapshotOf],
  );

  const toggleView = useCallback(() => {
    if (view === 'read') {
      pendingCaret.current = { field: 'body', start: readReturn.current, end: readReturn.current };
      setView('write');
      return;
    }
    readReturn.current = bodyRef.current?.selectionStart ?? 0;
    setFind(null);
    setView('read');
  }, [bodyRef, view]);

  /** Clicking the read view's text is asking to edit that line, so it goes back and lands there. */
  const onReadClick = useCallback(
    (event: React.MouseEvent<HTMLDivElement>) => {
      const target = event.target as HTMLElement | null;
      if (target === null || target.closest('input') !== null) return;
      const at = target.closest('[data-at]')?.getAttribute('data-at');
      if (at !== null && at !== undefined) readReturn.current = Number(at);
      pendingCaret.current = { field: 'body', start: readReturn.current, end: readReturn.current };
      setView('write');
    },
    [],
  );

  const blocks = useMemo(() => (view === 'read' ? readBlocks(body) : []), [body, view]);

  // ── Keys ──────────────────────────────────────────────────────────────

  const onKeyDown = useCallback(
    (event: React.KeyboardEvent<HTMLDivElement>) => {
      // A composition owns the bare keys — ⎋ cancels it, ↵ commits it — but not ⌥N,
      // which is the tilde dead key and also this editor's "name it" chord. See
      // `isImeKeystroke`.
      // `nativeEvent`, because React's synthetic keyboard event does not carry
      // `isComposing` — it is only on the DOM event underneath.
      if (isImeKeystroke(event.nativeEvent)) return;

      const plain = !event.metaKey && !event.altKey && !event.ctrlKey;
      /** ⌘ alone or with ⇧ — the shape every chord below this editor's ⌥N uses. */
      const cmd = event.metaKey && !event.altKey && !event.ctrlKey;
      const inFind = document.activeElement === findRef.current;
      const inBody = document.activeElement === bodyRef.current;

      if (cmd && event.code === 'KeyZ') {
        // Ours, not the field's. A controlled textarea's native stack is reset by every
        // keystroke React writes back, so leaving ⌘Z to the browser is what made undo in
        // a note either do nothing or swallow the whole field. See `noteHistory`.
        event.preventDefault();
        stepHistory(event.shiftKey ? 'redo' : 'undo');
        return;
      }

      if (cmd && event.code === 'KeyF' && !event.shiftKey) {
        event.preventDefault();
        openFind();
        return;
      }

      if (cmd && event.code === 'KeyG') {
        event.preventDefault();
        stepMatch(event.shiftKey ? -1 : 1);
        return;
      }

      if (cmd && event.code === 'KeyE' && !event.shiftKey) {
        event.preventDefault();
        toggleView();
        return;
      }

      if (cmd && event.code === 'KeyL' && !event.shiftKey && inBody) {
        event.preventDefault();
        toggleTaskOnLine(bodyRef.current?.selectionStart ?? 0, true);
        return;
      }

      if (cmd && !event.shiftKey && inBody && (event.code === 'KeyB' || event.code === 'KeyI')) {
        const field = bodyRef.current;
        if (field !== null) {
          event.preventDefault();
          const marker = event.code === 'KeyB' ? BOLD_MARKER : ITALIC_MARKER;
          const wrapped = wrapSelection(field.value, field.selectionStart, field.selectionEnd, marker);
          commit(snapshotOf('body', wrapped.text, wrapped.start, wrapped.end), 'step', true);
        }
        return;
      }

      if (event.key === 'Escape') {
        event.preventDefault();
        // **Layered, innermost first.** ⎋ in this app closes one thing at a time, and
        // getting the order wrong here takes the whole window down — which has happened
        // before, from Settings. A find bar and a read view are both *inside* the note, so
        // both come before leaving it.
        if (find !== null) {
          closeFind();
          return;
        }
        if (view === 'read') {
          toggleView();
          return;
        }
        onClose();
        return;
      }

      // ↵ in the find field steps through the hits. It must never reach the note: a find
      // bar that types a newline into what you were searching is a data-losing surprise.
      if (event.key === 'Enter' && plain && inFind) {
        event.preventDefault();
        stepMatch(event.shiftKey ? -1 : 1);
        return;
      }

      // ⌘↵ — done. The same "commit and leave" chord the composer in Ask uses, and
      // the reason plain ↵ can stay a newline, which is what a note needs it to be.
      if (event.key === 'Enter' && event.metaKey && !event.altKey && !event.ctrlKey) {
        event.preventDefault();
        onClose();
        return;
      }

      // ↵ inside a list continues it. Only inside a list: `continueList` answers `null`
      // everywhere else and the textarea's own newline is left alone, which is most of the
      // time and is the behaviour a note needs by default.
      if (event.key === 'Enter' && plain && !event.shiftKey && inBody) {
        const field = bodyRef.current;
        if (field !== null && field.selectionStart === field.selectionEnd) {
          const continued = continueList(field.value, field.selectionStart);
          if (continued !== null) {
            event.preventDefault();
            commit(
              snapshotOf('body', continued.text, continued.caret, continued.caret),
              'step',
              true,
            );
            return;
          }
        }
      }

      // ⌘⌫ — delete this note. Cmd rather than the mode's `hotkey.delete`, because
      // ⌥⌫ is delete-previous-word and inside a textarea that is a key the user
      // needs far more often than they need to destroy the note.
      //
      // Not from the find field, and that guard arrived with the find field: in a macOS text
      // field ⌘⌫ means "clear this line", so a user emptying a mistyped query with the chord
      // their hands already know would have destroyed the note they were searching.
      if (!inFind && event.key === 'Backspace' && event.metaKey && !event.altKey && !event.ctrlKey) {
        event.preventDefault();
        // A second ⌘⌫ (or a held one) while the first is with the host is not a second delete.
        if (deleting.current) return;
        const name = noteTitle({ title: draft.current.title, preview: draft.current.body });
        // A host that asks first (a sticky's "Delete this note?") gets what was typed written
        // now, ahead of the delete it may confirm (`deleteAsksFirst`).
        if (deleteAsksFirst) {
          void flush(note.id);
          onDelete(note.id, name);
          return;
        }
        // Otherwise nothing is written while the delete is asked — a save after it answered "That
        // note was deleted, so the change was not saved." to the user who deleted it, and sync
        // could hear "saved" after "removed" (final hunt 040 #1) — but the draft is kept until the
        // delete has happened: a refused one must not cost the words typed since the last save.
        const asked = onDelete(note.id, name);
        if (asked === undefined) {
          dirty.current = false;
          return;
        }
        deleting.current = true;
        asked.then(
          (deleted) => {
            deleting.current = false;
            if (deleted) dirty.current = false;
            else void flush(note.id);
          },
          () => {
            deleting.current = false;
            void flush(note.id);
          },
        );
        return;
      }

      // ⌥⌘S — make it a sticky, where the host offers it (`stickies/stickyChord.ts` says why
      // this chord is free here).
      if (onMakeSticky !== undefined && isMakeStickyChord(event)) {
        event.preventDefault();
        onMakeSticky();
        return;
      }

      // ⌥N — name it. Kept as ⌥N because `isImeKeystroke` is what makes it arrive at all
      // (it is the tilde dead key); the schema's `hotkey.rename` default has since moved to
      // ⌥R, which is a drift worth closing by threading the setting in — see the stream
      // report rather than a second hardcoded letter here.
      if (event.altKey && event.code === 'KeyN' && !event.metaKey && !event.ctrlKey) {
        event.preventDefault();
        titleRef.current?.focus();
        titleRef.current?.select();
        return;
      }

      if (event.key === 'Tab' && plain) {
        // Cycle, never leave — see the header.
        event.preventDefault();
        if (inFind || document.activeElement === titleRef.current) bodyRef.current?.focus();
        else titleRef.current?.focus();
      }
    },
    [
      bodyRef,
      closeFind,
      commit,
      deleteAsksFirst,
      find,
      flush,
      note.id,
      onClose,
      onDelete,
      onMakeSticky,
      openFind,
      snapshotOf,
      stepHistory,
      stepMatch,
      toggleTaskOnLine,
      toggleView,
      view,
    ],
  );

  return (
    // Not a `role="dialog"`: it is the mode's content, occupying the same pane the
    // list does, and announcing it as a dialog would tell a screen reader there is
    // something behind it to go back to.
    <div className="dibs-hub-noteeditor" onKeyDown={onKeyDown}>
      {/* With a note open there is no field above it, so its title row is the top of the panel
          and moves the window — around the title field and the pin, which take their own
          presses (`ClipboardSurface`'s field row says how). The body is never a handle. */}
      <div className="dibs-hub-notehead" data-tauri-drag-region="deep">
        <input
          ref={titleRef}
          className="dibs-hub-notetitlefield"
          value={title}
          placeholder="Name it, or leave it — the first line will do"
          aria-label="Note title"
          spellCheck={false}
          autoComplete="off"
          type="text"
          onChange={(event) => {
            const field = event.target;
            commit(
              snapshotOf('title', field.value, field.selectionStart ?? 0, field.selectionEnd ?? 0),
              'typing',
              false,
            );
          }}
        />
        <button
          type="button"
          className="dibs-hub-notepin"
          data-pinned={note.pinned || undefined}
          title={note.pinned ? 'Unpin this note' : 'Pin this note'}
          aria-label={note.pinned ? 'Unpin this note' : 'Pin this note'}
          onClick={() => onTogglePin(note.id, !note.pinned)}
        >
          {note.pinned ? '★' : '☆'}
        </button>
        {onMakeSticky !== undefined && (
          <button
            type="button"
            className="dibs-hub-notepin"
            title={`Make sticky (${MAKE_STICKY_KEYS}) — keep this note on screen`}
            aria-label="Make sticky"
            onClick={onMakeSticky}
          >
            ▤
          </button>
        )}
      </div>

      {conflict !== null && <ConflictBar note={conflict} onKeepMine={keepMine} onTakeTheirs={takeTheirs} />}

      {find !== null && (
        <FindBar
          inputRef={findRef}
          query={find.query}
          status={findStatus(matches, current, find.query)}
          onQuery={onFindQuery}
          onStep={stepMatch}
          onClose={closeFind}
        />
      )}

      {view === 'read' ? (
        <ReadView
          containerRef={readRef}
          blocks={blocks}
          empty={body.trim() === ''}
          onToggle={toggleTaskOnLine}
          onClick={onReadClick}
        />
      ) : (
        <div className="dibs-hub-notebodywrap">
          {/*
            The highlight mirror: the same text, behind the textarea, with the hits
            marked. A textarea cannot style a range of its own value, and the only other
            way to show a match is the field's selection — which macOS paints in a muted
            grey while the find field has focus, i.e. exactly when the user is looking for
            it. The mirror is `aria-hidden` because the text it repeats is already in the
            field, and rendered only while finding, so it costs nothing the rest of the
            time.

            Its alignment is not a coincidence to be maintained by hand: one CSS rule sets
            every text-metric property on both elements. See `noteEditor.css`.
          */}
          {find !== null && matches.matches.length > 0 && (
            <div className="dibs-hub-notemarks" ref={marksRef} aria-hidden>
              <Marks text={body} spans={matches.matches} current={current} />
            </div>
          )}
          <textarea
            ref={bodyRef}
            className="dibs-hub-notebody"
            value={body}
            placeholder="Write it down."
            aria-label="Note"
            spellCheck
            onScroll={syncMarks}
            onChange={(event) => {
              const field = event.target;
              commit(
                snapshotOf('body', field.value, field.selectionStart, field.selectionEnd),
                'typing',
                false,
              );
            }}
          />
        </div>
      )}

      <div className="dibs-footer dibs-hub-footer" data-tauri-drag-region="deep">
        {/* Says "Saved", not "Saving…": the interesting claim is that the text is
            safe, and a spinner on a 400ms debounce would flicker on every phrase. */}
        <span className="dibs-hub-count">{savedAt === null ? 'Autosaves' : 'Saved'}</span>
        <span className="dibs-hub-hints">
          <span className="dibs-hub-hint">
            <kbd>⌘↵</kbd> done
          </span>
          <span className="dibs-hub-hint">
            <kbd>⌘E</kbd> {view === 'read' ? 'write' : 'read'}
          </span>
          <span className="dibs-hub-hint" data-optional>
            <kbd>⌘F</kbd> find
          </span>
          {/* Only in the write view: ⌘L acts on the line under the caret, and the read view
              has no caret — a hint for a key that does nothing is worse than no hint. There
              the checkbox itself is the affordance. */}
          {view === 'write' && (
            <span className="dibs-hub-hint" data-optional>
              <kbd>⌘L</kbd> task
            </span>
          )}
          <span className="dibs-hub-hint" data-optional>
            <kbd>⌥N</kbd> name
          </span>
          {onMakeSticky !== undefined && (
            <span className="dibs-hub-hint" data-optional>
              <kbd>{MAKE_STICKY_KEYS}</kbd> sticky
            </span>
          )}
          <span className="dibs-hub-hint" data-optional>
            <kbd>⌘⌫</kbd> delete
          </span>
        </span>
      </div>
    </div>
  );
}

/**
 * A save of this draft was refused because the note was written somewhere else after this editor's
 * copy (`update_note`'s compare-and-set). Says so, names the note, and offers both ways out —
 * neither edit is dropped without the user choosing. Not a dialog: the draft stays editable.
 */
function ConflictBar({
  note,
  onKeepMine,
  onTakeTheirs,
}: {
  readonly note: Note;
  readonly onKeepMine: () => void;
  readonly onTakeTheirs: () => void;
}) {
  const name = noteTitle({ title: note.title, preview: note.body });
  /** The other change, shown on asking: Keep mine is never a choice made blind (re-check #13). */
  const [showing, setShowing] = useState(false);
  return (
    <div className="dibs-hub-noteconflict" role="alert">
      <span className="dibs-hub-noteconflicttext">
        “{name}” was changed somewhere else after you started typing here, so your change is not saved.
      </span>
      <button type="button" className="dibs-hub-noteconflictbtn" aria-expanded={showing} onClick={() => setShowing((open) => !open)}>
        {showing ? 'Hide the other change' : 'Show the other change'}
      </button>
      <button
        type="button"
        className="dibs-hub-noteconflictbtn"
        title="Save your text over the other change — ⌘Z brings the other back"
        onClick={onKeepMine}
      >
        Keep mine
      </button>
      <button
        type="button"
        className="dibs-hub-noteconflictbtn"
        title="Show the other change instead — ⌘Z brings yours back"
        onClick={onTakeTheirs}
      >
        Use the other
      </button>
      {showing && (
        <pre className="dibs-hub-noteconflictother" aria-label="The other change" tabIndex={-1}>
          {note.title.trim() === '' ? note.body : `${note.title}\n${note.body}`}
        </pre>
      )}
    </div>
  );
}

/** What is said when a refused save's typing goes with the editor. */
function notKept(current: Note): string {
  return `“${noteTitle({ title: current.title, preview: current.body })}” was changed somewhere else, so what you typed was not saved.`;
}

interface FindBarProps {
  readonly inputRef: React.RefObject<HTMLInputElement | null>;
  readonly query: string;
  readonly status: string;
  readonly onQuery: (query: string) => void;
  readonly onStep: (delta: number) => void;
  readonly onClose: () => void;
}

/**
 * Safari's find bar, in a panel: a field, a count, two steppers, and a way out.
 *
 * The count is the load-bearing part rather than decoration. A match can be off screen,
 * and without a total the user cannot tell "there are no more" from "the key stopped
 * working" — which is the complaint filed against every find bar that omits it.
 */
function FindBar({ inputRef, query, status, onQuery, onStep, onClose }: FindBarProps) {
  return (
    <div className="dibs-hub-notefind" role="search">
      <input
        ref={inputRef}
        className="dibs-hub-notefindfield"
        type="text"
        value={query}
        placeholder="Find in this note"
        aria-label="Find in this note"
        spellCheck={false}
        autoComplete="off"
        onChange={(event) => onQuery(event.target.value)}
      />
      {/* Polite, so stepping through hits does not interrupt what a screen reader is
          already reading — but announced, because the count is the answer. */}
      <span className="dibs-hub-notefindcount" aria-live="polite">
        {status}
      </span>
      <button
        type="button"
        className="dibs-hub-notefindstep"
        aria-label="Previous match"
        title="Previous match (⇧⌘G)"
        onClick={() => onStep(-1)}
      >
        ‹
      </button>
      <button
        type="button"
        className="dibs-hub-notefindstep"
        aria-label="Next match"
        title="Next match (⌘G)"
        onClick={() => onStep(1)}
      >
        ›
      </button>
      <button
        type="button"
        className="dibs-hub-notefindstep"
        aria-label="Close find"
        title="Close find (⎋)"
        onClick={onClose}
      >
        ✕
      </button>
    </div>
  );
}

function Marks({
  text,
  spans,
  current,
}: {
  readonly text: string;
  readonly spans: readonly Span[];
  readonly current: number;
}) {
  // `segmentize` is the list's own interleaver, reused: the spans are non-overlapping and
  // ascending here too, so the nth matched segment is the nth span — which is how the
  // current hit is told apart from the rest without a second pass over the text.
  let seen = -1;
  return (
    <>
      {segmentize(text, spans).map((segment, i) => {
        if (!segment.matched) return <Fragment key={i}>{segment.text}</Fragment>;
        seen += 1;
        return (
          <mark key={i} className="dibs-hub-notemark" data-current={seen === current || undefined}>
            {segment.text}
          </mark>
        );
      })}
      {/* A trailing newline renders the final empty line box, so a note that ends in ↵
          keeps the mirror's height in step with the textarea's. */}
      {'\n'}
    </>
  );
}

interface ReadViewProps {
  readonly containerRef: React.RefObject<HTMLDivElement | null>;
  readonly blocks: readonly ReadBlock[];
  readonly empty: boolean;
  readonly onToggle: (offset: number, restoreCaret: boolean) => void;
  readonly onClick: (event: React.MouseEvent<HTMLDivElement>) => void;
}

/**
 * The note, rendered — which exists for one reason: a checkbox has to be a real control
 * to be clickable, and a `<textarea>` holds text and nothing else.
 *
 * Every block carries `data-at`, the offset of the line it came from. That is what makes
 * a click here an edit *there*: ticking a box rewrites one line of the body, and clicking
 * a paragraph returns to the write view with the caret on it. There is no second copy of
 * the text and nothing to keep in step.
 */
function ReadView({ containerRef, blocks, empty, onToggle, onClick }: ReadViewProps) {
  if (empty) {
    return (
      <div
        ref={containerRef}
        className="dibs-hub-noteread dibs-hub-noteread-empty"
        tabIndex={-1}
        onClick={onClick}
      >
        <p className="dibs-hub-meta">Nothing written yet. ⌘E to write.</p>
      </div>
    );
  }

  return (
    <div ref={containerRef} className="dibs-hub-noteread" tabIndex={-1} onClick={onClick}>
      {blocks.map((block) => {
        const at = block.line.start;
        switch (block.kind) {
          case 'heading':
            // A `<p>` with a level, not an `<h1>`. A note's `#` is emphasis *within* the
            // note; injecting real headings would put the user's first line into the
            // panel's document outline as its top-level heading, which is a lie a screen
            // reader would repeat.
            return (
              <p key={at} className="dibs-hub-noteheading" data-level={block.level} data-at={at}>
                <Inline text={block.text} />
              </p>
            );
          case 'task':
            return (
              <div key={at} className="dibs-hub-notetask" data-depth={block.depth} data-at={at}>
                <input
                  type="checkbox"
                  className="dibs-hub-notecheck"
                  checked={block.checked}
                  aria-label={block.text === '' ? 'Task' : block.text}
                  onChange={() => onToggle(at, false)}
                />
                <span className="dibs-hub-notetasktext" data-done={block.checked || undefined}>
                  <Inline text={block.text} />
                </span>
              </div>
            );
          case 'bullet':
            return (
              <div key={at} className="dibs-hub-notebullet" data-depth={block.depth} data-at={at}>
                <span className="dibs-hub-notedot" aria-hidden>
                  •
                </span>
                <span>
                  <Inline text={block.text} />
                </span>
              </div>
            );
          case 'blank':
            return <div key={at} className="dibs-hub-noteblank" data-at={at} />;
          default:
            return (
              <p key={at} className="dibs-hub-notepara" data-at={at}>
                <Inline text={block.text} />
              </p>
            );
        }
      })}
    </div>
  );
}

function Inline({ text }: { readonly text: string }) {
  return (
    <>
      {inlineSpans(text).map((span, i) => {
        switch (span.kind) {
          case 'strong':
            return <strong key={i}>{span.text}</strong>;
          case 'em':
            return <em key={i}>{span.text}</em>;
          case 'code':
            return (
              <code key={i} className="dibs-hub-notecode">
                {span.text}
              </code>
            );
          default:
            return <Fragment key={i}>{span.text}</Fragment>;
        }
      })}
    </>
  );
}
