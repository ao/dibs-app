/**
 * Tooltips that make a promise, read from the schema Rust exports (`src/fixtures/settings-schema.json`)
 * and held to what the code does (final hunt 040 #10; upgrade #8).
 */
import { describe, expect, it } from 'vitest';
import schemaFixture from '../../fixtures/settings-schema.json';

const tooltip = (key: string): string => {
  const def = (schemaFixture as { key: string; tooltip?: string | null }[]).find((d) => d.key === key);
  if (def === undefined) throw new Error(`no setting ${key}`);
  return def.tooltip ?? '';
};

describe('the Storage budgets', () => {
  it('say a clip on a board is spared as a pinned one is — every eviction budget skips both', () => {
    // `store::clips`: the count, age and byte walks all select `pinned = 0 AND NOT on_a_board`.
    for (const key of ['clipboard.historySize', 'clipboard.maxTotalBytes', 'clipboard.purgeAfterDays']) {
      expect(tooltip(key), key).toMatch(/on a board/u);
    }
  });
});

describe('Ask AI’s switch', () => {
  it('promises only what being off guarantees: no provider contacted, no key read — not that nothing you copy goes anywhere, which sync can', () => {
    const said = tooltip('ai.enabled');
    expect(said.startsWith('While this is off, no AI provider is contacted and no API key is read.')).toBe(true);
    expect(said).not.toContain('nothing you copy is sent anywhere');
  });

  it('keeps look-ups separate from explicitly chosen Obsidian notes', () => {
    // Decision 12 removed model-initiated vault search. These are the two Settings promises a
    // user reads before deciding what Ask and the local vault index may access.
    const lookups = tooltip('ai.tools');
    expect(lookups).toContain('clipboard history and your Dibs notes');
    expect(lookups).not.toContain('Obsidian');
    expect(lookups).not.toContain('vault to answer');
    expect(lookups).not.toContain('vault notes marked private');

    const vault = tooltip('vault.enabled');
    expect(vault).toContain('only after you explicitly attach or choose that note');
    expect(vault).toContain('sends it only with that question');
    expect(vault).not.toMatch(/look things up/iu);
  });
});
