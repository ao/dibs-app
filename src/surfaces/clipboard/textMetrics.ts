/**
 * One dial for text size, and everything that has to move with it.
 *
 * ## Why a derivation and not four settings
 *
 * "the font overall should probably be bigger, and customizable as well." The obvious
 * shape — a font-size setting — is a trap on its own, because a bigger font in a fixed
 * 44px row is a cramped row, and a row height setting beside it is two numbers a user can
 * put into contradiction. So there is one setting and everything else is computed here.
 *
 * ## Why it must be computed in JavaScript rather than in CSS
 *
 * `VirtualList` needs the row height as a **number**: it windows the list by multiplying
 * an index by a pixel height, and a CSS variable is not readable from that arithmetic
 * without a layout round trip. The row height and the CSS token therefore cannot be
 * allowed to disagree, and the only way to guarantee that is to have one of them produce
 * the other — so this module returns both the number and the custom properties, from the
 * same expression. That is the rule the old `const ROW_HEIGHT = 44` comment stated and
 * could not enforce, because it was a constant beside a token rather than a derivation.
 */

/** The shipped default, mirroring `appearance.textSize` in `settings/schema.rs`. */
export const DEFAULT_TEXT_SIZE = 15;

/** The schema's range. Clamped here too, because a settings file is hand-editable. */
export const MIN_TEXT_SIZE = 11;
export const MAX_TEXT_SIZE = 22;

/**
 * The leading slot's width as a multiple of body text: `--dibs-icon` in `tokens.css`. 24px at the
 * shipped 15px, which is the row height (36) less `--dibs-space-sm` above and below.
 */
export const ICON_RATIO = 1.6;
/** A line glyph's drawn size inside that slot: `--dibs-icon-glyph`. Smaller on purpose. */
export const GLYPH_RATIO = 0.9;
/** A title's step above body: `--dibs-space-xxs`, the `+` in `--dibs-text-lg`. */
const LARGE_STEP = 2;

export interface TextMetrics {
  /** Body text, in px. */
  readonly text: number;
  /** Hints, badges, counts. */
  readonly small: number;
  /** A single list row, in px — the number `VirtualList` multiplies. */
  readonly rowHeight: number;
  /**
   * The command field, in px.
   *
   * Deliberately much larger than body text. The field is the one element the user is
   * always looking at and always typing into, and at body size it reads as a *form* — a
   * thing you fill in — rather than as a command line. Spotlight, Alfred, Raycast and
   * Tinycast all set it far above their row text (Tinycast: 20 pt against a 13 pt row,
   * and it is one of only two hand-set sizes in its whole design system).
   *
   * Scaled from `text` rather than fixed at 20, because `appearance.textSize` is a
   * preference and a field that ignored it would be the one thing on screen that did.
   */
  readonly field: number;
  /** The leading slot, in px — `--dibs-icon`, `text × ICON_RATIO`. */
  readonly icon: number;
  /** A line glyph's drawn size in the slot, in px — `--dibs-icon-glyph`, `text × GLYPH_RATIO`. */
  readonly glyph: number;
  /** One step above body: a sheet's or a note's title, in px — `--dibs-text-lg`. */
  readonly large: number;
}

/**
 * Everything that follows from one text size.
 *
 * The row height is `text × 2.4`, rounded, floored at 36. The ratio comes from the
 * shipped pair: 13px text in a 44px row is 3.38, which is *loose* — that row was sized
 * for a two-line layout it never got. 2.4 keeps a comfortable 15px row at 36px and lets a
 * user who wants maximum density drop to 11px and get 36 rather than 26, which would be
 * too tight to click. The floor matters more than the ratio: a row under about 36px is
 * hard to hit with a pointer, and this list is clicked as well as arrowed.
 */
export function textMetrics(size: number): TextMetrics {
  const text = clampTextSize(size);
  return {
    text,
    // Two px down, not a ratio: at 11px a ratio would give 9px, which is below the size
    // at which Inter's hinting keeps ⌘ and ⌥ legible — and those glyphs are most of what
    // the small text is *for*.
    small: Math.max(10, text - 2),
    rowHeight: Math.max(36, Math.round(text * 2.4)),
    // ×1.35, so the shipped 15px default lands on 20px — the size every launcher worth
    // copying uses for this field — and a user who raises the text size gets a field that
    // grows with it. Capped, because past about 28px the field starts to crowd the first
    // row on a 475px-tall panel, and the list is what the field is *for*.
    field: Math.min(28, Math.round(text * 1.35)),
    // To a hundredth of a pixel, so 11 × 0.9 is `9.9px` and not a binary fraction's tail.
    icon: hundredths(text * ICON_RATIO),
    glyph: hundredths(text * GLYPH_RATIO),
    large: text + LARGE_STEP,
  };
}

function hundredths(px: number): number {
  return Math.round(px * 100) / 100;
}

export function clampTextSize(size: number): number {
  if (!Number.isFinite(size)) return DEFAULT_TEXT_SIZE;
  return Math.min(MAX_TEXT_SIZE, Math.max(MIN_TEXT_SIZE, Math.round(size)));
}

/**
 * The custom properties to put on the panel root.
 *
 * Applied inline rather than written into `tokens.css`, for the same reason
 * `highlightColorStyle` is: the value is a preference read at runtime, and a stylesheet
 * cannot see it. Everything else in the CSS keeps reading `--dibs-text`, so no rule needs to
 * know this setting exists.
 *
 * **Every token `tokens.css` computes from `--dibs-text` is emitted here too** — the slot, its
 * glyph and the title size (TKT-080). A custom property's `var()` is resolved where the
 * property is *declared* and inherited as a length, so `:root`'s
 * `--dibs-icon: calc(var(--dibs-text) * 1.6)` was resolved once against the 13px fallback, and
 * `--dibs-text` set on this element never reached it: the slot was 20.8px and a title 15px at
 * every setting of the dial. Declared on the same element as `--dibs-text`, they follow it.
 * `textMetrics.test.ts` fails if a token is added to `:root` from `--dibs-text` and not here.
 */
export function textSizeStyle(size: number): React.CSSProperties {
  const metrics = textMetrics(size);
  return {
    '--dibs-text': `${metrics.text}px`,
    '--dibs-text-sm': `${metrics.small}px`,
    '--dibs-row-height': `${metrics.rowHeight}px`,
    '--dibs-field': `${metrics.field}px`,
    '--dibs-icon': `${metrics.icon}px`,
    '--dibs-icon-glyph': `${metrics.glyph}px`,
    '--dibs-text-lg': `${metrics.large}px`,
  } as React.CSSProperties;
}
