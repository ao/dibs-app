/**
 * Where vault notes go in the lists, as pure claims (`rows.ts`, `vaultRows.ts`).
 */
import { describe, expect, it } from 'vitest';
import type { NoteSummary } from '@dibs/api';
import { MIXED_CAPS, buildSections, flatten, latchKind, rowTypeLabel, vaultRow } from './rows';
import { notesModeRow, notesModeSections } from './vaultRows';
import type { VaultHit } from './vaultIpc';

function hit(path: string): VaultHit {
  return { path, title: path.replace(/\.md$/, ''), folder: '', heading: null, snippet: '', modifiedMs: 0 };
}

function note(id: string): NoteSummary {
  return { id, title: `note ${id}`, preview: '', createdAt: '', updatedAt: '', pinned: false, pinAlias: null };
}

describe('vault notes in the mixed list', () => {
  it('sit right after Dibs’s notes, under their own header', () => {
    const sections = buildSections({
      clips: { pinned: [], unpinned: [] },
      notes: [note('n1')],
      apps: [{ id: 'app.x', title: 'Xcode', alias: null }],
      vault: [hit('Roadmap.md')],
      query: 'roadmap',
    });
    expect(sections.map((s) => s.title)).toEqual(['Notes', 'Obsidian', 'Applications']);
  });

  it('are capped like notes, and absent without a vault', () => {
    const many = Array.from({ length: 20 }, (_, i) => hit(`n${i}.md`));
    const sections = buildSections({ clips: { pinned: [], unpinned: [] }, notes: [], apps: [], vault: many, query: 'n' });
    expect(sections.find((s) => s.id === 'vault')!.rows).toHaveLength(MIXED_CAPS.vault);
    const none = buildSections({ clips: { pinned: [], unpinned: [] }, notes: [], apps: [], query: 'n' });
    expect(none.some((s) => s.id === 'vault')).toBe(false);
  });

  it('never appear in the empty view, which is what you kept', () => {
    const sections = buildSections({ clips: { pinned: [], unpinned: [] }, notes: [], apps: [], vault: [hit('a.md')], query: '' });
    expect(sections).toEqual([]);
  });

  it('are keyed by path, never latched, and labelled', () => {
    const row = vaultRow(hit('Projects/Plan.md'));
    expect(row.id).toBe('Projects/Plan.md');
    expect(latchKind(row)).toBeNull();
    expect(rowTypeLabel('vault')).toBe('Obsidian note');
  });
});

describe('Notes mode with a vault', () => {
  it('is Dibs’s notes then the vault’s, one flat sequence', () => {
    const notes = [note('a'), note('b')];
    const hits = [hit('x.md')];
    const sections = notesModeSections(notes, hits);
    expect(sections.map((s) => s.title)).toEqual(['Dibs notes', 'Obsidian']);
    expect(flatten(sections).map((r) => r.type)).toEqual(['note', 'note', 'vault']);
    expect(notesModeRow(notes, hits, 1)).toEqual({ kind: 'note', index: 1 });
    expect(notesModeRow(notes, hits, 2)).toEqual({ kind: 'vault', hit: hits[0] });
    expect(notesModeRow(notes, hits, 3)).toBeNull();
  });
});
