/**
 * The prefix router's corpora — the strings it must never claim, and the ones it must.
 *
 * The NEVER list is the one this file exists for. A prefix that took `#fff`, `@media` or a quoted
 * mail's `> On Mon … wrote:` would cost the user the clip they were looking for, and that failure
 * is silent: the list simply shows something else. So every such string is a row here.
 */
import { describe, expect, it } from 'vitest';
import {
  allPlaceholder,
  chipFromTyping,
  chipPrefix,
  emptyScopeLine,
  HINT_LINE,
  offeredScopeWords,
  opensShellChip,
  plainSigils,
  REGISTERED_SCOPES,
  RESERVED_SIGILS,
  routeField,
  SCOPE_WORDS,
  scopeForWord,
  scopeMatches,
  prefixHelp,
  type FieldChipScope,
  type FieldRoute,
} from './prefix';

/** Typed (or pasted) into an unscoped field, each must be an ordinary search of its whole text. */
const NEVER_A_PREFIX: readonly string[] = [
  // The brief's corpus.
  '#fff',
  '@media',
  '> On Mon, 27 Oct 2026 at 09:12, Ana wrote:',
  '?utm_source=newsletter&utm_medium=email',
  ' ?',
  ' ? what is a monad',
  ' =2+2',
  ' /Users',
  ' ~/src',
  ' @notes',
  // `#` and `:` are reserved, and search as they always did.
  '#ff0000',
  '#123',
  '# heading',
  ':smile:',
  ':wq',
  // `@` with no scope word it could be the start of.
  '@acme.com',
  '@joe hello',
  '@cmdline',
  '@notesy',
  '@ cmd',
  'email@acme.com',
  // `>` and `!` as text are searches: their chips are made by typing them, never by text.
  '>',
  '> quoted',
  '>>',
  '!important',
  '!',
  '!ls -la',
  ' !leading space',
  // `/` is a path only when a path could follow.
  '//todo',
  '/* comment */',
  '/ slash then prose',
  // `?` needs a space and a word to ask, and alone is the sheet.
  '?what is the capital of france',
  '?x',
  // Ordinary queries, and no bare-word keywords.
  'notes',
  'clips',
  'vault',
  'hello',
  'a=b',
  'x > y',
  'what is ~ in bash',
  'why?',
];

/** Typed into an unscoped field, each must route as shown. */
const ALWAYS: readonly (readonly [text: string, route: FieldRoute])[] = [
  ['?', { kind: 'help' }],
  ['? ', { kind: 'help' }],
  ['？', { kind: 'help' }],
  ['؟', { kind: 'help' }],
  ['? what is a monad', { kind: 'ask', question: 'what is a monad' }],
  ['？ 日本', { kind: 'ask', question: '日本' }],
  ['؟ ما هذا', { kind: 'ask', question: 'ما هذا' }],
  ['=', { kind: 'answer', expression: '' }],
  ['=2+2', { kind: 'answer', expression: '2+2' }],
  ['= 100 usd to aed', { kind: 'answer', expression: '100 usd to aed' }],
  ['=SUM(A1:A3)', { kind: 'answer', expression: 'SUM(A1:A3)' }],
  ['＝１＋１', { kind: 'answer', expression: '1+1' }],
  ['~', { kind: 'files', path: '~' }],
  ['~/src/mag', { kind: 'files', path: '~/src/mag' }],
  ['~ invoice', { kind: 'files', path: '~ invoice' }],
  ['～/src', { kind: 'files', path: '~/src' }],
  ['/', { kind: 'files', path: '/' }],
  ['/Users', { kind: 'files', path: '/Users' }],
  ['/usr/lo', { kind: 'files', path: '/usr/lo' }],
  ['/.ssh', { kind: 'files', path: '/.ssh' }],
  ['／Users', { kind: 'files', path: '/Users' }],
  ['/api/v1/users', { kind: 'files', path: '/api/v1/users' }],
];

/** Every `/` and `~` row of [`ALWAYS`]: the routes the Files switch takes away. */
const FILE_ROUTES = ALWAYS.filter(([, route]) => route.kind === 'files').map(([text]) => text);

describe('the Files switch (`files.enabled`)', () => {
  // Catches the switch being stored and not read by the router: off, `~/src` still listed folders
  // and asked Spotlight, so "Off, / and ~ are searched for like any other character" was false.
  it.each(FILE_ROUTES)('with files off, %j is searched for', (text) => {
    expect(routeField({ text, pasted: false, files: false })).toEqual({ kind: 'all' });
    expect(routeField({ text, pasted: true, files: false })).toEqual({ kind: 'all' });
  });

  // Catches the switch reaching the other prefixes: only `/` and `~` are the switch's.
  it('with files off, every other prefix routes as before', () => {
    for (const [text, route] of ALWAYS.filter(([, r]) => r.kind !== 'files')) {
      expect(routeField({ text, pasted: false, files: false })).toEqual(route);
    }
  });

  // Catches an inverted default: an install that never stored the key has Files on, as shipped.
  it('with files on, or never set, nothing changes', () => {
    for (const [text, route] of ALWAYS) {
      expect(routeField({ text, pasted: false, files: true })).toEqual(route);
      expect(routeField({ text, pasted: false })).toEqual(route);
    }
  });

  // Catches the sheet naming `/` and `~` while they are search text: a row that teaches a prefix
  // that does nothing (AGENTS.md §1.1).
  it('the help sheet names / and ~ only while files are on', () => {
    expect(prefixHelp({ ai: false, files: false }).map((s) => s.prefix)).toEqual(['>', '!', '=', '@', '␣', ';']);
    expect(prefixHelp({ ai: false, files: true }).map((s) => s.prefix)).toEqual(['>', '!', '=', '/', '~', '@', '␣', ';']);
    expect(prefixHelp({ ai: false }).map((s) => s.prefix)).toContain('~');
  });
});

describe('the never-a-prefix corpus', () => {
  it.each(NEVER_A_PREFIX)('%j is a plain search, typed', (text) => {
    expect(routeField({ text, pasted: false })).toEqual({ kind: 'all' });
  });

  it.each(NEVER_A_PREFIX)('%j makes no chip, typed one key at a time', (text) => {
    let prev = '';
    for (let i = 1; i <= text.length; i += 1) {
      const next = text.slice(0, i);
      // `>` and `!` alone *are* chips when typed — the corpus rows are the text a paste brings,
      // and pasted below. Typed, only the first keystroke of `>…` or `!…` could chip.
      if (!(prev === '' && (next === '>' || next === '!'))) expect(chipFromTyping({ prev, next, pasted: false })).toBeNull();
      prev = next;
    }
  });

  it.each(NEVER_A_PREFIX)('%j makes no chip and offers no scope, pasted', (text) => {
    expect(chipFromTyping({ prev: '', next: text, pasted: true })).toBeNull();
    expect(routeField({ text, pasted: true }).kind).not.toBe('scopes');
  });

  it('keeps # and : reserved — named, and routed to a plain search', () => {
    expect(RESERVED_SIGILS).toEqual(['#', ':']);
    for (const sigil of RESERVED_SIGILS) expect(routeField({ text: `${sigil}x`, pasted: false })).toEqual({ kind: 'all' });
  });
});

describe('the prefixes', () => {
  it.each(ALWAYS)('%j routes as its prefix says', (text, route) => {
    expect(routeField({ text, pasted: false })).toEqual(route);
  });

  it('routes `/`, `~`, `=` and `?` the same when pasted — only `>` and `@` need typing', () => {
    for (const [text, route] of ALWAYS) expect(routeField({ text, pasted: true })).toEqual(route);
  });

  it('reads full-width and Arabic forms as the plain characters, for reading a prefix only', () => {
    expect(plainSigils('？＞＝／～＠ｎｏｔｅｓ\u3000؟')).toBe('?>=/~@notes ?');
    expect(plainSigils('日本語')).toBe('日本語');
  });
});

describe('`@` and the scope words', () => {
  it('offers every scope word for `@` alone, in order', () => {
    const route = routeField({ text: '@', pasted: false });
    expect(route.kind).toBe('scopes');
    // `@settings` last, with its feature (0.4.0, stream FX-SS).
    expect(route.kind === 'scopes' && route.matches.map((m) => m.word)).toEqual(['clips', 'apps', 'notes', 'vault', 'cmd', 'shortcuts', 'calendar', 'boards', 'settings']);
  });

  it('narrows the offer as the word is typed, by the word or its other spelling', () => {
    const words = (text: string) => {
      const route = routeField({ text, pasted: false });
      return route.kind === 'scopes' ? route.matches.map((m) => m.word) : null;
    };
    expect(words('@n')).toEqual(['notes']);
    expect(words('@c')).toEqual(['clips', 'cmd', 'calendar']);
    // `@sh` is Shortcuts, not the shell: the shell's chip is `!`, and it has no scope word.
    expect(words('@sh')).toEqual(['shortcuts']);
    expect(words('@rem')).toEqual(['calendar']);
    expect(words('@note')).toEqual(['notes']);
    expect(words('@notes')).toEqual(['notes']);
    expect(words('@dibs')).toEqual(['cmd']);
    expect(words('＠ｎ')).toEqual(['notes']);
    expect(words('@media')).toBeNull();
    expect(words('@di')).toEqual(['cmd']);
    // `@boards` and its singular (stream BS, 0.4.0).
    expect(words('@b')).toEqual(['boards']);
    expect(words('@board')).toEqual(['boards']);
    // `@settings` and its other spellings, `@prefs` and `@preferences` (stream FX-SS, 0.4.0).
    expect(words('@se')).toEqual(['settings']);
    expect(words('@pref')).toEqual(['settings']);
  });

  it('prefix aliases accept Dibs and no name the app had before it', () => {
    // The app's own commands answer to `@dibs`. A name the app carried before 0.5.1 gets no alias:
    // the app is pre-release and owes no compatibility (AGENTS.md §0), and an alias kept "just in
    // case" is a second spelling of one scope for the next reader to wonder about.
    expect(scopeForWord('dibs')).toBe('dibs');
    expect(scopeForWord('Dibs')).toBe('dibs');
    // Spelt in two halves so that this assertion is the one place the old word appears as a scope.
    const former = ['mag', 'pie'].join('');
    expect(scopeForWord(former)).toBeNull();
    expect(scopeForWord('ataiva')).toBeNull();
    const words = (text: string) => {
      const route = routeField({ text, pasted: false });
      return route.kind === 'scopes' ? route.matches.map((m) => m.word) : null;
    };
    expect(words('@dib')).toEqual(['cmd']);
    expect(words(`@${former.slice(0, 4)}`)).toBeNull();
    expect(words('@ata')).toBeNull();
    expect(chipFromTyping({ prev: '@dibs', next: '@dibs ', pasted: false })).toEqual({ scope: 'dibs', origin: '@dibs' });
  });

  it('reads a whole word, singular or plural, as one scope — the nouns Ask attaches', () => {
    expect(scopeForWord('notes')).toBe('notes');
    expect(scopeForWord('note')).toBe('notes');
    expect(scopeForWord('Clip')).toBe('clips');
    expect(scopeForWord('apps')).toBe('apps');
    expect(scopeForWord('vault')).toBe('vault');
    expect(scopeForWord('cmd')).toBe('dibs');
    expect(scopeForWord('dibs')).toBe('dibs');
    expect(scopeForWord('settings')).toBe('settings');
    expect(scopeForWord('prefs')).toBe('settings');
    expect(scopeForWord('media')).toBeNull();
    expect(scopeMatches('x')).toEqual([]);
  });
});

describe('the scope registry', () => {
  /** A build in which the vault's feature has not landed: its word is known, its scope is not registered. */
  const noVault: ReadonlySet<FieldChipScope> = new Set<FieldChipScope>(['clips', 'apps', 'notes', 'dibs', 'shell']);

  it('offers a scope word only once its scope is registered — as a row, as a chip, and on the sheet', () => {
    // A word with no feature behind it would make a chip that shows nothing — the dead control
    // AGENTS.md §1.1 forbids — so until the feature registers, the word is only a search.
    expect(scopeMatches('v', noVault)).toEqual([]);
    expect(scopeForWord('vault', noVault)).toBeNull();
    expect(routeField({ text: '@v', pasted: false, scopes: noVault })).toEqual({ kind: 'all' });
    expect(routeField({ text: '@', pasted: false, scopes: noVault })).toMatchObject({
      kind: 'scopes',
      matches: [{ word: 'clips' }, { word: 'apps' }, { word: 'notes' }, { word: 'cmd' }],
    });
    expect(chipFromTyping({ prev: '@vault', next: '@vault ', pasted: false, scopes: noVault })).toBeNull();
    expect(chipFromTyping({ prev: '@notes', next: '@notes ', pasted: false, scopes: noVault })).toEqual({
      scope: 'notes',
      origin: '@notes',
    });
    const at = (scopes?: ReadonlySet<FieldChipScope>) =>
      prefixHelp({ ai: false, scopes }).find((row) => row.prefix === '@')?.detail;
    expect(at(noVault)).toBe('@clips @apps @notes @cmd');
  });

  it('registers every scope this build has a feature for, so nothing offered before is lost', () => {
    // The registry's default is today's whole list: the change is a seam, not a removal — and
    // `@shortcuts` and `@calendar` joined it with their features (0.3.0, stream M), and `@boards`
    // with its (0.4.0, stream BS), and `@settings` with System Settings (0.4.0, stream FX-SS).
    expect(offeredScopeWords().map((entry) => entry.word)).toEqual(['clips', 'apps', 'notes', 'vault', 'cmd', 'shortcuts', 'calendar', 'boards', 'settings']);
    expect(offeredScopeWords()).toEqual(SCOPE_WORDS);
    expect(prefixHelp({ ai: false }).find((row) => row.prefix === '@')?.detail).toBe(
      '@clips @apps @notes @vault @cmd @shortcuts @calendar @boards @settings',
    );
    for (const entry of SCOPE_WORDS) expect(REGISTERED_SCOPES.has(entry.scope)).toBe(true);
  });
});

describe('the chips typing makes', () => {
  it('makes the Dibs chip from `>` typed into an empty field — and nothing from a paste', () => {
    expect(chipFromTyping({ prev: '', next: '>', pasted: false })).toEqual({ scope: 'dibs', origin: '>' });
    expect(chipFromTyping({ prev: '', next: '＞', pasted: false })).toEqual({ scope: 'dibs', origin: '＞' });
    expect(chipFromTyping({ prev: '', next: '>', pasted: true })).toBeNull();
    expect(chipFromTyping({ prev: 'a', next: 'a>', pasted: false })).toBeNull();
  });

  it('makes the Shell chip from `!` typed into an empty field — never from a paste or after a space', () => {
    expect(chipFromTyping({ prev: '', next: '!', pasted: false })).toEqual({ scope: 'shell', origin: '!' });
    expect(chipFromTyping({ prev: '', next: '！', pasted: false })).toEqual({ scope: 'shell', origin: '！' });
    expect(chipFromTyping({ prev: '', next: '!', pasted: true })).toBeNull();
    expect(chipFromTyping({ prev: ' ', next: ' !', pasted: false })).toBeNull();
    expect(chipFromTyping({ prev: 'a', next: 'a!', pasted: false })).toBeNull();
    // The keystroke the shell takes before it is text (`useShell.onFieldKeyDown`).
    const key = { key: '!', metaKey: false, ctrlKey: false, altKey: false, composing: false };
    expect(opensShellChip('', key)).toBe(true);
    expect(opensShellChip(' ', key)).toBe(false);
    expect(opensShellChip('x', key)).toBe(false);
    expect(opensShellChip('', { ...key, metaKey: true })).toBe(false);
    expect(opensShellChip('', { ...key, composing: true })).toBe(false);
    expect(chipPrefix('shell', null)).toBe('!');
  });

  it('makes a scope chip when the space after a whole scope word is typed', () => {
    expect(chipFromTyping({ prev: '@notes', next: '@notes ', pasted: false })).toEqual({ scope: 'notes', origin: '@notes' });
    expect(chipFromTyping({ prev: '@note', next: '@note ', pasted: false })).toEqual({ scope: 'notes', origin: '@note' });
    expect(chipFromTyping({ prev: '@vault', next: '@vault ', pasted: false })).toEqual({ scope: 'vault', origin: '@vault' });
    expect(chipFromTyping({ prev: '@cmd', next: '@cmd ', pasted: false })).toEqual({ scope: 'dibs', origin: '@cmd' });
    expect(chipFromTyping({ prev: '＠ａｐｐｓ', next: '＠ａｐｐｓ\u3000', pasted: false })).toEqual({ scope: 'apps', origin: '＠ａｐｐｓ' });
  });

  it('makes none for a word that is not a scope, a paste, or a space that was not the last key', () => {
    expect(chipFromTyping({ prev: '@media', next: '@media ', pasted: false })).toBeNull();
    expect(chipFromTyping({ prev: '@notes', next: '@notes ', pasted: true })).toBeNull();
    expect(chipFromTyping({ prev: '', next: '@notes ', pasted: true })).toBeNull();
    expect(chipFromTyping({ prev: '@notes', next: '@notes', pasted: false })).toBeNull();
  });

  it('gives back the prefix typed for a chip, and for a ⌘ digit the word that would have made it', () => {
    expect(chipPrefix('notes', '@note')).toBe('@note');
    expect(chipPrefix('dibs', '>')).toBe('>');
    expect(chipPrefix('notes', null)).toBe('@notes');
    expect(chipPrefix('clips', null)).toBe('@clips');
    expect(chipPrefix('apps', null)).toBe('@apps');
  });
});

describe('the sheet, the hint line and the empty scope', () => {
  it('lists one row per prefix, with Ask first only while Ask AI is on — and 0.3.0’s rows where they were', () => {
    // `;` is 0.4.0's, so it goes last (final hunt 040 nit): put after `@`, it pushed `␣` down a
    // row, and a user who had learned the sheet's places found "Search as typed" moved.
    expect(prefixHelp({ ai: false }).map((s) => s.prefix)).toEqual(['>', '!', '=', '/', '~', '@', '␣', ';']);
    expect(prefixHelp({ ai: true }).map((s) => s.prefix)).toEqual(['? ', '>', '!', '=', '/', '~', '@', '␣', ';']);
    // What ↵ types for each — through the rules above, so `>`, `!` and `;` still make their chips.
    expect(prefixHelp({ ai: true }).map((s) => s.insert)).toEqual(['? ', '>', '!', '=', '/', '~', '@', ' ', ';']);
  });

  it('says that `;` typed first opens Snippets, which 0.3.0 searched for — and the row above it how to search for it', () => {
    // Upgrade #18: an upgrader typing `;` to find a `;` gets the Snippets chip now, by design.
    const rows = prefixHelp({ ai: false });
    expect(rows.find((row) => row.prefix === ';')?.detail).toBe('Typed first, opens Snippets — ;sig, or ;greet Sam');
    expect(rows.find((row) => row.prefix === '␣')?.detail).toBe('A leading space makes the whole text literal');
  });

  it('says the brief’s words', () => {
    // "Help", not "Shortcuts": that word is Apple's Shortcuts app, which `@shortcuts` will search.
    expect(HINT_LINE).toBe('⌘2 Clips · ⌘3 Apps · ⌘4 Notes · ⌘5 Ask · ! commands · ? help');
    expect(allPlaceholder({ apps: true })).toBe('Search clips, notes, apps… · ? for help');
    const line = emptyScopeLine('notes', 'x');
    expect(`${line.lead} — ${line.action}`).toBe("Nothing in Notes for 'x' — search everything (⌘1)");
    expect(emptyScopeLine('vault', '  ').lead).toBe('Nothing in Vault');
  });
});

describe('the placeholder and the launcher (`launcher.enabled`)', () => {
  // Catches the field still offering apps once Launch applications is off: a placeholder that
  // names a kind of result the field will never show (AGENTS.md §1.1, bug class 12).
  it('the placeholder names apps only while the launcher is on', () => {
    expect(allPlaceholder({ apps: true })).toContain('apps');
    expect(allPlaceholder({ apps: false })).toBe('Search clips and notes… · ? for help');
    expect(allPlaceholder({ apps: false })).not.toMatch(/apps/i);
  });
});
