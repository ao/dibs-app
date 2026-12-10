import type { SavedPrompt } from './types';

export interface PromptMatch {
  prompt: SavedPrompt;
  /** True when the typed keyword is complete, so ↵ should expand it. */
  exact: boolean;
}

/** The rest of the input after the keyword, or '' when nothing follows. */
export function argumentAfterKeyword(input: string, keyword: string): string {
  const value = input.replace(/^\s+/, '');
  if (value.slice(0, keyword.length).toLowerCase() !== keyword.toLowerCase()) return value;
  return value.slice(keyword.length).replace(/^\s+/, '');
}

/**
 * Saved prompts matching what has been typed so far.
 *
 * Prefix-matches while the first word is still being typed, so `t` surfaces `tr`
 * before you have finished it — a keyword you have to remember exactly is a
 * keyword you stop using. Once a space is typed the keyword is complete, and only
 * an exact match counts: `tr the docs` must not also offer `translate`.
 */
export function matchSavedPrompts(input: string, prompts: SavedPrompt[]): PromptMatch[] {
  const value = input.replace(/^\s+/, '');
  if (!value) return [];

  const boundary = value.search(/\s/);
  const head = (boundary === -1 ? value : value.slice(0, boundary)).toLowerCase();
  const keywordComplete = boundary !== -1;
  if (!head) return [];

  const matches: PromptMatch[] = [];
  for (const prompt of prompts) {
    const keyword = prompt.keyword.toLowerCase();
    if (keywordComplete) {
      if (keyword === head) matches.push({ prompt, exact: true });
    } else if (keyword.startsWith(head)) {
      matches.push({ prompt, exact: keyword === head });
    }
  }

  return matches.sort(
    (a, b) =>
      Number(b.exact) - Number(a.exact) ||
      a.prompt.keyword.length - b.prompt.keyword.length ||
      a.prompt.keyword.localeCompare(b.prompt.keyword),
  );
}

/**
 * Fill a prompt template.
 *
 * `{{selection}}` resolves to the attached context and `{{input}}` to whatever
 * followed the keyword. `{{clip}}` is accepted as an alias for `{{selection}}`
 * so declarative AI actions (spec §9) and saved prompts use one vocabulary.
 *
 * A template with no `{{input}}` still gets the typed argument, appended: `tr`'s
 * author writing "Translate to French." and then typing `tr bonjour` obviously
 * means to translate "bonjour", and silently dropping it would look like the
 * keyword was ignored.
 */
export function expandPrompt(prompt: SavedPrompt, args: { input: string; selection: string | null }): string {
  const selection = args.selection ?? '';
  const hasInputSlot = /\{\{\s*input\s*\}\}/.test(prompt.template);
  let out = prompt.template
    .replace(/\{\{\s*input\s*\}\}/g, args.input)
    .replace(/\{\{\s*(selection|clip)\s*\}\}/g, selection);

  if (!hasInputSlot && args.input) out = `${out.trimEnd()}\n\n${args.input}`;
  return out.trim();
}
