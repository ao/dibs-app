/**
 * The one field's prefixes: what the first character of an unscoped field means, read from the
 * text alone — and the two that make a chip.
 *
 * ## The set
 *
 * | Typed                  | Means                                                            |
 * |------------------------|------------------------------------------------------------------|
 * | (nothing)              | All — clips, notes, the vault, apps, everything                  |
 * | `?` alone              | The Help sheet: one row per prefix; ↵ puts it in the field       |
 * | `? ` and a word        | Ask first (`fieldIntent.askIntent`); the search still runs       |
 * | `=`                    | The answer first, worked out from what follows; results below    |
 * | `/` `~`                | Files first, by path or by Spotlight name; results below         |
 * | `>` (typed)            | The **Dibs** chip: Dibs's own commands, then the Mac's |
 * | `!` (typed)            | The **Shell** chip: run a command, or find one run before (G7)   |
 * | `;` (typed)            | The **Snippets** chip: `;name` pastes one, `;name text` fills it  |
 * | `@clips` `@apps` `@notes` `@vault` `@cmd` `@boards` `@settings`, then a space | The chip ⌘2, ⌘3, ⌘4 give — or Vault, Dibs, Boards, System Settings |
 * | `@` or `@no`           | The scope words it could be, as rows                             |
 * | `#` `:`                | Reserved — today they search, as they always have                |
 *
 * ## Why these rules, and the corpora that hold them
 *
 * **A prefix that steals a search is worse than no prefix** — the rule `actions/calc.rs` set for
 * answers. So each sigil claims as little as it can:
 *
 * - **Only at the very start, and only in All.** Inside a chip every character is the search.
 * - **A leading space makes the whole text literal**, `?` included: routing reads the untrimmed
 *   text, so ` ?` is a search for "?" and ` @notes` a search for "@notes".
 * - `=`, `/` and `~` add a section **above** the results rather than replacing them: a copied
 *   `/api/v1/users` or `=SUM(A1:A3)` still finds the clip, under the files or the answer. They
 *   get a section header, never a chip, because they do not change what the field searches.
 * - `>`, `!` and `@word` change what the list *is*, so they are chips — and **only typed ones**
 *   ([`chipFromTyping`], [`opensShellChip`]). A paste never makes one: a quoted mail's
 *   `> On Mon … wrote:`, a pasted `!important` and a CSS `@media` rule are searches. Backspace
 *   in the empty field gives the typed prefix back ([`chipPrefix`]), so the user who meant a
 *   literal `>` or `!` can carry on typing it. `!` is the one that changes what ↵ *does* — it
 *   runs something — so it is also the one the shell's own rules guard further (`shell/`).
 * - `@` makes a chip only when a whole scope word and then a space were typed; until then the
 *   words it could be are offered as rows. `@media` and `@acme.com` name no scope and offer
 *   none.
 * - `?` alone is the Help sheet; `?utm_source=…` is a search, because Ask needs `? ` and a
 *   word.
 * - `#` and `:` are named so a later feature cannot take them by accident, and today route to
 *   All untouched: `#ff0000` and `:wq` are searches people make.
 * - No bare-word keywords: `notes` is a search for "notes".
 *
 * **Full-width and Arabic forms count as the plain ones** — `？`, `؟`, `＞`, `＝`, `／`, `～`, `＠`
 * and full-width letters — because an input method that types them is the user typing the sigil
 * ([`plainSigils`]).
 *
 * ## One word, one thing
 *
 * The scope words are the nouns Ask's `@` mentions use, singular or plural: `@note` and `@notes`
 * both mean Dibs's notes, `@clip` and `@clips` the history, `@vault` the Obsidian vault. Where
 * the word is typed decides only the verb — this field narrows to it, Ask's composer attaches
 * one of it (`ask/attachments.ts`, which reads the plural forms too).
 *
 * A word is offered only once its feature exists: [`SCOPE_WORDS`] is every word Dibs knows,
 * and [`REGISTERED_SCOPES`] is which of them this build can show a chip for.
 *
 * `prefix.test.ts` holds the ALWAYS and NEVER corpora.
 */
import { askIntent } from './fieldIntent';

/**
 * What a chip can say. Clips, Apps, Notes and Ask are the ⌘2–⌘5 tabs; Vault, Dibs and Shell
 * are All's own: `@vault`, `>` or `@cmd`, and `!` — whose view and keys are the shell's
 * (`shell/useShell.ts`).
 */
export type ChipScope =
  | 'clips'
  | 'apps'
  | 'notes'
  | 'ask'
  | 'vault'
  | 'dibs'
  | 'shell'
  | 'shortcuts'
  | 'calendar'
  // `@boards` and `;` (`boards/`, `snippets/`, 0.4.0).
  | 'boards'
  | 'snippets'
  // `@settings`: System Settings' panes and pages (`settingsPanes/`, 0.4.0).
  | 'settings';

/** A chip reached from the field (every one but Ask, whose field is its own composer). */
export type FieldChipScope = Exclude<ChipScope, 'ask'>;

/** The chip's label. `apps` is "Apps" here, as the hint line and `@apps` say it. */
export const CHIP_LABELS: Readonly<Record<ChipScope, string>> = {
  clips: 'Clips',
  apps: 'Apps',
  notes: 'Notes',
  ask: 'Ask',
  vault: 'Vault',
  dibs: 'Dibs',
  shell: 'Shell',
  shortcuts: 'Shortcuts',
  calendar: 'Calendar',
  boards: 'Boards',
  snippets: 'Snippets',
  settings: 'System Settings',
};

/** One scope word after `@`, in the order the suggestions list them. */
export interface ScopeWord {
  /** What is typed and offered: `notes`. */
  readonly word: string;
  readonly scope: FieldChipScope;
  /** The suggestion row's second line. */
  readonly hint: string;
  /** Other spellings of the same noun: Ask's singular mentions, the chip's own label. */
  readonly aliases: readonly string[];
}

/**
 * Every scope word Dibs knows, in the order the suggestions list them — whether or not its
 * feature is in this build. Which of them are *offered* is [`REGISTERED_SCOPES`]' decision.
 */
export const SCOPE_WORDS: readonly ScopeWord[] = [
  { word: 'clips', scope: 'clips', hint: 'Your clipboard history only', aliases: ['clip'] },
  { word: 'apps', scope: 'apps', hint: 'Applications only', aliases: ['app'] },
  { word: 'notes', scope: 'notes', hint: 'Your Dibs notes only', aliases: ['note'] },
  { word: 'vault', scope: 'vault', hint: 'Your Obsidian vault only', aliases: [] },
  // `dibs` is the app's name, so `@dibs` reaches its commands as `@cmd` does.
  { word: 'cmd', scope: 'dibs', hint: "Dibs's own commands, and the Mac's", aliases: ['dibs', 'dibs'] },
  // Apple's Shortcuts app's word — which is why the `?` sheet is "Help" (`FieldRoute`'s `help`).
  { word: 'shortcuts', scope: 'shortcuts', hint: 'Your Apple Shortcuts — ↵ runs one', aliases: ['shortcut'] },
  { word: 'calendar', scope: 'calendar', hint: 'Your agenda, and reminders to add', aliases: ['reminders'] },
  // Snippets have no word: `;` is their one door (design §4.2), so `@snippets` stays a search.
  { word: 'boards', scope: 'boards', hint: 'Your boards — → opens one', aliases: ['board'] },
  // Apple's word. Dibs's own settings stay under `>`, which `@settings`' empty line points to.
  { word: 'settings', scope: 'settings', hint: "System Settings' panes — → shows a pane's pages", aliases: ['prefs', 'preferences'] },
];

/**
 * The scopes whose features this build has — and so the only scope words it offers.
 *
 * A word with no feature behind it would make a chip that shows nothing, which is AGENTS.md
 * §1.1's control that silently does nothing. So the next scopes (`@scripts`, `@boards`) can be
 * written into `SCOPE_WORDS` and the corpora ahead of their features, and stay plain searches —
 * no suggestion, no chip, no mention on the Help sheet — until the feature registers its scope
 * here, as `@shortcuts` and `@calendar` now have.
 *
 * Every function below takes the set as a last, optional argument, so a test can be a build
 * without one; the surface passes nothing and gets this.
 */
export const REGISTERED_SCOPES: ReadonlySet<FieldChipScope> = new Set<FieldChipScope>([
  'clips',
  'apps',
  'notes',
  'vault',
  'dibs',
  'shell',
  // `src-tauri/src/shortcuts/` and `src-tauri/src/agenda/` (stream M, 0.3.0).
  'shortcuts',
  'calendar',
  // `src-tauri/src/boards/` and `src-tauri/src/snippets/` (stream BS, 0.4.0).
  'boards',
  'snippets',
  // `src-tauri/src/settings_panes/` (stream FX-SS, 0.4.0).
  'settings',
]);

/** The scope words this build offers: `SCOPE_WORDS`, less any whose scope is not registered. */
export function offeredScopeWords(scopes: ReadonlySet<FieldChipScope> = REGISTERED_SCOPES): readonly ScopeWord[] {
  return SCOPE_WORDS.filter((entry) => scopes.has(entry.scope));
}

/** Sigils kept for later features. Named so nothing takes them by accident; they search today. */
export const RESERVED_SIGILS = ['#', ':'] as const;

/**
 * The text with full-width ASCII (`！`–`～`), the ideographic space and the Arabic question mark
 * made plain — for *reading* a prefix only. What is searched is always what was typed.
 */
export function plainSigils(text: string): string {
  let out = '';
  for (const ch of text) {
    const code = ch.codePointAt(0) ?? 0;
    if (code >= 0xff01 && code <= 0xff5e) out += String.fromCodePoint(code - 0xfee0);
    else if (code === 0x3000) out += ' ';
    else if (code === 0x061f) out += '?';
    else out += ch;
  }
  return out;
}

export type FieldRoute =
  /** No prefix, a reserved one, a leading space, or a sigil that is not one here. */
  | { readonly kind: 'all' }
  /**
   * `?` alone: the Help sheet. "Help" and not "Shortcuts", which is Apple's Shortcuts app — the
   * word `@shortcuts` searches (`src-tauri/src/shortcuts/`).
   */
  | { readonly kind: 'help' }
  /** `? …` — `fieldIntent.ts` puts "Ask AI" first; the search still runs on the whole text. */
  | { readonly kind: 'ask'; readonly question: string }
  /** `=…`: the answer to `expression` first; the results of the whole text below it. */
  | { readonly kind: 'answer'; readonly expression: string }
  /** `~…` or `/…`: files first (`files.rs`, which reads `path`); the results below. */
  | { readonly kind: 'files'; readonly path: string }
  /** `@` or the start of a scope word: the words it could be, as rows above the results. */
  | { readonly kind: 'scopes'; readonly partial: string; readonly matches: readonly ScopeWord[] };

export interface RouteInput {
  /** The field, untrimmed. */
  readonly text: string;
  /** Some of it was pasted or dropped in since the field was last empty. */
  readonly pasted: boolean;
  /** The scopes this build has (`REGISTERED_SCOPES`, the default). */
  readonly scopes?: ReadonlySet<FieldChipScope>;
  /**
   * `files.enabled`, on unless `false`. Off, `/` and `~` are text like any other: no Files rows, and
   * nothing asks Rust (`files_search` refuses too).
   */
  readonly files?: boolean;
}

/**
 * What an **unscoped** field means. Pure, so the corpora can hold it to every rule above; the
 * surface asks only while no chip is on.
 */
export function routeField({ text, pasted, scopes, files }: RouteInput): FieldRoute {
  // A leading space — or nothing — is literal. Read before anything is trimmed.
  if (text === '' || /^\s/u.test(text)) return ALL;
  const plain = plainSigils(text);
  const sigil = plain.charAt(0);

  if (sigil === '?') {
    if (/^\?\s*$/u.test(plain)) return HELP;
    // `? ` and a word — the one rule that puts Ask first. `?utm_source=…` is a search.
    const asked = askIntent(plain);
    return asked.forced ? { kind: 'ask', question: asked.question } : ALL;
  }
  if (sigil === '=') {
    return { kind: 'answer', expression: plain.slice(1).trim() };
  }
  if (files !== false && (sigil === '~' || (sigil === '/' && isPathStart(plain)))) {
    // Only the sigil is made plain: the rest is a path, and a path may hold any character.
    return { kind: 'files', path: sigil + text.slice(1) };
  }
  if (sigil === '@' && !pasted) {
    const partial = /^@([A-Za-z]*)$/u.exec(plain)?.[1];
    if (partial !== undefined) {
      const matches = scopeMatches(partial, scopes);
      if (matches.length > 0) return { kind: 'scopes', partial: partial.toLowerCase(), matches };
    }
  }
  return ALL;
}

const ALL: FieldRoute = { kind: 'all' };
const HELP: FieldRoute = { kind: 'help' };

/**
 * `/` starts a path when what follows looks like one: `/`, `/Users`, `/usr/lo`, `/.ssh`. Not `//`
 * (a comment someone copied), not `/*`, and not `/ ` — a slash then a space is prose.
 */
function isPathStart(plain: string): boolean {
  if (/^\/\s*$/u.test(plain)) return true;
  return /[\p{L}\p{N}._~-]/u.test(plain.charAt(1));
}

/** The scope words `partial` could be the start of — by the word or by one of its aliases. */
export function scopeMatches(partial: string, scopes?: ReadonlySet<FieldChipScope>): readonly ScopeWord[] {
  const typed = partial.toLowerCase();
  return offeredScopeWords(scopes).filter(
    (entry) => entry.word.startsWith(typed) || entry.aliases.some((alias) => alias.startsWith(typed)),
  );
}

/** The scope a whole word names, or `null`: `notes`, `note`, `cmd`, `dibs`. */
export function scopeForWord(word: string, scopes?: ReadonlySet<FieldChipScope>): FieldChipScope | null {
  const typed = word.toLowerCase();
  return offeredScopeWords(scopes).find((entry) => entry.word === typed || entry.aliases.includes(typed))?.scope ?? null;
}

export interface TypedChange {
  /** The field before this change. */
  readonly prev: string;
  /** The field after it. */
  readonly next: string;
  /** Pasted or dropped in since the field was last empty — then nothing here makes a chip. */
  readonly pasted: boolean;
  /** The scopes this build has (`REGISTERED_SCOPES`, the default). */
  readonly scopes?: ReadonlySet<FieldChipScope>;
}

export interface ChipMade {
  readonly scope: FieldChipScope;
  /** What was typed for it, without the space — what Backspace gives back. */
  readonly origin: string;
}

/**
 * Whether this change to an unscoped field makes a chip: `>` or `!` typed as the first
 * character, or a whole scope word after `@` and then a space. The field is emptied for the chip
 * by the caller. (A `!` key is usually taken before it is a change — [`opensShellChip`]; this is
 * the way in for an input method that types `！`.)
 */
export function chipFromTyping({ prev, next, pasted, scopes }: TypedChange): ChipMade | null {
  if (pasted) return null;
  const plain = plainSigils(next);
  if (prev === '' && plain === '>') return { scope: 'dibs', origin: next };
  if (prev === '' && plain === '!') return { scope: 'shell', origin: next };
  // `;` typed first: the Snippets chip (design §4.2). Only typed, as `>` — a pasted `;sig` is a search.
  if (prev === '' && plain === ';' && (scopes ?? REGISTERED_SCOPES).has('snippets')) return { scope: 'snippets', origin: next };
  const word = /^@([A-Za-z]+) $/u.exec(plain)?.[1];
  // The space has to be the keystroke that ended it, so `@notes` typed and then edited into
  // something else is not read again here.
  if (word === undefined || plainSigils(prev) !== plain.slice(0, -1)) return null;
  const scope = scopeForWord(word, scopes);
  return scope === null ? null : { scope, origin: next.slice(0, -1) };
}

/**
 * What Backspace in the chip's empty field puts back: the prefix typed for it, or — for a chip
 * a ⌘ digit made — the word that would have made it, so `@notes` and ⌘4 are one state.
 */
export function chipPrefix(scope: FieldChipScope, origin: string | null): string {
  if (origin !== null) return origin;
  if (scope === 'shell') return '!';
  if (scope === 'snippets') return ';';
  return scope === 'dibs' ? '>' : `@${SCOPE_WORDS.find((entry) => entry.scope === scope)!.word}`;
}

/** The keystroke that makes the `!` chip, as the field's `keydown` sees it. */
export interface ChipKey {
  readonly key: string;
  readonly metaKey: boolean;
  readonly ctrlKey: boolean;
  readonly altKey: boolean;
  /** An input method holds the keyboard (`isImeKeystroke`). */
  readonly composing: boolean;
}

/**
 * Whether this keystroke makes the `!` chip: `!` typed — not pasted — as the first key in an
 * empty, unscoped field. ⇧ is how `!` is typed on most layouts and is allowed; ⌘, ⌃ and ⌥ are
 * chords. The shell takes it on `keydown` (`useShell.onFieldKeyDown`), so the `!` is never text
 * — and a leading space, which makes the field literal, is not an empty field.
 */
export function opensShellChip(fieldText: string, event: ChipKey): boolean {
  return (
    fieldText === '' &&
    event.key === '!' &&
    !event.metaKey &&
    !event.ctrlKey &&
    !event.altKey &&
    !event.composing
  );
}

/** One prefix row of the `?` (Help) sheet: the prefix, what it does, and what ↵ puts in the field. */
export interface PrefixHelp {
  readonly prefix: string;
  readonly title: string;
  readonly detail: string;
  /** What ↵ on the row types — through the same rules as typing it, so `>` makes its chip. */
  readonly insert: string;
}

/**
 * The sheet, in the order a user would reach for them. `? ` is there only while Ask AI is on, `/`
 * and `~` only while Find files is (`files`, on unless `false`), and the `@` row names only the
 * scope words this build offers (`REGISTERED_SCOPES`).
 */
export function prefixHelp({
  ai,
  scopes,
  files,
}: {
  readonly ai: boolean;
  readonly scopes?: ReadonlySet<FieldChipScope>;
  readonly files?: boolean;
}): readonly PrefixHelp[] {
  const words = offeredScopeWords(scopes)
    .map((entry) => `@${entry.word}`)
    .join(' ');
  return [
    ...(ai ? [{ prefix: '? ', title: 'Ask first', detail: 'A question, with Ask AI on top', insert: '? ' }] : []),
    { prefix: '>', title: "Dibs's commands", detail: 'Settings, About, Clear, Quit — and the Mac’s', insert: '>' },
    { prefix: '!', title: 'Run a command', detail: 'Shell commands, and the ones you ran before', insert: '!' },
    { prefix: '=', title: 'Answer first', detail: 'A sum, a conversion, a date — then the results', insert: '=' },
    ...(files !== false
      ? [
          { prefix: '/', title: 'Files', detail: 'A path from the top of the disk, or a name Spotlight knows', insert: '/' },
          { prefix: '~', title: 'Files in your home folder', detail: 'A path under ~, or a name Spotlight knows', insert: '~' },
        ]
      : []),
    { prefix: '@', title: 'One kind only', detail: words, insert: '@' },
    { prefix: '␣', title: 'Search as typed', detail: 'A leading space makes the whole text literal', insert: ' ' },
    // Last, so every row a user has learned keeps its place (`snippets/`, 0.4.0): after `@` it
    // pushed "Search as typed" down a row (final hunt 040 nit). And it says that `;` typed first is
    // the chip now, where 0.3.0 searched for it (upgrade #18); the row above says how to search.
    ...((scopes ?? REGISTERED_SCOPES).has('snippets')
      ? [{ prefix: ';', title: 'Paste a snippet', detail: 'Typed first, opens Snippets — ;sig, or ;greet Sam', insert: ';' }]
      : []),
  ];
}

/** The line an empty field shows under it: the tabs' chords, the shell, and the sheet. */
export const HINT_LINE = '⌘2 Clips · ⌘3 Apps · ⌘4 Notes · ⌘5 Ask · ! commands · ? help';

/**
 * The field's placeholder in All. Names apps only while Launch applications is on
 * (`launcher.enabled`): off, All lists none, and a placeholder offering them is a promise the field
 * does not keep.
 */
export function allPlaceholder({ apps }: { readonly apps: boolean }): string {
  return apps ? 'Search clips, notes, apps… · ? for help' : 'Search clips and notes… · ? for help';
}

/**
 * "Nothing in Notes for 'x' — search everything (⌘1)", and without a query, "Nothing in Vault".
 *
 * `note`, when the scope knows better than "nothing": the feature is switched off, or its source
 * could not be read (`shortcuts/sections.ts`'s `shortcutsScopeNote`). "Nothing in Shortcuts" for a
 * library that was never listed is a failure the user could act on, said as an empty result (§1.1).
 */
export function emptyScopeLine(scope: ChipScope, query: string, note?: string | null): { readonly lead: string; readonly action: string } {
  const typed = query.trim();
  return {
    lead: note ?? (typed === '' ? `Nothing in ${CHIP_LABELS[scope]}` : `Nothing in ${CHIP_LABELS[scope]} for '${typed}'`),
    action: 'search everything (⌘1)',
  };
}
