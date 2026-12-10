/**
 * A command drawn so that every character in it can be seen — safety rule 1, "nothing runs
 * without ↵ on a fully visible command".
 *
 * A one-line field hides a second line, and a pasted line can carry characters that change what
 * it means without changing how it looks: a bidi override reverses the text around it (Trojan
 * Source, CVE-2021-42574), a zero-width space splits `curl` into two words, a control character
 * moves the cursor. The Run row and the preview draw the command through [`visibleSegments`], so
 * each of those is a mark the user can see, named in its tooltip.
 *
 * The set is the one Rust counts (`shell::classify::is_hidden`), so the number the preview says
 * and the marks it draws agree — `visible.test.ts` holds them to the same examples.
 *
 * **Padding shows too.** Forty spaces push the rest of a line past the edge of a field; a run of
 * [`BLANK_RUN`] or more blanks after the first word is drawn as one mark saying how many
 * (`␣×40`), the length Rust calls out (`classify::BLANK_RUN`), and [`commandFacts`] says how long
 * the whole command is and how many lines it has, so nothing can sit past the end unremarked.
 */

/** Blanks in a row, after the first non-blank, from which they are drawn as one counted mark. */
export const BLANK_RUN = 8;

export type VisibleSegment =
  | { readonly kind: 'text'; readonly text: string }
  /** A line break: drawn as `↵` and then a real break, so a second line cannot hide. */
  | { readonly kind: 'newline' }
  | { readonly kind: 'tab' }
  /** [`BLANK_RUN`] or more spaces and tabs in a row: drawn as one mark with the count. */
  | { readonly kind: 'blanks'; readonly count: number }
  /** A character that would not otherwise show. `mark` is what is drawn; `name` says what it is. */
  | { readonly kind: 'hidden'; readonly mark: string; readonly name: string; readonly code: number };

/** Names for the format characters, by code point. */
const NAMED: Readonly<Record<number, readonly [mark: string, name: string]>> = {
  0x00ad: ['SHY', 'soft hyphen'],
  0x061c: ['ALM', 'Arabic letter mark'],
  0x180e: ['MVS', 'Mongolian vowel separator'],
  0x200b: ['ZWSP', 'zero-width space'],
  0x200c: ['ZWNJ', 'zero-width non-joiner'],
  0x200d: ['ZWJ', 'zero-width joiner'],
  0x200e: ['LRM', 'left-to-right mark'],
  0x200f: ['RLM', 'right-to-left mark'],
  0x202a: ['LRE', 'left-to-right embedding'],
  0x202b: ['RLE', 'right-to-left embedding'],
  0x202c: ['PDF', 'pop directional formatting'],
  0x202d: ['LRO', 'left-to-right override'],
  0x202e: ['RLO', 'right-to-left override — the text after it is drawn backwards'],
  0x2060: ['WJ', 'word joiner'],
  0x2061: ['FA', 'invisible function application'],
  0x2062: ['IT', 'invisible times'],
  0x2063: ['IS', 'invisible separator'],
  0x2064: ['IP', 'invisible plus'],
  0x2066: ['LRI', 'left-to-right isolate'],
  0x2067: ['RLI', 'right-to-left isolate'],
  0x2068: ['FSI', 'first strong isolate'],
  0x2069: ['PDI', 'pop directional isolate'],
  0xfeff: ['BOM', 'byte order mark (zero-width no-break space)'],
};

/** Whether `code` is one of the characters Rust's `is_hidden` counts. */
export function isHidden(code: number): boolean {
  return (
    (code >= 0x00 && code <= 0x08) ||
    (code >= 0x0b && code <= 0x1f) ||
    (code >= 0x7f && code <= 0x9f) ||
    (code >= 0x200b && code <= 0x200f) ||
    (code >= 0x202a && code <= 0x202e) ||
    (code >= 0x2060 && code <= 0x2064) ||
    (code >= 0x2066 && code <= 0x2069) ||
    code === 0x061c ||
    code === 0xfeff ||
    code === 0x00ad ||
    code === 0x180e
  );
}

function hiddenSegment(code: number): VisibleSegment {
  const named = NAMED[code];
  if (named) return { kind: 'hidden', mark: named[0], name: named[1], code };
  if (code <= 0x1f) {
    // The Control Pictures block draws C0 as ␀…␟, which is what a terminal's "show invisibles" does.
    return { kind: 'hidden', mark: String.fromCodePoint(0x2400 + code), name: `control character ${hex(code)}`, code };
  }
  if (code === 0x7f) return { kind: 'hidden', mark: '␡', name: 'delete (DEL)', code };
  return { kind: 'hidden', mark: hex(code), name: `control character ${hex(code)}`, code };
}

function hex(code: number): string {
  return `U+${code.toString(16).toUpperCase().padStart(4, '0')}`;
}

/** The command as segments to draw: text runs, line breaks, tabs and marked hidden characters. */
export function visibleSegments(command: string): VisibleSegment[] {
  const out: VisibleSegment[] = [];
  let text = '';
  let blanks = '';
  let started = false;
  const flush = () => {
    if (text !== '') out.push({ kind: 'text', text });
    text = '';
  };
  const flushBlanks = () => {
    if (blanks === '') return;
    if (started && blanks.length >= BLANK_RUN) {
      flush();
      out.push({ kind: 'blanks', count: blanks.length });
    } else {
      for (const b of blanks) {
        if (b === '\t') {
          flush();
          out.push({ kind: 'tab' });
        } else {
          text += b;
        }
      }
    }
    blanks = '';
  };
  for (const ch of command) {
    const code = ch.codePointAt(0) ?? 0;
    if (ch === ' ' || ch === '\t') {
      blanks += ch;
      continue;
    }
    flushBlanks();
    if (ch !== '\n' && ch !== '\r') started = true;
    if (ch === '\n') {
      flush();
      out.push({ kind: 'newline' });
    } else if (ch === '\t') {
      flush();
      out.push({ kind: 'tab' });
    } else if (isHidden(code)) {
      flush();
      out.push(hiddenSegment(code));
    } else {
      text += ch;
    }
  }
  flushBlanks();
  flush();
  return out;
}

/** How long the command is and how many lines it has — said beside it, so nothing hides past its end. */
export function commandFacts(command: string): { readonly characters: number; readonly lines: number; readonly text: string } {
  const characters = [...command].length;
  const lines = command === '' ? 1 : command.replace(/\n$/, '').split('\n').length;
  const text = `${characters} character${characters === 1 ? '' : 's'}${lines > 1 ? ` · ${lines} lines` : ''}`;
  return { characters, lines, text };
}

/** How many characters in `command` would not show — the same count as `ShellVerdict.hiddenChars`. */
export function hiddenCount(command: string): number {
  let n = 0;
  for (const ch of command) if (isHidden(ch.codePointAt(0) ?? 0)) n += 1;
  return n;
}

/** The command on one line, every hidden character spelled — for a row title or a tooltip. */
export function visibleOneLine(command: string): string {
  return visibleSegments(command)
    .map((s) => {
      switch (s.kind) {
        case 'text':
          return s.text;
        case 'newline':
          return ' ↵ ';
        case 'tab':
          return '⇥';
        case 'blanks':
          return `⟦␣×${s.count}⟧`;
        case 'hidden':
          return `⟦${s.mark}⟧`;
      }
    })
    .join('');
}
