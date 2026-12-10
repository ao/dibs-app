/**
 * Snippets in the field (design §4): the `;` chip's rows, the keys on them, and the two sheets — the
 * editor and the questions a snippet asks before it is pasted.
 *
 * | Key on a snippet | Does |
 * |---|---|
 * | ↵ | pastes it — asking its questions first, unless `;name text` answered the only one |
 * | ⌘C | copies it, filled in |
 * | → or ⌘E | edits it |
 * | ⌥R | edits it, on its name |
 * | ⌥S | hides it, or shows it |
 * | ⌥⌫ | deletes it — ⌘Z in `;` brings it back; a hidden one is erased, after asking |
 * | ⇥ | completes its name, and a space for the text — keeping the text already typed after it |
 *
 * While the field holds `name text`, ⌥⌫ and → are the field's — the word before the caret, the
 * caret right — not the snippet's (bug hunt 040 #3).
 *
 * **⌘Z** is the field's own undo while the field holds text typed since the last delete, as in
 * All (`undoDelete.undoRoute`); otherwise it puts back the deleted snippets the window still holds,
 * newest first — those of an earlier opening too, for as long as `clipboard.keepDeletedForDays`
 * keeps them, as its tooltip promises (final hunt 040 #5) — and with none left it is the panel's
 * ⌘Z, which puts back the clip deleted last.
 *
 * Rust fills a snippet in and pastes it (`snippets/commands.rs`); this sends the snippet's id and
 * the answers, never the text.
 */
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { onDibsEvent } from '../../../ipc/events';
import { deletedItems } from '../clipboardIpc';
import { refusedPasteBack } from '../pasteRefusal';
import { isUndoChord, undoRoute } from '../undoDelete';
import { isAskChord } from '../useFieldAsk';
import { isCompleteNameKey } from '../keymap/levelKeys';
import type { Row, Section } from '../rows';
import { EraseSnippet } from './EraseSnippet';
import { readSnippetQuery } from './route';
import type { SnippetChordEnv } from './snippetChords';
import { SnippetEditor } from './SnippetEditor';
import { SnippetInputs } from './SnippetInputs';
import { snippetSections, type SnippetRowItem } from './sections';
import {
  copySnippet,
  deleteSnippet,
  listSnippets,
  onSnippetsAnsweredLate,
  pasteSnippet,
  setSnippetSecret,
  snippetError,
  snippetFromClip,
  undoDeleteSnippet,
  type SnippetAnswer,
  type SnippetSummary,
} from './snippetsIpc';

/** The view "New snippet from clip…" names (`snippets/verbs.rs`). */
export const SNIPPET_FROM_CLIP_VIEW = 'snippets:new-from-clip';

export interface SnippetsHost {
  /** The `;` chip is on. */
  readonly active: boolean;
  /** The field's text, inside the chip. */
  readonly query: string;
  readonly notify: (message: string, variant?: 'info' | 'error') => void;
  /** Put text in the field, as if typed — ⇥'s completion. */
  readonly setField: (text: string) => void;
  /** Leave the chip and search everything for `text` — `;` and all. */
  readonly searchEverything: (text: string) => void;
  /** Turn the `;` chip on — for an editor opened from a clip's verb. */
  readonly enterSnippets: () => void;
}

type Sheet =
  | { readonly kind: 'editor'; readonly id: string | null; readonly name: string; readonly focus: 'name' | 'body' }
  | { readonly kind: 'inputs'; readonly summary: SnippetSummary; readonly first: string | null }
  | { readonly kind: 'erase'; readonly summary: SnippetSummary };

/** The answers a row can give without asking: the text after `;name` for its only question. */
export function answersFromRow(summary: SnippetSummary, input: string | null): SnippetAnswer[] | null {
  if (summary.inputs.length === 0) return [];
  if (summary.inputs.length === 1 && input !== null && input !== '') return [{ label: summary.inputs[0]!.label, value: input }];
  return null;
}

/** What follows the field's name, as typed: `;greet  Sam ` gives ` Sam ` — `readSnippetQuery`'s
 * `rest` before it is trimmed, so ⇥ keeps the answer exactly. */
function rawRest(text: string): string {
  const typed = text.trimStart();
  const at = typed.search(/\s/u);
  return at < 0 ? '' : typed.slice(at + 1);
}

export function useSnippets(host: SnippetsHost) {
  const { active, query, notify, setField, searchEverything, enterSnippets } = host;
  const [snippets, setSnippets] = useState<readonly SnippetSummary[]>([]);
  const [sheet, setSheet] = useState<Sheet | null>(null);
  /**
   * The deleted snippets the window holds: what ⌘Z in `;` may bring back (final hunt 040 #5).
   * Rust's count (`deleted_items`), read at mount, on every show, after a Clear or an erase and as
   * Settings closes, and moved at once by this hook's own deletes and ⌘Zs.
   */
  const heldSnippets = useRef(0);
  /** Bumped by every move of `heldSnippets` here: a read asked before one is older than it, and dropped. */
  const heldMoves = useRef(0);
  /** A delete is newer than the last edit to the field, so ⌘Z is the delete's (`undoRoute`). */
  const deletedSinceTyping = useRef(false);
  const activeRef = useRef(active);
  activeRef.current = active;

  const reload = useCallback(() => {
    listSnippets()
      .then(setSnippets)
      .catch(() => setSnippets([]));
  }, []);

  /** Read how many deleted snippets the window holds (`heldSnippets`). A failed read keeps the count. */
  const refreshHeld = useCallback(() => {
    const asked = heldMoves.current;
    deletedItems()
      .then((held) => {
        if (asked === heldMoves.current) heldSnippets.current = held.snippets ?? 0;
      })
      .catch(() => {});
  }, []);

  useEffect(() => {
    if (active) reload();
  }, [active, reload]);

  useEffect(() => {
    refreshHeld();
    const offs: (() => void)[] = [];
    let live = true;
    const keep = (p: Promise<() => void>) =>
      void p.then((stop) => {
        if (live) offs.push(stop);
        else stop();
      });
    // A fresh panel on every reopen: no sheet. The deleted snippets stay within ⌘Z's reach for as
    // long as the window holds them (`heldSnippets`).
    keep(
      onDibsEvent('surface:hidden', () => {
        setSheet(null);
        deletedSinceTyping.current = false;
      }),
    );
    keep(onDibsEvent('surface:shown', () => refreshHeld()));
    // Erase everything takes the snippets (owner ruling 3) and the window (final hunt 040 #7): the
    // list on screen is read again, and so is what ⌘Z reaches.
    keep(
      onDibsEvent('history:cleared', () => {
        if (activeRef.current) reload();
        refreshHeld();
      }),
    );
    // A snippet command Rust answered only after its caller was told it may still finish
    // (`inTurn.ts`): its answer went to nobody, so what it changed is read again.
    offs.push(
      onSnippetsAnsweredLate(() => {
        if (activeRef.current) reload();
        refreshHeld();
      }),
    );
    return () => {
      live = false;
      for (const off of offs) off();
    };
  }, [refreshHeld, reload]);

  const sections = useMemo((): readonly Section[] => (active ? snippetSections(snippets, query) : []), [active, query, snippets]);

  const paste = useCallback(
    (summary: SnippetSummary, answers: readonly SnippetAnswer[]) => {
      pasteSnippet(summary.id, answers)
        .then(() => {
          setSheet(null);
          reload();
        })
        .catch((err: unknown) => {
          // Copied, and the ⌘V refused — no Accessibility grant, a layout with no `v`: the text is
          // on the clipboard, Rust counted it as used, and the user's ⌘V is all that is left. Said
          // as a clip's paste says it, not as a red failure over a copy that happened (#10).
          const refused = refusedPasteBack(err);
          if (refused !== null) {
            setSheet(null);
            reload();
            notify(refused.message, refused.variant);
            return;
          }
          notify(snippetError(err), 'error');
        });
    },
    [notify, reload],
  );

  const edit = useCallback((id: string | null, name: string, focus: 'name' | 'body' = 'body') => {
    setSheet({ kind: 'editor', id, name, focus });
  }, []);

  /** ↵ on a snippet row. */
  const activate = useCallback(
    (row: SnippetRowItem) => {
      const data = row.snippet;
      switch (data.kind) {
        case 'snippet': {
          const { summary, input } = data.match;
          if (summary.blocked) {
            notify(`Fix ;${summary.name} first — it has a placeholder that cannot be filled in`, 'error');
            edit(summary.id, summary.name);
            return;
          }
          const answers = answersFromRow(summary, input);
          if (answers !== null) paste(summary, answers);
          else setSheet({ kind: 'inputs', summary, first: input });
          return;
        }
        case 'new':
          edit(null, data.name, data.name === '' ? 'name' : 'body');
          return;
        case 'none':
          searchEverything(`;${data.text}`);
          return;
      }
    },
    [edit, notify, paste, searchEverything],
  );

  /**
   * A keystroke every row of the chip shares — `true` when it was the chip's and has been answered:
   * ⌘↵ (which asks nothing here), ⌘Z, and ⇥ on a snippet (its name, and a space for the text). A
   * row's own keys are the table's (`snippets/snippetChords.ts`).
   */
  const onKeyDown = useCallback(
    (event: KeyboardEvent, row: Row | undefined): boolean => {
      if (!active) return false;
      const take = () => {
        event.preventDefault();
        return true;
      };
      // ⌘↵ asks from every other row of the field. Here the text is a snippet's name and the answer
      // to its question — which is never stored, synced or logged (design §4.5), so never sent to a
      // provider either: ⌘↵ does nothing on a snippet row (§4.3), and says what ↵ does.
      if (isAskChord(event)) {
        notify('⌘↵ does not ask from Snippets — ↵ pastes the snippet');
        return take();
      }
      if (isUndoChord(event)) {
        // The field's own undo while it holds text typed since the last delete.
        if (undoRoute({ fieldHasText: query !== '', deletedSinceTyping: deletedSinceTyping.current }) !== 'restore') return false;
        // With no deleted snippet in the window, ⌘Z is the panel's: the clip deleted last.
        if (heldSnippets.current === 0) return false;
        heldSnippets.current -= 1;
        heldMoves.current += 1;
        undoDeleteSnippet()
          .then((back) => {
            reload();
            notify(`;${back.name} is back`);
          })
          .catch((err: unknown) => notify(snippetError(err), 'error'))
          .finally(refreshHeld);
        return take();
      }
      if (row?.type !== 'snippet' || row.snippet.kind !== 'snippet') return false;
      const { summary, input } = row.snippet.match;
      if (isCompleteNameKey(event)) {
        // The name completed, and what was typed after it kept: `;greet Sam` stays `;greet Sam`,
        // its answer as typed (bug hunt 040 #13).
        const { rest } = readSnippetQuery(query.trimStart());
        setField(input === null || rest === null ? `${summary.name} ` : `${summary.name} ${rawRest(query)}`);
        return take();
      }
      return false;
    },
    [active, notify, query, refreshHeld, reload, setField],
  );

  /** Delete it: into the undo window, or — hidden, and asked — erased. */
  const removeNow = useCallback(
    (summary: SnippetSummary) => {
      return deleteSnippet(summary.id)
        .then((gone) => {
          setSheet(null);
          reload();
          if (gone.undoable) {
            heldSnippets.current += 1;
            heldMoves.current += 1;
            deletedSinceTyping.current = true;
            refreshHeld();
            notify(`Deleted ;${gone.name} · ⌘Z brings it back`);
          } else {
            notify(`Erased ;${gone.name} — a hidden snippet is not kept to undo`);
          }
        })
        .catch((err: unknown) => notify(snippetError(err), 'error'));
    },
    [notify, refreshHeld, reload],
  );

  /** The field changed: ⌘Z is the field's own again until the next delete (`undoRoute`). */
  const noteTyping = useCallback(() => {
    deletedSinceTyping.current = false;
  }, []);

  /** What a snippet row's keys reach (`snippets/snippetChords.ts`, rows of `ROW_CHORDS`). */
  const chordEnv = useMemo(
    (): SnippetChordEnv => ({
      edit: ({ summary }, focus) => edit(summary.id, summary.name, focus),
      toggleSecret: ({ summary }) => {
        setSnippetSecret(summary.id, !summary.secret)
          .then((s) => {
            reload();
            notify(s.secret ? `;${s.name} is hidden — its text stays off the screen` : `;${s.name} is shown`);
          })
          .catch((err: unknown) => notify(snippetError(err), 'error'));
      },
      remove: ({ summary }) => {
        // A hidden snippet is erased at once, with no ⌘Z: one chord must not do that (#3).
        if (summary.secret) {
          setSheet({ kind: 'erase', summary });
          return;
        }
        removeNow(summary);
      },
      copy: ({ summary, input }) => {
        const answers = answersFromRow(summary, input);
        if (answers === null) {
          setSheet({ kind: 'inputs', summary, first: input });
          return;
        }
        copySnippet(summary.id, answers)
          .then(() => notify(`Copied ;${summary.name}`))
          .catch((err: unknown) => notify(snippetError(err), 'error'));
      },
    }),
    [edit, notify, reload, removeNow],
  );

  /** "New snippet from clip…": Rust makes it from the clip's whole text, and the editor opens on it. */
  const fromClip = useCallback(
    (clipId: string) => {
      snippetFromClip(clipId)
        .then((made) => {
          // A fresh `;`: All's search was about finding the clip, not about snippets (#15).
          setField('');
          enterSnippets();
          reload();
          edit(made.id, made.name, 'name');
          notify(`Made ;${made.name} from the clip — rename it here`);
        })
        .catch((err: unknown) => notify(snippetError(err), 'error'));
    },
    [edit, enterSnippets, notify, reload, setField],
  );

  const closeSheet = useCallback(() => {
    setSheet(null);
    reload();
  }, [reload]);

  const sheetElement =
    sheet === null ? null : sheet.kind === 'editor' ? (
      <SnippetEditor id={sheet.id} initialName={sheet.name} focus={sheet.focus} onClose={closeSheet} notify={notify} />
    ) : sheet.kind === 'erase' ? (
      <EraseSnippet name={sheet.summary.name} onErase={() => removeNow(sheet.summary)} onDismiss={() => setSheet(null)} />
    ) : (
      <SnippetInputs
        summary={sheet.summary}
        first={sheet.first}
        onPaste={(answers) => paste(sheet.summary, answers)}
        onCopy={(answers) =>
          copySnippet(sheet.summary.id, answers)
            .then(() => {
              setSheet(null);
              notify(`Copied ;${sheet.summary.name}`);
            })
            .catch((err: unknown) => notify(snippetError(err), 'error'))
        }
        onDismiss={() => setSheet(null)}
      />
    );

  return {
    snippets,
    sections,
    activate,
    onKeyDown,
    chordEnv,
    fromClip,
    noteTyping,
    sheetOpen: sheet !== null,
    sheet: sheetElement,
    reload,
    /** Read again how many deleted snippets ⌘Z can reach — as Settings, which can erase them, closes. */
    refreshHeld,
  };
}

export type Snippets = ReturnType<typeof useSnippets>;
