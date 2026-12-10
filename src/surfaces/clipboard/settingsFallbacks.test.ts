import { describe, expect, it } from 'vitest';

import schema from '../../fixtures/settings-schema.json';
import { FIRST_RUN_KEYS } from '../settings/firstRun';
import { CLIPBOARD_SETTING_FALLBACKS } from './settings';

/**
 * The panel's fallback table against the schema it mirrors.
 *
 * `CLIPBOARD_SETTING_FALLBACKS` is what the hub believes before `get_settings` answers, and
 * `src/fixtures/settings-schema.json` is generated from `schema.rs` by `cargo test`. They are
 * two copies of one number (AGENTS.md §2, "one number, one home"), so the copy is checked.
 *
 * Scoped to `ai.enabled` rather than the whole table, because the whole table does not agree
 * today: `appearance.highlightColor` falls back to `''` where the schema ships `#1E40AF`.
 * That is reported rather than fixed here — whether `''` means "the theme's accent" on
 * purpose is a question for whoever owns that row, and a blanket test would make it this
 * change's decision.
 */
describe('the Ask AI switch, before the backend answers', () => {
  it('falls back to the schema default, which is off', () => {
    const shipped = schema.find((def) => def.key === 'ai.enabled');
    expect(shipped, 'ai.enabled is missing from the generated schema fixture').toBeDefined();
    expect(shipped?.default).toBe(false);
    // A `true` here would draw "⌘⇧A ask AI" and offer conversation rows for the frame
    // before `get_settings` resolves, on an install that never turned AI on.
    expect(CLIPBOARD_SETTING_FALLBACKS['ai.enabled']).toBe(shipped?.default);
  });
});

/**
 * The first-run card's switches (`settings/firstRun.ts`), each read by this panel. A fallback that
 * disagreed with the schema would draw the field without `/` and `~`, say, for the frame before
 * `get_settings` answers — the feature appearing to vanish on every launch (spec 0.5.0 §3).
 */
describe('the first-run switches, before the backend answers', () => {
  const panelReads = FIRST_RUN_KEYS.filter((key) => key in CLIPBOARD_SETTING_FALLBACKS);
  it.each(panelReads)('%s falls back to the schema default', (key) => {
    const shipped = schema.find((def) => def.key === key);
    expect(shipped, `${key} is missing from the generated schema fixture`).toBeDefined();
    expect(CLIPBOARD_SETTING_FALLBACKS[key as keyof typeof CLIPBOARD_SETTING_FALLBACKS]).toBe(shipped?.default);
  });
  // Catches the list above going empty — a filter that matched nothing would make it vacuous.
  it('covers the switches the panel reads', () => {
    expect(panelReads).toEqual(expect.arrayContaining(['launcher.enabled', 'files.enabled', 'stickies.enabled']));
  });
});
