/**
 * A vault note as a row, and the vault's conflicts badge.
 *
 * The row is the note row's shape — glyph, title, a muted second fact, a kind label — so the
 * Vault group reads as more of the same list rather than a widget from somewhere else. What
 * differs is what it says: the folder the note is in (titles repeat across folders in a real
 * vault: every daily note is "2026-10-27" somewhere), the heading the match sits under, and the
 * line around the match.
 *
 * ↵ opens it in Obsidian; ⌘C copies its `[[link]]` ([`claimVaultCopy`]).
 */
import type { KeyboardEvent as ReactKeyboardEvent } from 'react';
import type { VaultHit, VaultStatus } from './vaultIpc';
import './vault.css';

export function VaultRowBody({ hit }: { readonly hit: VaultHit }) {
  const where = [hit.folder, hit.heading].filter((part) => part !== null && part !== '').join(' › ');
  return (
    <div className="dibs-hub-vaultrow">
      {/* A feather — Obsidian's notes, told apart from Dibs's own page glyph. */}
      <span className="dibs-row-kind" aria-hidden>
        <svg viewBox="0 0 16 16">
          <path
            d="M13.5 2.5C9 3 5 6.5 3.5 12.5l-1 1M13.5 2.5c.5 4.5-3 8.5-9 10M6 10h3.5"
            fill="none"
            stroke="currentColor"
            strokeWidth="1.4"
            strokeLinecap="round"
            strokeLinejoin="round"
          />
        </svg>
      </span>
      <span className="dibs-hub-vaulttitle">{hit.title}</span>
      {where !== '' && <span className="dibs-hub-vaultwhere">{where}</span>}
      {hit.snippet !== '' && <span className="dibs-hub-vaultsnippet">{hit.snippet}</span>}
      <span className="dibs-hub-appkind">Obsidian</span>
    </div>
  );
}

/**
 * "66 conflicts" — Syncthing's (and iCloud's, and Dropbox's) copies of notes that were edited
 * in two places at once. Counted and named, never shown as notes: a stale copy in the results
 * is the wrong version of a note one row away from the right one.
 */
export function VaultConflictsBadge({ status }: { readonly status: VaultStatus | null }) {
  if (status === null || status.conflicts === 0) return null;
  const n = status.conflicts;
  const listed = status.conflictPaths.join('\n');
  const more = n > status.conflictPaths.length ? `\n… and ${n - status.conflictPaths.length} more` : '';
  return (
    <span
      className="dibs-hub-vaultconflicts"
      role="note"
      title={`Sync conflict copies in your vault, not shown as notes:\n${listed}${more}`}
      aria-label={`${n} sync conflict ${n === 1 ? 'copy' : 'copies'} in your vault`}
    >
      {n} conflict{n === 1 ? '' : 's'}
    </span>
  );
}

type KeyLike = Pick<KeyboardEvent | ReactKeyboardEvent, 'key' | 'metaKey' | 'ctrlKey' | 'altKey' | 'shiftKey'> & {
  readonly code?: string;
};

/**
 * ⌘C and nothing else — the key the layout calls C, as `undoDelete.ts`' `isUndoChord` reads ⌘Z.
 *
 * By the character first, because a macOS key equivalent is a character: Dvorak's ⌘C is the key
 * that types `c` (QWERTY's I), and AZERTY's is where it is labelled. By the position only on a
 * layout with no Latin letters — Russian, Greek, Hebrew — where WebKit reports the layout's own
 * letter (`с`, `ψ`, `ב`) and a character match never fires, so ⌘C did nothing there (re-check UI
 * #13). Limited to letters that are not Latin, so Dvorak's KeyC (`j`) is not copy.
 */
export function isCopyChord(event: KeyLike): boolean {
  if (!event.metaKey || event.ctrlKey || event.altKey || event.shiftKey) return false;
  if (event.key.toLowerCase() === 'c') return true;
  const nonLatinLetter = /^\p{L}$/u.test(event.key) && !/^\p{Script=Latin}$/u.test(event.key);
  return nonLatinLetter && event.code === 'KeyC';
}

/**
 * Whether ⌘C should copy the selected vault row's link rather than the field's text.
 *
 * Only when the field has no selection of its own: ⌘C over selected text in the search field
 * is the platform's copy, and taking it would make the one chord everyone knows do something
 * else.
 */
export function fieldHasSelection(): boolean {
  const el = document.activeElement;
  if (!(el instanceof HTMLInputElement || el instanceof HTMLTextAreaElement)) return false;
  return el.selectionStart !== null && el.selectionStart !== el.selectionEnd;
}

/**
 * ⌘C on a vault row: copy its link, say so. Returns whether the key was claimed.
 */
export function claimVaultCopy(
  event: KeyboardEvent,
  hit: VaultHit | undefined,
  copy: (hit: VaultHit) => Promise<string>,
  write: (text: string) => Promise<void>,
  notify: (message: string, variant?: 'info' | 'error') => void,
): boolean {
  if (hit === undefined || !isCopyChord(event) || fieldHasSelection()) return false;
  event.preventDefault();
  copy(hit)
    .then((link) => write(link).then(() => notify(`Copied ${link}`)))
    .catch((err: unknown) => notify(`Could not copy the link: ${err instanceof Error ? err.message : String(err)}`, 'error'));
  return true;
}
