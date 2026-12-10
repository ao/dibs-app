import { describe, expect, it } from 'vitest';
import { argumentAfterKeyword, expandPrompt, matchSavedPrompts } from './savedPrompts';
import type { SavedPrompt } from './types';

function prompt(over: Partial<SavedPrompt> & Pick<SavedPrompt, 'keyword' | 'template'>): SavedPrompt {
  return {
    id: `sp-${over.keyword}`,
    title: over.keyword,
    provider: null,
    model: null,
    ...over,
  };
}

const PROMPTS: SavedPrompt[] = [
  prompt({ keyword: 'tr', title: 'Translate to French', template: 'Translate to French:\n\n{{input}}' }),
  prompt({ keyword: 'translate', title: 'Translate to…', template: 'Translate:\n\n{{input}}' }),
  prompt({ keyword: 'ex', title: 'Explain', template: 'Explain this:\n\n{{selection}}' }),
  prompt({ keyword: 'sum', title: 'Summarise', template: 'Summarise.' }),
];

describe('matchSavedPrompts', () => {
  it('surfaces a prompt from a keyword prefix, so the keyword need not be remembered exactly', () => {
    const matches = matchSavedPrompts('t', PROMPTS);
    expect(matches.map((m) => m.prompt.keyword)).toEqual(['tr', 'translate']);
    expect(matches.every((m) => m.exact)).toBe(false);
  });

  it('marks a fully typed keyword exact, and still offers longer ones', () => {
    const matches = matchSavedPrompts('tr', PROMPTS);
    expect(matches[0]?.prompt.keyword).toBe('tr');
    expect(matches[0]?.exact).toBe(true);
    expect(matches.map((m) => m.prompt.keyword)).toContain('translate');
  });

  it('narrows to the exact keyword once a space is typed', () => {
    const matches = matchSavedPrompts('tr hello there', PROMPTS);
    expect(matches).toHaveLength(1);
    expect(matches[0]?.prompt.keyword).toBe('tr');
    expect(matches[0]?.exact).toBe(true);
  });

  it('matches case-insensitively', () => {
    expect(matchSavedPrompts('TR ', PROMPTS)[0]?.prompt.keyword).toBe('tr');
  });

  it('returns nothing for empty or whitespace-only input', () => {
    expect(matchSavedPrompts('', PROMPTS)).toEqual([]);
    expect(matchSavedPrompts('   ', PROMPTS)).toEqual([]);
  });

  it('returns nothing when the first word is not a keyword', () => {
    expect(matchSavedPrompts('why is the sky blue', PROMPTS)).toEqual([]);
  });
});

describe('argumentAfterKeyword', () => {
  it('returns what follows the keyword', () => {
    expect(argumentAfterKeyword('tr  good morning', 'tr')).toBe('good morning');
  });

  it('returns empty when nothing follows', () => {
    expect(argumentAfterKeyword('tr', 'tr')).toBe('');
  });

  it('leaves input untouched when it does not start with the keyword', () => {
    expect(argumentAfterKeyword('hello', 'tr')).toBe('hello');
  });
});

describe('expandPrompt', () => {
  it('substitutes the typed argument into {{input}}', () => {
    const [tr] = PROMPTS;
    expect(expandPrompt(tr!, { input: 'good morning', selection: null })).toBe(
      'Translate to French:\n\ngood morning',
    );
  });

  it('substitutes the attached selection into {{selection}}', () => {
    const ex = PROMPTS[2]!;
    expect(expandPrompt(ex, { input: '', selection: 'some selected prose' })).toBe(
      'Explain this:\n\nsome selected prose',
    );
  });

  it('accepts {{clip}} as an alias so prompts and AI actions share one vocabulary', () => {
    const p = prompt({ keyword: 'k', template: 'Look at {{clip}}.' });
    expect(expandPrompt(p, { input: '', selection: 'X' })).toBe('Look at X.');
  });

  it('appends the argument when the template forgot a placeholder', () => {
    const sum = PROMPTS[3]!;
    expect(expandPrompt(sum, { input: 'this text', selection: null })).toBe('Summarise.\n\nthis text');
  });

  it('leaves a placeholder-free template alone when nothing was typed after the keyword', () => {
    const sum = PROMPTS[3]!;
    expect(expandPrompt(sum, { input: '', selection: null })).toBe('Summarise.');
  });

  it('substitutes an empty string for a selection that is not attached', () => {
    const ex = PROMPTS[2]!;
    expect(expandPrompt(ex, { input: '', selection: null })).toBe('Explain this:');
  });
});
