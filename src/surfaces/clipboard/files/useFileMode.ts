/**
 * The file rows' state and verbs, for the clipboard surface: going into folders and back, Quick
 * Look that follows the cursor, the browsed destination of *Move to…* / *Copy to…*, and the
 * second step of the verbs that need one (*Paste as…*, *Rename…*, *Open with…*, and the question
 * before a cloud file is downloaded).
 *
 * The surface hands in what it owns ([`FileModeHost`]: the field, the toast, the ⌘K overlay, Ask)
 * and gets back the keys' verbs ([`FileMode.chordEnv`], for `files/fileChords.ts`), ↵ on a file
 * row ([`FileMode.activate`]), the `files:*` views a verb names ([`FileMode.reveal`]) and ⎋'s
 * layers ([`FileMode.escape`]). Rust checks every path again; this keeps none of its own rules.
 */
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import type { FileHit } from '@dibs/api';
import type { FileOpResult } from '@dibs/api/generated/FileOpResult';
import { onDibsEvent } from '../../../ipc/events';
import type { FileChordEnv } from './fileChords';
import { refreshFiles } from '../useFiles';
import * as ipc from './filesIpc';
import { browseFrom, EMPTY_HISTORY, endsInFolder, goBack, goForward, intoFolder, namesFolder, upOne, went, type History } from './navigation';

export interface FileModeHost {
  /** The field now. */
  readonly fieldText: string;
  /** Put `text` in the field, as typing it would. */
  readonly setField: (text: string) => void;
  /** The search field, for the caret ← reads. */
  readonly input: () => HTMLInputElement | null;
  readonly notify: (message: string, variant?: 'info' | 'error') => void;
  /** Hide the panel — the user has been sent to a terminal or an app. */
  readonly close: () => void;
  /** The ⌘K overlay on a file (→ on a file, ⌘K). */
  readonly openActions: (file: FileHit) => void;
  /**
   * *Ask about this* has attached `file` to the next question: the surface puts it on the field's
   * card as a chip, as ⌘↵ does (`useFieldAsk.attach`), and empties the field for the question.
   * Nothing is sent until ↵, and a file in the cloud is downloaded only then.
   */
  readonly attachToAsk: (file: FileHit) => void;
  /** ↵ outside a destination: the surface's own open, which reveals anything that would run. */
  readonly openFile: (file: FileHit) => void;
  /** The file row under the cursor, or `null` — what Quick Look follows. */
  readonly current: FileHit | null;
}

/** Where *Move to…* or *Copy to…* is going: the field browses folders until ↵ picks one. */
export interface Destination {
  readonly source: FileHit;
  readonly copy: boolean;
}

/** A verb's second step, drawn by `FileSheet`. */
export type FileSheetState =
  | { readonly kind: 'pasteAs'; readonly file: FileHit }
  | { readonly kind: 'rename'; readonly file: FileHit }
  | { readonly kind: 'openWith'; readonly file: FileHit }
  /** "It is in OneDrive, not on this Mac: download it?" — then `verb` runs on it. */
  | { readonly kind: 'download'; readonly file: FileHit; readonly verb: string };

export interface FileMode {
  readonly chordEnv: FileChordEnv;
  /** ↵ on a file row. */
  readonly activate: (file: FileHit) => void;
  /** A `files:*` view a verb named, on `file`. Whether it was one of ours. */
  readonly reveal: (view: string, file: FileHit) => boolean;
  readonly destination: Destination | null;
  readonly cancelDestination: () => void;
  readonly sheet: FileSheetState | null;
  readonly closeSheet: () => void;
  /** What Quick Look is showing, or `null`. */
  readonly quickLooking: string | null;
  /** ⎋, before the field's own layers: Quick Look first, then a destination. Whether it took it. */
  readonly escape: () => boolean;
  /** A `files_op` answer, said: its message as a toast, and the panel away if it asks. */
  readonly settle: (result: FileOpResult) => void;
  /** A download the user said yes to has run `verb` on `file` (Quick Look is then showing it). */
  readonly downloaded: (verb: string, file: FileHit) => void;
  /** Put `text` in the field as a navigation (a rename's new path), remembered for ⌘[. */
  readonly navigate: (text: string) => void;
}

/** Whether a Quick Look answer is the download sheet's view: showing it would download it. */
function asksToDownload(result: FileOpResult): boolean {
  return result.kind === 'action' && result.result.type === 'reveal' && ipc.downloadVerb(result.result.view) === 'files.quickLook';
}

export function useFileMode(host: FileModeHost): FileMode {
  const hostRef = useRef(host);
  hostRef.current = host;
  const [history, setHistory] = useState<History>(EMPTY_HISTORY);
  const historyRef = useRef(history);
  historyRef.current = history;
  const [destination, setDestination] = useState<Destination | null>(null);
  const [sheet, setSheet] = useState<FileSheetState | null>(null);
  const [quickLooking, setQuickLooking] = useState<string | null>(null);
  /**
   * Quick Look's requests, one after another: each waits for the last, so the panel shows the row
   * the cursor reached last and never an older one that arrived late. `lookSeq` names the newest,
   * so a failure of an older one clears nothing.
   */
  const lookChain = useRef<Promise<unknown>>(Promise.resolve());
  const lookSeq = useRef(0);
  const lookingRef = useRef(quickLooking);
  lookingRef.current = quickLooking;

  const failed = useCallback((what: string) => (err: unknown) => {
    hostRef.current.notify(`${what}: ${err instanceof Error ? err.message : String(err)}`, 'error');
  }, []);

  const settle = useCallback((result: FileOpResult) => {
    if (result.kind === 'done') {
      if (result.message) hostRef.current.notify(result.message);
      if (result.close) hostRef.current.close();
    }
  }, []);

  /** Go to `to` in the field, remembering where it was for ⌘[. */
  const navigate = useCallback((to: string) => {
    const from = hostRef.current.fieldText;
    if (to === from) return;
    setHistory(went(historyRef.current, from));
    hostRef.current.setField(to);
  }, []);

  const into = useCallback(
    (file: FileHit) => {
      navigate(intoFolder(file));
      ipc.visit(file.path).catch(() => {});
    },
    [navigate],
  );

  const up = useCallback((): boolean => {
    const above = upOne(hostRef.current.fieldText);
    if (above === null) return false;
    navigate(above);
    return true;
  }, [navigate]);

  const caretAtEnd = useCallback((): boolean => {
    const field = hostRef.current.fieldText;
    const input = hostRef.current.input();
    return input === null || (input.selectionStart === field.length && input.selectionEnd === field.length);
  }, []);

  const leftGoesUp = useCallback((): boolean => caretAtEnd() && endsInFolder(hostRef.current.fieldText), [caretAtEnd]);

  const back = useCallback(() => {
    const moved = goBack(historyRef.current, hostRef.current.fieldText);
    if (moved === null) return;
    setHistory(moved.history);
    hostRef.current.setField(moved.to);
  }, []);

  const forward = useCallback(() => {
    const moved = goForward(historyRef.current, hostRef.current.fieldText);
    if (moved === null) return;
    setHistory(moved.history);
    hostRef.current.setField(moved.to);
  }, []);

  /**
   * Send a Quick Look request after every one before it. `needsDownload` is what follows when Rust
   * answers that showing it would download it — a package in the cloud, which its row cannot say
   * (`files_op`'s Quick Look answers with ⌘K's download sheet).
   */
  const look = useCallback((path: string | null, needsDownload?: () => void) => {
    lookSeq.current += 1;
    const seq = lookSeq.current;
    lookChain.current = lookChain.current
      .catch(() => {})
      .then(() => (path === null ? ipc.quickLookClose() : ipc.quickLook(path)))
      .then((result) => {
        if (seq !== lookSeq.current || path === null || !asksToDownload(result)) return;
        setQuickLooking(null);
        needsDownload?.();
      })
      .catch((err: unknown) => {
        if (seq !== lookSeq.current || path === null) return;
        setQuickLooking(null);
        hostRef.current.notify(`Could not Quick Look that: ${err instanceof Error ? err.message : String(err)}`, 'error');
      });
  }, []);

  const closeQuickLook = useCallback(() => {
    if (lookingRef.current === null) return;
    setQuickLooking(null);
    look(null);
  }, [look]);

  const quickLook = useCallback(
    (file: FileHit) => {
      // ⌘Y again on the same row puts it away, as space does in Finder.
      if (lookingRef.current === file.path) {
        closeQuickLook();
        return;
      }
      const download = () => setSheet({ kind: 'download', file, verb: 'files.quickLook' });
      if (file.dataless) {
        download();
        return;
      }
      setQuickLooking(file.path);
      look(file.path, download);
    },
    [closeQuickLook, look],
  );

  // Quick Look follows the cursor: ↑ ↓ show the next file, and a row that is not one puts it away.
  const currentPath = host.current?.path ?? null;
  useEffect(() => {
    if (lookingRef.current === null) return;
    const file = hostRef.current.current;
    if (file === null) {
      closeQuickLook();
      return;
    }
    if (file.path === lookingRef.current || file.dataless) return;
    setQuickLooking(file.path);
    // Following the cursor, a row that would need a download is not shown, as a placeholder
    // file's is not: Quick Look is put away rather than left on the row before.
    look(file.path, () => look(null));
  }, [closeQuickLook, currentPath, look]);

  // A hidden panel leaves nothing of the file mode behind it.
  useEffect(() => {
    let disposed = false;
    let off: (() => void) | null = null;
    void onDibsEvent('surface:hidden', (payload) => {
      if (payload.surface !== 'clipboard') return;
      closeQuickLook();
      setDestination(null);
      setSheet(null);
      setHistory(EMPTY_HISTORY);
    }).then((unsubscribe) => {
      if (disposed) unsubscribe();
      else off = unsubscribe;
    });
    return () => {
      disposed = true;
      off?.();
    };
  }, [closeQuickLook]);

  const terminalHere = useCallback(
    (file: FileHit) => {
      ipc.terminal(file.path).then(settle).catch(failed('Could not open a terminal there'));
    },
    [failed, settle],
  );

  const pasteAs = useCallback((file: FileHit) => setSheet({ kind: 'pasteAs', file }), []);

  const chordEnv = useMemo<FileChordEnv>(
    () => ({
      into,
      actions: (file) => hostRef.current.openActions(file),
      up,
      leftGoesUp,
      caretAtEnd,
      back,
      forward,
      quickLook,
      terminal: terminalHere,
      pasteAs,
    }),
    [back, caretAtEnd, forward, into, leftGoesUp, pasteAs, quickLook, terminalHere, up],
  );

  const cancelDestination = useCallback(() => setDestination(null), []);

  const activate = useCallback(
    (file: FileHit) => {
      const going = destination;
      if (going === null) {
        hostRef.current.openFile(file);
        return;
      }
      // The field naming a folder that is there (`~/Documents/`) is the folder: ↵ puts it there,
      // whatever row is under the cursor. One that names none — still being guessed at,
      // `~/s/di/` — goes into the folder row under the cursor, so that goes too; with none,
      // Rust says what is wrong. Rust decides, reading the text as the field does
      // (`commands::destination`). A field that is no folder path: the folder row, or the folder
      // a file row is in.
      const field = hostRef.current.fieldText;
      const folderRow = file.isDir && !file.reveals ? file.path : null;
      const [into, row] = namesFolder(field)
        ? [field, folderRow]
        : [folderRow ?? (file.path.slice(0, file.path.lastIndexOf('/')) || '/'), null];
      ipc
        .transfer(going.source.path, into, going.copy, row)
        .then((result) => {
          setDestination(null);
          settle(result);
          refreshFiles();
        })
        .catch(failed(going.copy ? 'Could not copy it there' : 'Could not move it there'));
    },
    [destination, failed, settle],
  );

  const reveal = useCallback(
    (view: string, file: FileHit): boolean => {
      if (!ipc.isFileView(view)) return false;
      const verb = ipc.downloadVerb(view);
      if (verb !== null) {
        setSheet({ kind: 'download', file, verb });
        return true;
      }
      switch (view) {
        case 'files:ask':
          hostRef.current.attachToAsk(file);
          return true;
        case 'files:pasteAs':
          setSheet({ kind: 'pasteAs', file });
          return true;
        case 'files:rename':
          setSheet({ kind: 'rename', file });
          return true;
        case 'files:openWith':
          setSheet({ kind: 'openWith', file });
          return true;
        case 'files:moveTo':
        case 'files:copyTo':
          setDestination({ source: file, copy: view === 'files:copyTo' });
          navigate(browseFrom(file));
          return true;
        default:
          return false;
      }
    },
    [navigate],
  );

  const escape = useCallback((): boolean => {
    if (lookingRef.current !== null) {
      closeQuickLook();
      return true;
    }
    if (destination !== null) {
      setDestination(null);
      hostRef.current.notify(destination.copy ? 'Not copied.' : 'Not moved.');
      return true;
    }
    return false;
  }, [closeQuickLook, destination]);

  const closeSheet = useCallback(() => setSheet(null), []);

  const downloaded = useCallback((verb: string, file: FileHit) => {
    if (verb === 'files.quickLook') setQuickLooking(file.path);
  }, []);

  // One object while nothing in it changes, so a sheet's effects that read it do not re-run on
  // every render of the panel (a list fetched again, focus pulled back to the top).
  return useMemo(
    () => ({
      chordEnv,
      activate,
      reveal,
      destination,
      cancelDestination,
      sheet,
      closeSheet,
      quickLooking,
      escape,
      settle,
      downloaded,
      navigate,
    }),
    [activate, cancelDestination, chordEnv, closeSheet, destination, downloaded, escape, navigate, quickLooking, reveal, settle, sheet],
  );
}
