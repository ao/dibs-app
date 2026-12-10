/**
 * Settings › Storage: what the delete window holds, and "Erase N deleted items (X MB) now".
 *
 * Two jobs (`DIBS-M55`). It makes the window **visible**: a deleted clip still occupies the disk
 * until its window ends, `clipboard.maxTotalBytes` deliberately does not count it, and nothing
 * else on screen says how much that is. And it makes the window **escapable**: a user who
 * deleted something so that it would be gone — a credential, a laptop about to change hands —
 * can erase every held clip now instead of waiting out the days.
 *
 * Not a schema entry, because it is not a preference: there is nothing to store, only a count
 * to read and a verb to run. It asks first and says it cannot be undone (`AGENTS.md` §1.2), and
 * when the window is empty it draws a sentence and no button, because a button that could only
 * erase nothing is a control that silently does nothing (§1.1).
 */
import { useCallback, useEffect, useState } from 'react';
import type { DeletedItems } from '@dibs/api';
import { DestructiveConfirmButton } from '../../ui/DestructiveConfirmation';
import { invoke } from '../../ipc/client';
import { humanBytes } from './schema';

type State =
  | { readonly kind: 'loading' }
  | { readonly kind: 'ready'; readonly held: DeletedItems; readonly erased?: DeletedItems }
  | { readonly kind: 'confirming'; readonly held: DeletedItems }
  | { readonly kind: 'failed'; readonly message: string };

function deleted(n: number, one: string, many: string): string {
  return `${n.toLocaleString()} deleted ${n === 1 ? one : many}`;
}

/** Every deleted thing the window holds: clips, boards and snippets (final hunt 040 #5). */
function heldTotal(held: DeletedItems): number {
  return held.count + held.boards + held.snippets;
}

/**
 * "3 deleted items (4 KiB)" — the count and the disk, which is what the button erases — and the
 * deleted boards and snippets beside them, which it erases too: "3 deleted items (4 KiB) and 1
 * deleted board". The bytes are the clips': a board or a snippet is a row.
 */
export function heldSummary(held: DeletedItems): string {
  const parts: string[] = [];
  if (held.count > 0 || (held.boards === 0 && held.snippets === 0)) {
    parts.push(`${deleted(held.count, 'item', 'items')} (${humanBytes(held.bytes)})`);
  }
  if (held.boards > 0) parts.push(deleted(held.boards, 'board', 'boards'));
  if (held.snippets > 0) parts.push(deleted(held.snippets, 'snippet', 'snippets'));
  return parts.length === 1 ? parts[0]! : `${parts.slice(0, -1).join(', ')} and ${parts.at(-1)!}`;
}

/**
 * What ⌘Z reaches of it: the panel's ⌘Z the clips, and ⌘Z under the chip a deleted board or snippet
 * waits behind — named only where one is waiting.
 */
function undoSentence(held: DeletedItems): string {
  const chips: string[] = [];
  if (held.boards > 0) chips.push('a deleted board comes back with ⌘Z in @boards');
  if (held.snippets > 0) chips.push(chips.length > 0 ? 'and a snippet with ⌘Z in ;' : 'a deleted snippet comes back with ⌘Z in ;');
  const said = chips.join(', ');
  if (held.count === 0) return `${said.charAt(0).toUpperCase()}${said.slice(1)}.`;
  return chips.length === 0 ? '⌘Z puts back the latest delete first.' : `⌘Z puts back the latest delete first; ${said}.`;
}

export function DeletedItemsRow() {
  const [state, setState] = useState<State>({ kind: 'loading' });

  const read = useCallback((erased?: DeletedItems) => {
    invoke<DeletedItems>('deleted_items')
      .then((held) => setState({ kind: 'ready', held, ...(erased ? { erased } : {}) }))
      .catch((e: unknown) =>
        setState({ kind: 'failed', message: `Could not read the deleted items: ${String(e)}` }),
      );
  }, []);

  useEffect(() => read(), [read]);

  const erase = useCallback(() => {
    invoke<DeletedItems>('erase_deleted_items')
      .then((erased) => read(erased))
      .catch((e: unknown) =>
        setState({ kind: 'failed', message: `Could not erase the deleted items: ${String(e)}` }),
      );
  }, [read]);

  return (
    <div className="dibs-set-row" data-kind="deletedItems">
      <div className="dibs-set-labelcell">
        <span className="dibs-set-label" id="dibs-deleted-items-label">
          Deleted items
        </span>
      </div>
      <div className="dibs-set-controlcell">
        {state.kind === 'ready' && heldTotal(state.held) > 0 && (
          <button
            type="button"
            className="dibs-set-erase"
            aria-describedby="dibs-deleted-items-detail"
            onClick={() => setState({ kind: 'confirming', held: state.held })}
          >
            Erase {heldSummary(state.held)} now
          </button>
        )}
        {state.kind === 'confirming' && (
          <>
            <button type="button" className="dibs-set-cancel" onClick={() => read()}>
              Cancel
            </button>
            <DestructiveConfirmButton type="button" className="dibs-set-erase" onConfirm={erase}>
              Erase for good
            </DestructiveConfirmButton>
          </>
        )}
      </div>
      <div className="dibs-set-detailcell">
        {state.kind === 'loading' && <p className="dibs-set-hint">Counting deleted items…</p>}
        {state.kind === 'ready' && (
          <p className="dibs-set-hint" id="dibs-deleted-items-detail" role="status">
            {state.erased !== undefined && `Erased ${heldSummary(state.erased)}. `}
            {heldTotal(state.held) === 0
              ? 'Nothing deleted is being kept.'
              : `${heldSummary(state.held)} ${heldTotal(state.held) === 1 ? 'is' : 'are'} being kept, each for up to ${state.held.keepDays} ${state.held.keepDays === 1 ? 'day' : 'days'} after it was deleted. ${undoSentence(state.held)}`}
          </p>
        )}
        {state.kind === 'confirming' && (
          <p className="dibs-set-warning" role="alert">
            Erase {heldSummary(state.held)} for good? Their text is overwritten in Dibs&apos;s
            database and their files are deleted, and ⌘Z cannot bring them back.
          </p>
        )}
        {state.kind === 'failed' && (
          <p className="dibs-set-error" role="alert">
            {state.message}
          </p>
        )}
      </div>
    </div>
  );
}
