/**
 * A very small syntax highlighter for fenced code blocks in model answers.
 *
 * Why hand-rolled rather than a library: a full grammar engine (Shiki, Prism,
 * highlight.js) is 200KB–2MB of payload plus a WASM load, in a panel whose
 * entire promise is "under 300ms from keypress to blinking cursor" (spec §8.1).
 * What a chat answer needs is comments, strings, numbers and keywords told
 * apart — five token classes, not a parser. Anything more precise belongs in an
 * editor, not an overlay.
 *
 * Two properties matter more than coverage:
 *
 * 1. **It must not lie.** An unknown language yields one plain span rather than
 *    a guess, so nothing is ever coloured as if it were understood.
 * 2. **It must survive half a token.** Answers stream, so at any instant the
 *    code is truncated mid-string or mid-comment. Unterminated constructs run
 *    to the end of the input instead of throwing or resyncing wrongly, which is
 *    what stops the block from flickering between colourings as tokens land.
 */

export type SpanKind = 'plain' | 'comment' | 'string' | 'keyword' | 'number' | 'punct';

export interface Span {
  text: string;
  kind: SpanKind;
}

interface Grammar {
  lineComments: string[];
  blockComments: [string, string][];
  /** String delimiters, longest first so `"""` wins over `"`. */
  strings: string[];
  keywords: Set<string>;
  /** SQL is written in either case and means the same thing. */
  foldKeywordCase?: boolean;
}

const C_LIKE_COMMENTS = {
  lineComments: ['//'],
  blockComments: [['/*', '*/']] as [string, string][],
};

function words(list: string): Set<string> {
  return new Set(list.split(/\s+/).filter(Boolean));
}

const TS = words(`
  abstract as async await break case catch class const constructor continue debugger declare default
  delete do else enum export extends false finally for from function get if implements import in
  infer instanceof interface is keyof let new null of private protected public readonly return satisfies
  set static super switch symbol this throw true try type typeof undefined unique unknown var void
  while with yield any boolean never number object string
`);

const RUST = words(`
  as async await box break const continue crate dyn else enum extern false fn for if impl in let loop
  match mod move mut pub ref return self Self static struct super trait true type unsafe use where while
  bool char f32 f64 i8 i16 i32 i64 i128 isize str u8 u16 u32 u64 u128 usize String Vec Option Result
  Some None Ok Err
`);

const PYTHON = words(`
  and as assert async await break class continue def del elif else except False finally for from global
  if import in is lambda None nonlocal not or pass raise return True try while with yield match case
  self int str float bool list dict set tuple
`);

const SHELL = words(`
  if then elif else fi for while until do done case esac in function return exit local export readonly
  set unset shift source echo printf cd test true false
`);

const SQL = words(`
  select from where group by having order limit offset insert into values update set delete create table
  index view drop alter add primary key foreign references unique not null default distinct join left
  right inner outer full cross on as and or in like between is asc desc union all case when then else end
  with returning conflict do nothing count sum avg min max text integer real blob boolean timestamp
`);

const GO = words(`
  break case chan const continue default defer else fallthrough for func go goto if import interface map
  package range return select struct switch type var nil true false error string int int64 float64 bool byte
  rune make new len cap append
`);

const JAVA_LIKE = words(`
  abstract assert boolean break byte case catch char class const continue default do double else enum
  extends final finally float for goto if implements import instanceof int interface long native new
  package private protected public return short static strictfp super switch synchronized this throw
  throws transient try void volatile while true false null var record sealed yield
  auto bool constexpr delete explicit friend inline mutable namespace nullptr operator sizeof struct
  template typedef typename union unsigned using virtual
`);

const JSON_KEYWORDS = words('true false null');

const CSS_KEYWORDS = words(`
  important inherit initial unset none auto flex grid block inline absolute relative fixed sticky
  transparent currentColor var calc rgb rgba hsl oklch color-mix
`);

const GRAMMARS: Record<string, Grammar> = {
  typescript: { ...C_LIKE_COMMENTS, strings: ['"', "'", '`'], keywords: TS },
  json: { lineComments: [], blockComments: [], strings: ['"'], keywords: JSON_KEYWORDS },
  rust: { ...C_LIKE_COMMENTS, strings: ['"'], keywords: RUST },
  python: { lineComments: ['#'], blockComments: [], strings: ['"""', "'''", '"', "'"], keywords: PYTHON },
  shell: { lineComments: ['#'], blockComments: [], strings: ['"', "'"], keywords: SHELL },
  sql: { lineComments: ['--'], blockComments: [['/*', '*/']], strings: ["'", '"'], keywords: SQL, foldKeywordCase: true },
  go: { ...C_LIKE_COMMENTS, strings: ['"', '`'], keywords: GO },
  clike: { ...C_LIKE_COMMENTS, strings: ['"', "'"], keywords: JAVA_LIKE },
  css: { lineComments: [], blockComments: [['/*', '*/']], strings: ['"', "'"], keywords: CSS_KEYWORDS },
  toml: { lineComments: ['#'], blockComments: [], strings: ['"""', '"', "'"], keywords: words('true false') },
  yaml: { lineComments: ['#'], blockComments: [], strings: ['"', "'"], keywords: words('true false null yes no on off') },
};

/** Aliases as people actually write them after the opening fence. */
const ALIASES: Record<string, keyof typeof GRAMMARS> = {
  ts: 'typescript',
  tsx: 'typescript',
  typescript: 'typescript',
  js: 'typescript',
  jsx: 'typescript',
  javascript: 'typescript',
  mjs: 'typescript',
  cjs: 'typescript',
  json: 'json',
  jsonc: 'json',
  json5: 'json',
  rs: 'rust',
  rust: 'rust',
  py: 'python',
  python: 'python',
  sh: 'shell',
  bash: 'shell',
  zsh: 'shell',
  shell: 'shell',
  console: 'shell',
  sql: 'sql',
  go: 'go',
  golang: 'go',
  c: 'clike',
  h: 'clike',
  cpp: 'clike',
  'c++': 'clike',
  cc: 'clike',
  hpp: 'clike',
  java: 'clike',
  kotlin: 'clike',
  kt: 'clike',
  swift: 'clike',
  cs: 'clike',
  csharp: 'clike',
  css: 'css',
  scss: 'css',
  less: 'css',
  toml: 'toml',
  yaml: 'yaml',
  yml: 'yaml',
};

const IDENT_START = /[A-Za-z_$@]/;
const IDENT_REST = /[A-Za-z0-9_$-]/;
const DIGIT = /[0-9]/;
const NUM_REST = /[0-9a-fA-FxXoObB._]/;
const PUNCT = /[{}()[\].,;:!?=<>+\-*/%&|^~#\\'"`]/;

/** Normalise a fence's language tag; null when we have no grammar for it. */
export function grammarFor(lang: string | undefined): string | null {
  if (!lang) return null;
  const key = lang.trim().toLowerCase().split(/[\s:,]/)[0] ?? '';
  return ALIASES[key] ?? null;
}

/** True when a fence tag will actually be highlighted. */
export function canHighlight(lang: string | undefined): boolean {
  return grammarFor(lang) !== null;
}

/**
 * Tokenise `code` for display. Always returns spans whose `text` concatenates
 * back to exactly `code` — the block is a faithful copy of what the model said,
 * never a reformatting of it.
 */
export function highlight(code: string, lang?: string): Span[] {
  const name = grammarFor(lang);
  const grammar = name ? GRAMMARS[name] : undefined;
  if (!grammar) return code ? [{ text: code, kind: 'plain' }] : [];

  const out: Span[] = [];
  const n = code.length;
  let i = 0;

  const push = (text: string, kind: SpanKind): void => {
    if (!text) return;
    const last = out[out.length - 1];
    if (last && last.kind === kind) last.text += text;
    else out.push({ text, kind });
  };

  while (i < n) {
    const blockStart = grammar.blockComments.find(([open]) => code.startsWith(open, i));
    if (blockStart) {
      const [open, close] = blockStart;
      const found = code.indexOf(close, i + open.length);
      // Unterminated (still streaming) → run to the end rather than resync.
      const end = found === -1 ? n : found + close.length;
      push(code.slice(i, end), 'comment');
      i = end;
      continue;
    }

    const lineComment = grammar.lineComments.find((c) => code.startsWith(c, i));
    if (lineComment) {
      const nl = code.indexOf('\n', i);
      const end = nl === -1 ? n : nl;
      push(code.slice(i, end), 'comment');
      i = end;
      continue;
    }

    const delim = grammar.strings.find((d) => code.startsWith(d, i));
    if (delim) {
      const end = scanString(code, i, delim);
      push(code.slice(i, end), 'string');
      i = end;
      continue;
    }

    const ch = code[i] as string;

    if (IDENT_START.test(ch)) {
      let j = i + 1;
      while (j < n && IDENT_REST.test(code[j] as string)) j += 1;
      const word = code.slice(i, j);
      const probe = grammar.foldKeywordCase ? word.toLowerCase() : word;
      push(word, grammar.keywords.has(probe) ? 'keyword' : 'plain');
      i = j;
      continue;
    }

    if (DIGIT.test(ch)) {
      let j = i + 1;
      while (j < n && NUM_REST.test(code[j] as string)) j += 1;
      push(code.slice(i, j), 'number');
      i = j;
      continue;
    }

    if (PUNCT.test(ch)) {
      let j = i + 1;
      while (j < n && PUNCT.test(code[j] as string) && !startsAnyDelimiter(code, j, grammar)) j += 1;
      push(code.slice(i, j), 'punct');
      i = j;
      continue;
    }

    let j = i + 1;
    while (
      j < n &&
      !IDENT_START.test(code[j] as string) &&
      !DIGIT.test(code[j] as string) &&
      !PUNCT.test(code[j] as string)
    ) {
      j += 1;
    }
    push(code.slice(i, j), 'plain');
    i = j;
  }

  return out;
}

/** Stop a punctuation run before something that opens a string or comment. */
function startsAnyDelimiter(code: string, at: number, grammar: Grammar): boolean {
  return (
    grammar.strings.some((d) => code.startsWith(d, at)) ||
    grammar.lineComments.some((d) => code.startsWith(d, at)) ||
    grammar.blockComments.some(([open]) => code.startsWith(open, at))
  );
}

/** Index just past the closing delimiter, or the end of input if unterminated. */
function scanString(code: string, start: number, delim: string): number {
  let i = start + delim.length;
  while (i < code.length) {
    if (code[i] === '\\') {
      i += 2;
      continue;
    }
    if (code.startsWith(delim, i)) return i + delim.length;
    i += 1;
  }
  return code.length;
}
