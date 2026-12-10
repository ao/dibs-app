/**
 * One sticky: a note in a small window of its own, with a coloured header that drags it, folds it
 * and holds its switches, and the note's own editor under it.
 *
 * Loaded as `index.html?surface=sticky&note=<id>` by `src-tauri/src/stickies/commands.rs`, one
 * window per note.
 *
 * ## The note is the note
 *
 * The body is `NoteEditor` — the Notes editor, unchanged: the same autosave, undo, find, ⌘L and
 * clickable `- [ ]` checkboxes in the read view (⌘E). Its saves go through `update_note`, the path
 * every note edit takes, and nothing of the note is stored anywhere else. What this file adds is
 * the window's chrome, and three rules the panel never needed:
 *
 * 1. **Saves are one at a time**: a debounce, a blur and a close can each ask for one, and the
 *    last asked must be the last written. Every note command from this window goes through the
 *    notes family's queue (`clipboard/notesIpc.ts`, `inTurn.ts`), and every sticky command
 *    through the stickies' (`stickiesIpc.ts`).
 * 2. **Leaving saves.** The window losing the keyboard writes what is pending, so a quit from the
 *    menu bar a moment after typing keeps the words; ⌘Q here and every close save first and go
 *    only when the save has answered.
 * 3. **A copy from a sticky is not a clip.** The note is already in Dibs; ⌘C and ⌘X here put the
 *    text on the pasteboard as Dibs's own write (`copy_text`), which capture skips — so a
 *    reminder copied out of its sticky does not land in the history a second time.
 *
 * ## Keys
 *
 * The editor's keys are the editor's. The header's buttons are buttons. ⌘W closes (un-sticks —
 * the note stays in Notes) and ⌘Q quits, both after the save. ⎋ and ⌘↵, which leave the editor in
 * the panel, here only put the keyboard down: a sticky stays on screen, which is its point.
 * Deleting the note (⌘⌫ in the editor) asks first, because a note's delete cannot be undone.
 *
 * ## A note changed from somewhere else
 *
 * The hub never opens a stickied note in a second editor (`hubHooks.ts`), but Ask's "append to a
 * note" writes one directly, and another Mac's edit arrives through sync. So when the window comes
 * back to the front the note is read again, and if it changed and nothing has been touched here
 * since, the editor reopens on the new text — the text a keystroke here would otherwise have
 * written over. A synced change says so at once (`NOTE_CHANGED`), and a synced delete closes the
 * sticky as a delete here does (`stickies::commands::notes_synced`). And every save is over the
 * copy the editor started from (`update_note`'s compare-and-set): one that another writer
 * overtook is refused and said on the editor, never written over the other's words.
 */
import { useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react';
import type { Note } from '@dibs/api';
import { onEvent } from '../../ipc/client';
import { DestructiveConfirmButton } from '../../ui/DestructiveConfirmation';
import { isImeKeystroke } from '../clipboard/accelerator';
import { quitApp } from '../clipboard/appIpc';
import { copyText } from '../clipboard/clipboardIpc';
import { NoteEditor } from '../clipboard/NoteEditor';
import { deleteNote, getNote, noteTitle, setNotePinned, updateNote } from '../clipboard/notesIpc';
import '../clipboard/clipboard.css';
import './stickies.css';
import {
  CLOSE_REQUESTED,
  NOTE_CHANGED,
  INSERT,
  NOTE_GONE,
  onStickiesAnsweredLate,
  QUIT_REQUESTED,
  STICKY_COLOURS,
  UNDO_REQUESTED,
  stickyChange,
  stickyClose,
  stickyHeld,
  stickyHold,
  stickyKeepAsNew,
  stickyQuitAnswer,
  stickyUndoAnswer,
  stickyView,
  type GoneReason,
  type StickyChange,
  type StickyColour,
  type StickyLayout,
} from './stickiesIpc';

/** The colour's name, for the picker's labels. */
const COLOUR_NAMES: Readonly<Record<StickyColour, string>> = {
  yellow: 'Yellow',
  blue: 'Blue',
  green: 'Green',
  pink: 'Pink',
  purple: 'Purple',
  grey: 'Grey',
};

function message(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}

/**
 * ⌘ and `letter` and nothing else, as macOS's key equivalents read it: **by the character**, so
 * AZERTY's ⌘Z (`code: 'KeyW'`) is undo and not a close, and its ⌘A (`'KeyQ'`) is select-all and
 * not a quit; **by the position only where the layout has no Latin letters** (Russian, Greek…),
 * where the character never matches — `isUndoChord`'s rule (`clipboard/undoDelete.ts`).
 */
function isCommandLetter(event: KeyboardEvent, letter: 'w' | 'q'): boolean {
  if (!event.metaKey || event.altKey || event.ctrlKey || event.shiftKey) return false;
  if (event.key.toLowerCase() === letter) return true;
  const nonLatinLetter = /^\p{L}$/u.test(event.key) && !/^\p{Script=Latin}$/u.test(event.key);
  return nonLatinLetter && event.code === `Key${letter.toUpperCase()}`;
}

/** The note id this window is for, from its URL. */
export function stickyNoteId(search: string = window.location.search): string {
  return new URLSearchParams(search).get('note') ?? '';
}

type Loaded =
  | { readonly kind: 'loading' }
  | { readonly kind: 'ready'; readonly note: Note; readonly layout: StickyLayout }
  | { readonly kind: 'failed'; readonly message: string };

export function StickySurface({ noteId = stickyNoteId() }: { readonly noteId?: string }) {
  const [loaded, setLoaded] = useState<Loaded>({ kind: 'loading' });
  /** The note as the header names it, for what the sticky says about it. */
  const nameRef = useRef('this note');
  if (loaded.kind === 'ready') nameRef.current = noteTitle({ title: loaded.note.title, preview: loaded.note.body });
  /** Something the user has to be told, on the sticky itself (§1.1). */
  const [problem, setProblem] = useState<string | null>(null);
  const [focused, setFocused] = useState(() => (typeof document === 'undefined' ? true : document.hasFocus()));
  const [menuOpen, setMenuOpen] = useState(false);
  const [confirmingDelete, setConfirmingDelete] = useState(false);

  const flushRef = useRef<(() => Promise<string | null>) | null>(null);
  /**
   * Whether the editor holds words not yet written (`NoteEditor`'s `pendingRef`): typing the
   * autosave has not sent, a save still with Rust, a refused save on screen. Nothing reopens the
   * editor over them — not the window coming to the front, not a sync from another Mac (the
   * re-check of st040, PROBE-1).
   */
  const pendingRef = useRef<(() => boolean) | null>(null);
  const editorHolds = () => pendingRef.current?.() === true;
  /** The draft as typed (`NoteEditor`'s `draftRef`): what "Keep as a new note" keeps. */
  const draftRef = useRef<(() => { readonly title: string; readonly body: string }) | null>(null);
  /** Put text in where the caret is (`NoteEditor`'s `insertRef`): a clip pasted from the hub. */
  const insertRef = useRef<((text: string) => void) | null>(null);
  /** The note is gone and this sticky holds typing: why, until the user chooses (`GoneBar`). */
  const [gone, setGone] = useState<GoneReason | null>(null);
  const bodyRef = useRef<HTMLTextAreaElement | null>(null);
  const headerRef = useRef<HTMLDivElement | null>(null);
  /** The layout as last applied here — what the next switch is computed from. */
  const layoutRef = useRef<StickyLayout | null>(null);
  /** A close or a delete is under way: a second press must not run it twice. */
  const leavingRef = useRef(false);
  /** Whether the note was empty when this sticky loaded — which view the editor opens on. */
  const loadedEmptyRef = useRef(true);
  /** The note's `updatedAt` as this sticky last read or wrote it. */
  const knownRef = useRef('');
  /**
   * A key or an edit here since the window came to the front: a reread must not replace it. Not a
   * bare click — the click that brings a sticky forward reaches the page after its `focus`, and
   * counting it cancelled the very reread that `focus` started.
   */
  const touchedRef = useRef(false);
  /** Every edit here, counted: a reread that started before one must not replace it. */
  const editsRef = useRef(0);
  /** Bumped to reopen the editor on text that changed elsewhere. */
  const [epoch, setEpoch] = useState(0);


  /** Close this window because its note is gone: there is nothing to save. */
  const goneRef = useRef(() => {});
  goneRef.current = () => {
    if (leavingRef.current) return;
    leavingRef.current = true;
    stickyClose(noteId).catch((err: unknown) => {
      leavingRef.current = false;
      setProblem(`This note was deleted, and its sticky could not close: ${message(err)}`);
    });
  };

  useEffect(() => {
    let live = true;
    stickyView(noteId)
      .then((view) => {
        if (!live) return;
        if (view.note === null) {
          goneRef.current();
          return;
        }
        layoutRef.current = view.layout;
        loadedEmptyRef.current = view.note.body.trim() === '';
        knownRef.current = view.note.updatedAt;
        setLoaded({ kind: 'ready', note: view.note, layout: view.layout });
      })
      .catch((err: unknown) => {
        if (live) setLoaded({ kind: 'failed', message: message(err) });
      });
    return () => {
      live = false;
    };
  }, [noteId]);

  // A header switch Rust answered only after this sticky was told it may still finish
  // (`clipboard/inTurn.ts`): the window put the old layout back, so read the one Rust kept.
  useEffect(
    () =>
      onStickiesAnsweredLate(() => {
        stickyView(noteId)
          .then((view) => {
            if (view.note === null) return;
            layoutRef.current = view.layout;
            setLoaded((state) => (state.kind === 'ready' ? { ...state, layout: view.layout } : state));
          })
          .catch(() => {});
      }),
    [noteId],
  );

  /** Write what is pending, then un-stick. Refuses to go while a save is failing. */
  const closeRef = useRef(() => {});
  closeRef.current = () => {
    if (gone !== null) {
      closeGone();
      return;
    }
    if (leavingRef.current) return;
    leavingRef.current = true;
    const saving = flushRef.current?.() ?? Promise.resolve(null);
    void saving
      .then((unsaved) => {
        if (unsaved !== null) {
          leavingRef.current = false;
          setProblem(`The sticky stayed open — ${unsaved.replace(/\.$/, '')}.`);
          return;
        }
        return stickyClose(noteId);
      })
      .catch((err: unknown) => {
        leavingRef.current = false;
        setProblem(`Could not close the sticky: ${message(err)}`);
      });
  };

  // ⌘W from the menu, or a close from outside the page: Rust held it for us (`CLOSE_REQUESTED`).
  // A layout effect, so the subscription is in place before anything can ask (checklist §2).
  useLayoutEffect(() => {
    let unsubscribe: (() => void) | null = null;
    let live = true;
    // Sent to every window with the note's id; this sticky answers only its own.
    void onEvent(CLOSE_REQUESTED, (payload) => {
      if (payload === noteId) closeRef.current();
    }).then((off) => {
      if (live) unsubscribe = off;
      else off();
    });
    return () => {
      live = false;
      unsubscribe?.();
    };
  }, [noteId]);

  // Sync wrote this note on another Mac (`commands::NOTE_CHANGED`). Sent to every window with the
  // note's id; this sticky answers only its own. A layout effect, as the close's is.
  useLayoutEffect(() => {
    let unsubscribe: (() => void) | null = null;
    let live = true;
    void onEvent(NOTE_CHANGED, (payload) => {
      if (payload === noteId) syncedRef.current();
    }).then((off) => {
      if (live) unsubscribe = off;
      else off();
    });
    return () => {
      live = false;
      unsubscribe?.();
    };
  }, [noteId]);

  // This note was deleted — here, on another Mac, or by the Undo of "Make a sticky" — and the
  // user is quitting, or taking a made sticky back: the page is asked before the window goes
  // (`commands::NOTE_GONE`, `QUIT_REQUESTED`, `UNDO_REQUESTED`; the re-check of st040, #2 #3 #7).
  useLayoutEffect(() => {
    const offs: (() => void)[] = [];
    let live = true;
    const listen = (name: string, handler: (payload: unknown) => void) => {
      void onEvent(name, handler).then((off) => {
        if (live) offs.push(off);
        else off();
      });
    };
    listen(NOTE_GONE, (payload) => {
      const { noteId: id, reason } = (payload ?? {}) as { noteId?: string; reason?: GoneReason };
      if (id === noteId) noteGoneRef.current(reason ?? 'here');
    });
    listen(QUIT_REQUESTED, (payload) => {
      const { request } = (payload ?? {}) as { request?: number };
      if (typeof request === 'number') quitAskedRef.current(request);
    });
    listen(INSERT, (payload) => {
      const { noteId: id, text } = (payload ?? {}) as { noteId?: string; text?: string };
      if (id === noteId && typeof text === 'string') insertAskedRef.current(text);
    });
    listen(UNDO_REQUESTED, (payload) => {
      const { noteId: id, request } = (payload ?? {}) as { noteId?: string; request?: number };
      if (id === noteId && typeof request === 'number') undoAskedRef.current(request);
    });
    return () => {
      live = false;
      offs.forEach((off) => off());
    };
  }, [noteId]);

  /**
   * The note is gone. Holding nothing, the sticky closes; holding typing it could not write, it
   * stays and says so, with "Keep as a new note" and "Close" (`GoneBar`) — what was typed here is
   * only here now.
   */
  const noteGoneRef = useRef((_reason: GoneReason) => {});
  noteGoneRef.current = (reason) => {
    if (gone !== null) return;
    if (!editorHolds()) {
      stickyClose(noteId).catch((err: unknown) => setProblem(`Could not close the sticky: ${message(err)}`));
      return;
    }
    setGone(reason);
    // Unheld, Rust closes the window in a few seconds as it would a clean one: said, with the way
    // to keep the words (bug class 11).
    stickyHold(noteId).catch((err: unknown) =>
      setProblem(`This sticky may close by itself in a few seconds (${message(err)}) — choose Keep as a new note to keep what you typed.`),
    );
  };

  /** The user is quitting: write what is held, and answer — a refusal keeps Dibs running. */
  const quitAskedRef = useRef((_request: number) => {});
  quitAskedRef.current = (request) => {
    // Its note gone, what this sticky holds can be written nowhere: the quit waits for the user's
    // choice on the bar (`GoneBar`).
    const saving = gone !== null ? Promise.resolve(`“${nameRef.current}” was deleted, and what you typed is only in its sticky.`) : (flushRef.current?.() ?? Promise.resolve(null));
    void saving
      .then((unsaved) => {
        if (unsaved !== null) setProblem(`Dibs did not quit — ${unsaved.replace(/\.$/, '')}.`);
        return stickyQuitAnswer(noteId, request, unsaved);
      })
      .catch(() => {});
  };

  /** The hub's Undo of "Make a sticky": write what is held first; refuse when it cannot be written. */
  const undoAskedRef = useRef((_request: number) => {});
  undoAskedRef.current = (request) => {
    const saving = flushRef.current?.() ?? Promise.resolve(null);
    void saving
      .then((unsaved) => {
        const refusal = unsaved === null ? null : `“${nameRef.current}” was not taken back — ${unsaved.replace(/\.$/, '')}.`;
        return stickyUndoAnswer(request, refusal).catch((err: unknown) => {
          setProblem(message(err));
          return false;
        });
      })
      .catch(() => {});
  };

  /** A clip pasted from the hub: in where the caret is — unfolded first, so it is seen going in. */
  const insertAskedRef = useRef((_text: string) => {});
  insertAskedRef.current = (text) => {
    if (gone !== null) return;
    if (layoutRef.current?.collapsed === true) apply({ collapsed: false });
    insertRef.current?.(text);
  };

  /** "Keep as a new note": what was typed here, as a note of its own in a sticky where this one is. */
  const keepAsNew = useCallback(() => {
    const draft = draftRef.current?.();
    const layout = layoutRef.current;
    if (draft === undefined || leavingRef.current) return;
    leavingRef.current = true;
    const change =
      layout === null
        ? {}
        : { collapsed: layout.collapsed, onTop: layout.onTop, allSpaces: layout.allSpaces, colour: layout.colour, translucent: layout.translucent };
    stickyKeepAsNew(noteId, draft.title, draft.body, change).catch((err: unknown) => {
      leavingRef.current = false;
      setProblem(`Could not keep it as a new note: ${message(err)}`);
    });
  }, [noteId]);

  const closeGone = useCallback(() => {
    if (leavingRef.current) return;
    leavingRef.current = true;
    stickyClose(noteId).catch((err: unknown) => {
      leavingRef.current = false;
      setProblem(`Could not close the sticky: ${message(err)}`);
    });
  }, [noteId]);

  // The window losing the keyboard: say so to the stylesheet (see-through), and write what is
  // pending — the user is about to be somewhere else, perhaps the menu bar's Quit.
  useLayoutEffect(() => {
    const onFocus = () => {
      setFocused(true);
      touchedRef.current = false;
      rereadRef.current();
    };
    const onBlur = () => {
      setFocused(false);
      void flushRef.current?.();
    };
    window.addEventListener('focus', onFocus);
    window.addEventListener('blur', onBlur);
    return () => {
      window.removeEventListener('focus', onFocus);
      window.removeEventListener('blur', onBlur);
    };
  }, []);

  /** The window is back in front: read the note again, and reopen the editor if it changed. */
  const rereadRef = useRef(() => {});
  rereadRef.current = () => {
    if (knownRef.current === '' || leavingRef.current) return;
    getNote(noteId)
      .then((fresh) => {
        if (fresh === null) {
          noteGoneRef.current('here');
          return;
        }
        if (fresh.updatedAt === knownRef.current || touchedRef.current || editorHolds()) return;
        knownRef.current = fresh.updatedAt;
        setLoaded((state) => (state.kind === 'ready' ? { ...state, note: fresh } : state));
        setEpoch((n) => n + 1);
      })
      // Not worth a banner: the sticky goes on showing what it showed, and its next save says
      // whether the note is still there.
      .catch(() => {});
  };

  /**
   * Another Mac changed this note (sync). A sticky sits on screen for days, so this is how it
   * keeps up: write what is pending first — over the copy it started from, so typing here that
   * the other Mac's edit overtook is refused and said on the editor, never written over it — then
   * read the note again and show it, unless something was typed meanwhile.
   */
  const syncedRef = useRef(() => {});
  syncedRef.current = () => {
    if (knownRef.current === '' || leavingRef.current) return;
    const edits = editsRef.current;
    const saving = flushRef.current?.() ?? Promise.resolve(null);
    void saving
      .then((unsaved) => {
        // Not written — a race the editor is showing, or a failed save it has said: nothing here
        // may replace that typing.
        if (unsaved !== null) return;
        return getNote(noteId).then((fresh) => {
          if (fresh === null) {
            noteGoneRef.current('elsewhere');
            return;
          }
          if (editsRef.current !== edits || editorHolds()) return;
          if (fresh.updatedAt === knownRef.current) {
            // The same words: only the pin can have moved.
            setLoaded((state) =>
              state.kind === 'ready' && state.note.pinned !== fresh.pinned ? { ...state, note: { ...state.note, pinned: fresh.pinned } } : state,
            );
            return;
          }
          knownRef.current = fresh.updatedAt;
          setLoaded((state) => (state.kind === 'ready' ? { ...state, note: fresh } : state));
          setEpoch((n) => n + 1);
        });
      })
      // As the focus reread: the sticky goes on showing what it showed, and its next save says
      // whether the note is still there.
      .catch(() => {});
  };

  /** ⌘Q: save, then quit — the hub's order, from here. */
  const quitRef = useRef(() => {});
  quitRef.current = () => {
    const saving = flushRef.current?.() ?? Promise.resolve(null);
    void saving
      .then((unsaved) => {
        if (unsaved !== null) {
          setProblem(`Dibs did not quit — ${unsaved.replace(/\.$/, '')}.`);
          return;
        }
        return quitApp();
      })
      .catch((err: unknown) => setProblem(`Could not quit: ${message(err)}`));
  };

  // ⌘W and ⌘Q, wherever the keyboard is in the window. On `document`, bound in a layout effect and
  // reading the handlers through refs, so a keystroke never meets an older render's (checklist §2).
  useLayoutEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (isImeKeystroke(event)) return;
      if (isCommandLetter(event, 'w')) {
        event.preventDefault();
        closeRef.current();
      } else if (isCommandLetter(event, 'q')) {
        event.preventDefault();
        quitRef.current();
      }
    };
    document.addEventListener('keydown', onKeyDown);
    return () => document.removeEventListener('keydown', onKeyDown);
  }, []);

  /** Apply a header switch here at once, then in Rust; Rust's answer is what stays. */
  const apply = useCallback(
    (next: StickyChange) => {
      const before = layoutRef.current;
      if (before === null) return;
      const optimistic = { ...before, ...next };
      layoutRef.current = optimistic;
      setLoaded((state) => (state.kind === 'ready' ? { ...state, layout: optimistic } : state));
      stickyChange(noteId, next)
        .then((changed) => {
          layoutRef.current = changed.layout;
          setLoaded((state) => (state.kind === 'ready' ? { ...state, layout: changed.layout } : state));
          if (changed.warning !== null) setProblem(changed.warning);
        })
        .catch((err: unknown) => {
          // Back to what Rust last said, and say why: a switch that silently flipped back would
          // read as a broken button.
          layoutRef.current = before;
          setLoaded((state) => (state.kind === 'ready' ? { ...state, layout: before } : state));
          setProblem(`That did not change: ${message(err)}`);
        });
    },
    [noteId],
  );

  const toggleCollapsed = useCallback(() => {
    const layout = layoutRef.current;
    if (layout === null) return;
    if (!layout.collapsed) {
      // Folding hides the editor; a caret left in it would type into text nobody can see.
      void flushRef.current?.();
      headerRef.current?.focus();
    }
    apply({ collapsed: !layout.collapsed });
  }, [apply]);

  /** A double-click on the header's own surface folds it — Apple's Stickies' gesture. */
  const onHeaderMouseUp = useCallback(
    (event: React.MouseEvent<HTMLDivElement>) => {
      // On mouse-up, as Tauri's drag region detects its own double-click on macOS: the first
      // press of the pair starts a window drag, which swallows that press's `dblclick`.
      if (event.button !== 0 || event.detail !== 2) return;
      const target = event.target as HTMLElement;
      if (target.closest('button, input, [role="menu"]') !== null) return;
      toggleCollapsed();
    },
    [toggleCollapsed],
  );

  /** The chevron: one click is one fold. The second click of a double-click is not a second. */
  const onChevron = useCallback(
    (event: React.MouseEvent<HTMLButtonElement>) => {
      if (event.detail > 1) return;
      toggleCollapsed();
    },
    [toggleCollapsed],
  );

  const onSave = useCallback(
    (id: string, title: string, body: string, base: string) =>
      // Over the editor's own copy only: a change from the notes view, Ask or another Mac since
      // is refused, and the editor says so (`NoteEditor`'s conflict bar).
      updateNote(id, title, body, base).then((saved) => {
        if (saved === null) {
          // Deleted from under this sticky by a route that did not say so: what was being saved
          // is only here now, so the sticky stays and offers to keep it (`GoneBar`).
          noteGoneRef.current('here');
          return null;
        }
        knownRef.current = saved.updatedAt;
        setLoaded((state) => (state.kind === 'ready' && state.note.id === saved.id ? { ...state, note: saved } : state));
        return saved;
      }),
    [],
  );

  /**
   * The copy the editor now stands on — a save of its own, or the other change "Use the other"
   * took. What a reread compares with: left behind, the editor's own copy read as a change from
   * somewhere else, and reopened the editor over it, losing ⌘Z (the re-check, PROBE-2).
   */
  const onCopyChanged = useCallback((current: Note) => {
    knownRef.current = current.updatedAt;
    setLoaded((state) => (state.kind === 'ready' && state.note.id === current.id ? { ...state, note: current } : state));
  }, []);

  /** The editor holds words it could not write, or no longer does: Rust is told (a quit asks). */
  const onHeld = useCallback(
    (reason: string | null) => {
      stickyHeld(noteId, reason !== null).catch(() => {});
    },
    [noteId],
  );

  const onTogglePin = useCallback((id: string, pinned: boolean) => {
    setNotePinned(id, pinned)
      .then((updated) => {
        if (updated !== null) setLoaded((state) => (state.kind === 'ready' ? { ...state, note: updated } : state));
      })
      .catch((err: unknown) => setProblem(`Could not pin this note: ${message(err)}`));
  }, []);

  /** ⎋ and ⌘↵ in the editor: done typing. The sticky stays; the keyboard goes to the header. */
  const onEditorClose = useCallback(() => {
    void flushRef.current?.();
    headerRef.current?.focus();
  }, []);

  const confirmDelete = useCallback(() => {
    if (leavingRef.current) return;
    leavingRef.current = true;
    // The window closes when Rust deletes the note (`stickies::commands::note_deleted`).
    deleteNote(noteId).catch((err: unknown) => {
      leavingRef.current = false;
      setConfirmingDelete(false);
      setProblem(`Could not delete “${nameRef.current}”: ${message(err)}`);
    });
  }, [noteId]);

  /**
   * ⌘C and ⌘X: the selection, as Dibs's own write — never recorded as a clip (see the header).
   * The cut's deletion goes through the field's own input event, so the editor's undo has it.
   */
  const onCopyOrCut = useCallback((event: React.ClipboardEvent<HTMLDivElement>) => {
    const active = document.activeElement;
    const field = active instanceof HTMLTextAreaElement || active instanceof HTMLInputElement ? active : null;
    let text = '';
    if (field !== null) {
      const start = field.selectionStart ?? 0;
      const end = field.selectionEnd ?? 0;
      text = field.value.slice(start, end);
    } else {
      text = window.getSelection()?.toString() ?? '';
    }
    if (text === '') return;
    event.preventDefault();
    copyText(text).catch((err: unknown) => setProblem(`Could not copy: ${message(err)}`));
    if (event.type === 'cut' && field !== null && !field.readOnly) {
      field.setRangeText('', field.selectionStart ?? 0, field.selectionEnd ?? 0, 'end');
      field.dispatchEvent(new Event('input', { bubbles: true }));
    }
  }, []);

  if (loaded.kind === 'loading') {
    return <div className="stk-root stk-loading" data-colour="yellow" />;
  }
  if (loaded.kind === 'failed') {
    return (
      <div className="stk-root" data-colour="yellow">
        <div className="stk-header" data-tauri-drag-region>
          <span className="stk-title" data-tauri-drag-region>
            Sticky
          </span>
          <button type="button" className="stk-btn" aria-label="Close" title="Close" onClick={() => closeRef.current()}>
            ×
          </button>
        </div>
        <p className="stk-problem" role="alert">
          Could not open this sticky: {loaded.message}
        </p>
      </div>
    );
  }

  const { note, layout } = loaded;
  const title = noteTitle({ title: note.title, preview: note.body });
  // A reminder is read more than written: one with text opens on the read view, where each
  // `- [ ]` is a box to tick; an empty one opens ready to type. Decided once, when it loads.
  const initialView = loadedEmptyRef.current ? 'write' : 'read';

  return (
    <div
      className="stk-root"
      data-colour={layout.colour}
      data-collapsed={layout.collapsed || undefined}
      data-seethrough={(layout.translucent && !focused) || undefined}
      onCopy={onCopyOrCut}
      onCut={onCopyOrCut}
      // An edit: typing, a cut, and a task ticked in the read view, each a `change`.
      onChangeCapture={() => {
        touchedRef.current = true;
        editsRef.current += 1;
      }}
      onKeyDownCapture={() => {
        touchedRef.current = true;
      }}
    >
      <div
        ref={headerRef}
        className="stk-header"
        data-tauri-drag-region
        tabIndex={-1}
        onMouseUp={onHeaderMouseUp}
        aria-label={`Sticky: ${title}`}
      >
        <span className="stk-title" data-tauri-drag-region title={title}>
          {title}
        </span>
        <button
          type="button"
          className="stk-btn"
          data-on={layout.onTop || undefined}
          aria-pressed={layout.onTop}
          aria-label="Keep on top"
          title={layout.onTop ? 'On top of other windows — click to let them cover it' : 'Keep on top of other windows'}
          onClick={() => apply({ onTop: !layout.onTop })}
        >
          ⇡
        </button>
        <button
          type="button"
          className="stk-btn"
          aria-haspopup="menu"
          aria-expanded={menuOpen}
          aria-label="Sticky options"
          title="Colour, Spaces, see-through"
          onClick={() => setMenuOpen((open) => !open)}
        >
          ⋯
        </button>
        <button
          type="button"
          className="stk-btn"
          aria-label={layout.collapsed ? 'Unfold' : 'Fold to the title'}
          title={layout.collapsed ? 'Unfold (or double-click the header)' : 'Fold to the title (or double-click the header)'}
          onClick={onChevron}
        >
          {layout.collapsed ? '▸' : '▾'}
        </button>
        <button
          type="button"
          className="stk-btn"
          aria-label="Close sticky"
          title="Close (⌘W) — the note stays in Notes"
          onClick={() => closeRef.current()}
        >
          ×
        </button>
      </div>

      {menuOpen && (
        <StickyMenu
          layout={layout}
          onChange={(next) => apply(next)}
          onClose={() => setMenuOpen(false)}
        />
      )}

      {problem !== null && (
        <div className="stk-problem" role="alert">
          <span>{problem}</span>
          <button type="button" className="stk-btn" aria-label="Dismiss" onClick={() => setProblem(null)}>
            ×
          </button>
        </div>
      )}

      {gone !== null && <GoneBar name={title} reason={gone} onKeep={keepAsNew} onClose={closeGone} />}

      {confirmingDelete && (
        <DeleteConfirm onCancel={() => setConfirmingDelete(false)} onDelete={confirmDelete} />
      )}

      {/* Mounted while folded, and hidden: folding must not lose the undo history or a pending
          save, and unfolding must not re-read the note. */}
      <div className="stk-body" hidden={layout.collapsed}>
        <NoteEditor
          key={`${note.id}:${epoch}`}
          note={note}
          bodyRef={bodyRef}
          flushRef={flushRef}
          onSave={onSave}
          onClose={onEditorClose}
          onDelete={() => setConfirmingDelete(true)}
          onTogglePin={onTogglePin}
          onError={setProblem}
          initialView={initialView}
          deleteAsksFirst
          pendingRef={pendingRef}
          onCopyChanged={onCopyChanged}
          onHeld={onHeld}
          draftRef={draftRef}
          insertRef={insertRef}
        />
      </div>
    </div>
  );
}

function StickyMenu({
  layout,
  onChange,
  onClose,
}: {
  readonly layout: StickyLayout;
  readonly onChange: (change: StickyChange) => void;
  readonly onClose: () => void;
}) {
  const ref = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    ref.current?.querySelector<HTMLElement>('[data-current]')?.focus();
  }, []);
  return (
    <div
      ref={ref}
      className="stk-menu"
      role="menu"
      aria-label="Sticky options"
      onKeyDown={(event) => {
        if (isImeKeystroke(event.nativeEvent)) return;
        if (event.key === 'Escape') {
          event.preventDefault();
          event.stopPropagation();
          onClose();
        }
      }}
    >
      <div className="stk-swatches" role="group" aria-label="Colour">
        {STICKY_COLOURS.map((colour) => (
          <button
            key={colour}
            type="button"
            role="menuitemradio"
            aria-checked={layout.colour === colour}
            data-current={layout.colour === colour || undefined}
            className="stk-swatch"
            data-swatch={colour}
            aria-label={COLOUR_NAMES[colour]}
            title={COLOUR_NAMES[colour]}
            onClick={() => onChange({ colour })}
          />
        ))}
      </div>
      <label className="stk-menuitem">
        <input type="checkbox" checked={layout.onTop} onChange={() => onChange({ onTop: !layout.onTop })} />
        Keep on top of other windows
      </label>
      <label className="stk-menuitem">
        <input
          type="checkbox"
          checked={layout.allSpaces}
          onChange={() => onChange({ allSpaces: !layout.allSpaces })}
        />
        Show on every Space
      </label>
      <label className="stk-menuitem">
        <input
          type="checkbox"
          checked={layout.translucent}
          onChange={() => onChange({ translucent: !layout.translucent })}
        />
        See-through when not in use
      </label>
      <button type="button" className="stk-menudone" onClick={onClose}>
        Done
      </button>
    </div>
  );
}

/**
 * The note went while this sticky held typing it could not write: say so, and offer the two ways
 * out. Not a dialog — the typing stays on screen to read and copy.
 */
function GoneBar({
  name,
  reason,
  onKeep,
  onClose,
}: {
  readonly name: string;
  readonly reason: GoneReason;
  readonly onKeep: () => void;
  readonly onClose: () => void;
}) {
  const where = reason === 'elsewhere' ? ' on another Mac' : reason === 'undone' ? ' by Undo' : '';
  return (
    <div className="stk-problem stk-gone" role="alert">
      <span>
        “{name}” was deleted{where}. What you typed here is only in this sticky now.
      </span>
      <div className="stk-confirmrow">
        <button type="button" onClick={onKeep}>
          Keep as a new note
        </button>
        <button type="button" onClick={onClose}>
          Close
        </button>
      </div>
    </div>
  );
}

function DeleteConfirm({ onCancel, onDelete }: { readonly onCancel: () => void; readonly onDelete: () => void }) {
  const cancelRef = useRef<HTMLButtonElement>(null);
  // The safe answer has the keyboard: a stray ↵ keeps the note.
  useLayoutEffect(() => cancelRef.current?.focus(), []);
  return (
    <div
      className="stk-confirm"
      role="alertdialog"
      aria-label="Delete this note?"
      onKeyDown={(event) => {
        if (isImeKeystroke(event.nativeEvent)) return;
        if (event.key === 'Escape') {
          event.preventDefault();
          event.stopPropagation();
          onCancel();
        }
      }}
    >
      <p>Delete this note? It goes from Notes too, and this cannot be undone.</p>
      <div className="stk-confirmrow">
        <button ref={cancelRef} type="button" onClick={onCancel}>
          Keep it
        </button>
        <DestructiveConfirmButton type="button" className="stk-danger" onConfirm={onDelete}>
          Delete
        </DestructiveConfirmButton>
      </div>
    </div>
  );
}
