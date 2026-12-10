import type { FileHit } from '@dibs/api';
import { describe, expect, it } from 'vitest';
import type { CommandEntry } from './launcherIpc';
import { dibsCommands, matchDibs } from './dibsCommands';
import { routeField } from './prefix';
import type { Section } from './rows';
import { fieldSections, type FieldSectionsInput } from './scopes';
import type { VaultHit } from './vaultIpc';

const clipSection: Section = {
  id: 'clips',
  title: 'Clips',
  rows: [{ type: 'note', id: 'n1', note: { id: 'n1', title: 'stand-in', preview: '', pinned: false } as never }],
};
const file: FileHit = { path: '/Users/me/a.txt', display: '~/a.txt', name: 'a.txt', isDir: false, reveals: false, source: 'path' };
const hit = (path: string): VaultHit => ({ path, title: path, folder: '', heading: null, snippet: '', modifiedMs: 0 });
const restart: CommandEntry = { id: 'system.restart', title: 'Restart', icon: null };

function sections(over: Partial<FieldSectionsInput>): readonly Section[] {
  const query = over.query ?? '';
  return fieldSections({
    built: [clipSection],
    route: routeField({ text: query, pasted: false }),
    chip: null,
    query,
    ai: false,
    files: [],
    dibs: [],
    commands: [],
    vault: [],
    ...over,
  });
}

const ids = (list: readonly Section[]) => list.map((s) => s.id);

describe('All under a prefix', () => {
  it('shows only the sheet for `?` alone', () => {
    const got = sections({ query: '?' });
    expect(ids(got)).toEqual(['help']);
    expect(got[0]!.rows.map((r) => r.id)).toEqual(['>', '!', '=', '/', '~', '@', '␣', ';']);
    expect(ids(sections({ query: '?', ai: true }))[0]).toBe('help');
    expect(got[0]!.title).toBe('Help');
    expect(got[0]!.rows.every((r) => r.type === 'prefixHelp')).toBe(true);
  });

  it('puts the scope words `@n` could be above the results, and Ask last', () => {
    const got = sections({ query: '@n', ai: true });
    expect(ids(got)).toEqual(['scopes', 'clips', 'ask']);
    expect(got[0]!.rows.map((r) => r.id)).toEqual(['notes']);
  });

  // The Ask row is All's, and stays last whatever is above it — offering Ask with Ask AI off.
  it('puts files above the results under `/` and `~`, never instead of them', () => {
    expect(ids(sections({ query: '/Us', files: [file] }))).toEqual(['files', 'clips', 'ask']);
    expect(sections({ query: '~/a', files: [file] })[0]!.title).toBe('Files');
    // No files yet, or none at all: the results, as they are.
    expect(ids(sections({ query: '/Us' }))).toEqual(['clips', 'ask']);
  });

  it('leaves `=` and plain text to the built list, with Ask last', () => {
    expect(ids(sections({ query: '=2+2', ai: true }))).toEqual(['clips', 'ask']);
    expect(ids(sections({ query: 'hello', ai: true }))).toEqual(['clips', 'ask']);
  });
});

describe('All’s own chips', () => {
  it('shows the vault’s notes under the Vault chip, by words and then by meaning, once each', () => {
    const got = sections({ chip: 'vault', query: 'x', vault: [hit('a.md'), hit('b.md')], meaningVault: [hit('b.md'), hit('c.md')] });
    expect(ids(got)).toEqual(['vault', 'ask']);
    expect(got[0]!.rows.map((r) => r.id)).toEqual(['a.md', 'b.md', 'c.md']);
  });

  it('says so when the vault has nothing, with Ask still last', () => {
    const got = sections({ chip: 'vault', query: 'x', ai: true });
    expect(ids(got)).toEqual(['scopeEmpty', 'ask']);
    expect(got[0]!.rows[0]).toMatchObject({ type: 'scopeEmpty', empty: { scope: 'vault', query: 'x' } });
  });

  it('shows Dibs’s commands and then the Mac’s under the Dibs chip', () => {
    const dibs = matchDibs(dibsCommands({ aiEnabled: false, tabsShown: false, shellEnabled: false }), 'quit');
    const got = sections({ chip: 'dibs', query: 'quit', dibs, commands: [restart] });
    expect(ids(got)).toEqual(['dibs', 'commands', 'ask']);
    expect(got[0]!.rows[0]).toMatchObject({ type: 'dibs', id: 'quit' });
  });

  it('falls through to the normal results when no command matches — never a dead end', () => {
    const got = sections({ chip: 'dibs', query: 'zzz', ai: true });
    expect(ids(got)).toEqual(['scopeEmpty', 'clips', 'ask']);
  });

  it('ignores the text’s prefix under a chip: `@n` there is a search', () => {
    expect(ids(sections({ chip: 'vault', query: '@n', vault: [hit('a.md')] }))).toEqual(['vault', 'ask']);
  });
});
