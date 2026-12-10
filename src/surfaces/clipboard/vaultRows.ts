/**
 * Notes mode (⌘4) with a vault: Dibs's own notes, then the vault's, as one list with two
 * groups — the same flattening the mixed list uses, so ↓ walks out of one into the other and
 * the selection stays one number.
 *
 * Without vault rows Notes mode keeps its own `NoteList` (pin stars, the empty state with
 * "New note"); this list is only drawn when there is something from the vault to show.
 */
import type { NoteSummary } from '@dibs/api';
import { vaultRow, type Row, type Section } from './rows';
import type { VaultHit } from './vaultIpc';

export function notesModeSections(notes: readonly NoteSummary[], hits: readonly VaultHit[]): readonly Section[] {
  const sections: Section[] = [];
  if (notes.length > 0) {
    sections.push({
      id: 'notes',
      title: 'Dibs notes',
      rows: notes.map((note): Row => ({ type: 'note', id: note.id, note })),
    });
  }
  if (hits.length > 0) {
    sections.push({ id: 'vault', title: 'Obsidian', rows: hits.map(vaultRow) });
  }
  return sections;
}

/** What the flat index `i` is in Notes mode: a Dibs note, a vault note, or nothing. */
export function notesModeRow(
  notes: readonly NoteSummary[],
  hits: readonly VaultHit[],
  i: number,
): { readonly kind: 'note'; readonly index: number } | { readonly kind: 'vault'; readonly hit: VaultHit } | null {
  if (i < 0) return null;
  if (i < notes.length) return { kind: 'note', index: i };
  const hit = hits[i - notes.length];
  return hit === undefined ? null : { kind: 'vault', hit };
}
