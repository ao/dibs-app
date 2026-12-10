/**
 * One dial, and everything that has to move with it.
 *
 * These are arithmetic claims, so they are asserted as arithmetic. What makes them worth
 * pinning is that each number is a *relationship*: a body size in a row too short for it
 * is a cramped row, and a command field that ignores the text-size preference is the one
 * element on screen that does.
 */
import { describe, expect, it } from 'vitest';
import {
  DEFAULT_TEXT_SIZE,
  GLYPH_RATIO,
  ICON_RATIO,
  MAX_TEXT_SIZE,
  MIN_TEXT_SIZE,
  clampTextSize,
  textMetrics,
  textSizeStyle,
} from './textMetrics';

describe('the text size dial', () => {
  it('is clamped to the schema range, because a settings file is hand-editable', () => {
    expect(clampTextSize(4)).toBe(MIN_TEXT_SIZE);
    expect(clampTextSize(400)).toBe(MAX_TEXT_SIZE);
    expect(clampTextSize(Number.NaN)).toBe(DEFAULT_TEXT_SIZE);
    expect(clampTextSize(15.4)).toBe(15);
  });

  it('never lets a row get too small to hit with a pointer', () => {
    // The floor matters more than the ratio: this list is clicked as well as arrowed.
    for (let size = MIN_TEXT_SIZE; size <= MAX_TEXT_SIZE; size += 1) {
      expect(textMetrics(size).rowHeight).toBeGreaterThanOrEqual(36);
    }
  });

  it('keeps the row taller than the text it holds, at every size', () => {
    // The relationship the single dial exists to guarantee. Two independent settings could
    // be put into contradiction; a derivation cannot.
    for (let size = MIN_TEXT_SIZE; size <= MAX_TEXT_SIZE; size += 1) {
      const m = textMetrics(size);
      expect(m.rowHeight).toBeGreaterThan(m.text * 1.5);
    }
  });

  it('keeps ⌘ and ⌥ legible at the smallest size', () => {
    // Small text is mostly modifier glyphs, and a ratio would give 9px at 11px body.
    expect(textMetrics(MIN_TEXT_SIZE).small).toBeGreaterThanOrEqual(10);
  });
});

describe('the command field', () => {
  it('lands on 20px at the shipped default', () => {
    // The size every launcher worth copying uses for this field — Tinycast sets 20pt as
    // one of only two hand-set sizes in its entire design system.
    expect(textMetrics(DEFAULT_TEXT_SIZE).field).toBe(20);
  });

  it('is always clearly larger than body text', () => {
    // The point of the token. A field at body size reads as a form to fill in rather than
    // as a command line, which is the thing it is.
    for (let size = MIN_TEXT_SIZE; size <= MAX_TEXT_SIZE; size += 1) {
      const m = textMetrics(size);
      expect(m.field).toBeGreaterThan(m.text);
    }
  });

  it('grows with the preference rather than ignoring it', () => {
    expect(textMetrics(MAX_TEXT_SIZE).field).toBeGreaterThan(textMetrics(MIN_TEXT_SIZE).field);
  });

  it('stops growing before it crowds the first row', () => {
    // Past ~28px the field starts eating the list, and the list is what the field is for.
    expect(textMetrics(MAX_TEXT_SIZE).field).toBeLessThanOrEqual(28);
  });

  it('reaches the panel as a custom property, so no rule needs to know the setting exists', () => {
    const style = textSizeStyle(15) as Record<string, string>;
    expect(style['--dibs-field']).toBe('20px');
    expect(style['--dibs-text']).toBe('15px');
    expect(style['--dibs-row-height']).toBe('36px');
  });
});

/*
 * TKT-080: the tokens the stylesheet derives from the text size.
 *
 * A custom property's `var()` is resolved where the property is **declared** and inherited as
 * a length. `tokens.css` declares `--dibs-icon: calc(var(--dibs-text) * 1.6)` on `:root`, where
 * `--dibs-text` is the 13px fallback, so every row's slot was 20.8px at every setting of the dial —
 * `--dibs-text` set inline on the panel root never re-resolved it. Three comments and a Rust
 * assertion agreed that it tracked the dial, and no rendered test can see a size (jsdom applies
 * no stylesheet), so the claim is held against the stylesheet as text.
 */
declare const process: { cwd(): string };
const NODE_FS: string = 'node:fs';
const { readFileSync } = (await import(NODE_FS)) as {
  readFileSync(path: string, encoding: string): string;
};

/** `tokens.css`, comments stripped, with a positive control on the read (`appIcons.test.tsx`'s reason). */
function tokensCss(): string {
  const source = readFileSync(`${process.cwd()}/src/ui/tokens.css`, 'utf8');
  if (source.length < 1_000 || !source.includes('--dibs-icon')) {
    throw new Error(`src/ui/tokens.css did not read: ${source.length} bytes`);
  }
  return source.replace(/\/\*[\s\S]*?\*\//g, '');
}

/** Every `--dibs-*` declared in a `:root` block, with its value as written. */
function rootTokens(css: string): Map<string, string> {
  const out = new Map<string, string>();
  for (const block of css.matchAll(/:root\s*\{([^}]*)\}/g)) {
    for (const [, name, value] of (block[1] ?? '').matchAll(/(--dibs-[\w-]+)\s*:\s*([^;]+);/g)) {
      out.set(name as string, (value as string).trim());
    }
  }
  return out;
}

/** The one number in a declaration shaped like `pattern`, or a loud failure. */
function numberIn(value: string | undefined, pattern: RegExp, what: string): number {
  const found = value?.match(pattern)?.[1];
  if (found === undefined) throw new Error(`${what} is no longer ${pattern}: ${value}`);
  return Number(found);
}

describe('the tokens derived from the text size', () => {
  const ROOT = rootTokens(tokensCss());

  it('every :root token computed from the text size is re-emitted by the dial', () => {
    // TKT-080 Done-when 4: a token added to `:root` later, computed from `--dibs-text` and
    // forgotten here, is frozen at 13px on the panel — the defect, again — and fails this.
    const derived = [...ROOT].filter(([, value]) => value.includes('var(--dibs-text')).map(([name]) => name);
    // A positive control: the three that exist today. A parser that found none would pass below.
    expect(derived).toEqual(expect.arrayContaining(['--dibs-text-lg', '--dibs-icon', '--dibs-icon-glyph']));
    const emitted = Object.keys(textSizeStyle(DEFAULT_TEXT_SIZE));
    for (const name of derived) expect(emitted, `${name} is computed from --dibs-text in :root`).toContain(name);
  });

  it('the dial’s ratios are the stylesheet’s', () => {
    // One number, one home: the CSS keeps its `calc` as the fallback for windows that apply no
    // dial (stickies), so the two must state the same ratio or the slot jumps between them.
    expect(numberIn(ROOT.get('--dibs-icon'), /^calc\(var\(--dibs-text\) \* ([\d.]+)\)$/, '--dibs-icon')).toBe(ICON_RATIO);
    expect(numberIn(ROOT.get('--dibs-icon-glyph'), /^calc\(var\(--dibs-text\) \* ([\d.]+)\)$/, '--dibs-icon-glyph')).toBe(
      GLYPH_RATIO,
    );
    expect(ROOT.get('--dibs-text-lg')).toBe('calc(var(--dibs-text) + var(--dibs-space-xxs))');
    const step = numberIn(ROOT.get('--dibs-space-xxs'), /^([\d.]+)px$/, '--dibs-space-xxs');
    for (let size = MIN_TEXT_SIZE; size <= MAX_TEXT_SIZE; size += 1) {
      const m = textMetrics(size);
      expect(m.large - m.text).toBe(step);
    }
  });

  it('the slot is 17.6, 24 and 35.2 px at 11, 15 and 22', () => {
    // Review focus 2: both ends of the dial and the default. 24px at the default is the size
    // `tokens.css` always said it was; before this it was 20.8px everywhere.
    const slot = (size: number) => (textSizeStyle(size) as Record<string, string>)['--dibs-icon'];
    expect(slot(MIN_TEXT_SIZE)).toBe('17.6px');
    expect(slot(DEFAULT_TEXT_SIZE)).toBe('24px');
    expect(slot(MAX_TEXT_SIZE)).toBe('35.2px');
  });

  it('keeps a title one step above body at every size', () => {
    // `--dibs-text-lg`'s own reason: at the shipped 15px a "title" resolved at 13 + 2 was exactly
    // body size, and the hierarchy was gone.
    for (let size = MIN_TEXT_SIZE; size <= MAX_TEXT_SIZE; size += 1) {
      const style = textSizeStyle(size) as Record<string, string>;
      expect(parseFloat(style['--dibs-text-lg'] ?? '')).toBeGreaterThan(parseFloat(style['--dibs-text'] ?? ''));
    }
  });
});
