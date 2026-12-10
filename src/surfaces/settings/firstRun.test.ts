import { describe, expect, it } from 'vitest';
// The real schema, generated from `src-tauri/src/settings/schema.rs`: a first-run choice is only
// honest if the switch it draws is one Rust ships and reads.
import schemaFixture from '../../fixtures/settings-schema.json';
import { FIRST_RUN_KEYS, askKeepsLine, clipboardLine, firstRunDefs, isFirstRunKey } from './firstRun';
import { humanBytes, parseSchema, type SettingDef } from './schema';

const DEFS = parseSchema(schemaFixture);
const CAP_KEY = 'clipboard.maxTotalBytes';
const PM_KEY = 'clipboard.ignorePasswordManagers';

describe('the first-run choices', () => {
  // Catches a choice whose key was renamed or never added in Rust: the card would draw nothing
  // for it, or a switch that writes a key nothing reads.
  it('every first-run key is a boolean the schema ships', () => {
    for (const key of FIRST_RUN_KEYS) {
      const def = DEFS.find((d) => d.key === key);
      expect(def, key).toBeDefined();
      expect(def?.kind.type, key).toBe('bool');
    }
  });

  // Catches a card drawn in schema order (Ask before Launch applications, say) rather than the
  // order the table names — the table is the one place that order lives.
  it('the order is the one the card draws', () => {
    expect(firstRunDefs(DEFS).map((d) => d.key)).toEqual([...FIRST_RUN_KEYS]);
  });

  // Catches a row drawn with an empty label for a key a build's schema does not carry.
  it('a key the schema lacks is skipped, not drawn empty', () => {
    const without = DEFS.filter((d) => d.key !== 'ai.enabled');
    expect(firstRunDefs(without).map((d) => d.key)).toEqual(FIRST_RUN_KEYS.filter((k) => k !== 'ai.enabled'));
  });

  // Review M3: the card shows each tooltip outright, and on the card "below" is the next switch —
  // Ask AI's said "only if you turn on look-ups below", which is true only in Settings › Ask.
  it('no first-run tooltip points at a place on the page it is not on', () => {
    for (const def of firstRunDefs(DEFS)) expect(def.tooltip ?? '', def.key).not.toMatch(/\bbelow\b/i);
  });

  // Catches the card's setter widening to `string`: the Tour must not be able to write the flag
  // that decides whether it is shown (`TourPane.tsx`'s NOTE), and the type is what stops it.
  it('the Tour cannot be handed its own flag', () => {
    expect(isFirstRunKey('general.showTourOnLaunch')).toBe(false);
    expect(isFirstRunKey('clipboard.maxTotalBytes')).toBe(false);
    for (const key of FIRST_RUN_KEYS) expect(isFirstRunKey(key)).toBe(true);
  });
});

describe('the clipboard line', () => {
  // Catches a cap written into the copy rather than read from the setting: a user who lowered it
  // to 1 GiB, or set it to 0, would be told the wrong size by the card that claims to tell them.
  it('the clipboard line states the cap the history has', () => {
    expect(clipboardLine({ [CAP_KEY]: 2147483648 }, DEFS)).toContain('2 GiB');
    expect(clipboardLine({ [CAP_KEY]: 1073741824 }, DEFS)).toContain('1 GiB');
    const unlimited = clipboardLine({ [CAP_KEY]: 0 }, DEFS);
    expect(unlimited).toContain('no size limit');
    expect(unlimited).not.toMatch(/GiB|MiB/);
    // Unset reads the schema's own default — whatever figure Rust ships, not one written here.
    const cap = DEFS.find((d) => d.key === CAP_KEY) as SettingDef;
    expect(clipboardLine({}, DEFS)).toContain(humanBytes(cap.default as number));
  });

  // Review M1: before the schema answers (the Tour paints while Settings loads), or when it cannot
  // be read, the cap is not known — and "with no size limit" would be a claim about it. No line.
  it('says nothing about the cap until it is known', () => {
    expect(clipboardLine({}, [])).toBeNull();
    expect(clipboardLine({ [CAP_KEY]: 'not a number' }, [])).toBeNull();
    // A stored value is known without the schema — here with the password managers' switch stored
    // off, so the line has no switch to name (the caveat below).
    expect(clipboardLine({ [CAP_KEY]: 1073741824, [PM_KEY]: false }, [])).toContain('1 GiB');
    expect(clipboardLine({ [CAP_KEY]: 0, [PM_KEY]: false }, [])).toContain('no size limit');
  });

  // Catches the line saying "Always on" about a feature it then describes as optional.
  it('says the clipboard is always on', () => {
    expect(clipboardLine({}, DEFS)).toMatch(/^Always on\./);
  });
});

// The owner's decision (2026-11-05, the bug hunt's F4-4): "Everything you copy, kept" over-claims
// while a password manager's copies are refused, which they are as shipped.
describe("the clipboard line's password-manager caveat", () => {
  const pm = () => DEFS.find((d) => d.key === PM_KEY) as SettingDef;

  // Catches the line claiming everything is kept while those copies are refused, or naming the
  // switch by words of its own rather than the schema's.
  it("says a password manager's copies are not kept, and where that is set", () => {
    expect(pm().default).toBe(true);
    const caveat = `Everything you copy, kept, except a password manager's (Settings › ${pm().section} › ${pm().label})`;
    expect(clipboardLine({ [CAP_KEY]: 2147483648 }, DEFS)).toBe(
      `Always on. ${caveat} — up to 2 GiB, then the oldest make room, never one you pinned or put on a board.`,
    );
    expect(clipboardLine({ [CAP_KEY]: 0 }, DEFS)).toBe(`Always on. ${caveat}, with no size limit.`);
    expect(clipboardLine({}, DEFS)).toContain(caveat);
  });

  // Catches the caveat staying once the switch is off: those copies are then kept like any other.
  it('drops it once the switch is off', () => {
    expect(clipboardLine({ [PM_KEY]: false }, DEFS)).toMatch(/^Always on\. Everything you copy, kept — up to /);
    expect(clipboardLine({ [PM_KEY]: false }, DEFS)).not.toContain('password');
  });

  // Catches a line that claims everything is kept, or names no place, when the schema cannot say
  // where the switch is.
  it('says nothing while the switch is on and the schema does not have it', () => {
    expect(clipboardLine({ [CAP_KEY]: 1073741824 }, [])).toBeNull();
    expect(clipboardLine({}, DEFS.filter((d) => d.key !== PM_KEY))).toBeNull();
  });
});

describe("Ask's kept-conversations line", () => {
  const KEEP_KEY = 'ai.keepConversationHistory';
  const keep = () => DEFS.find((d) => d.key === KEEP_KEY) as SettingDef;

  // Catches the card naming what Dibs keeps for clips and saying nothing of Ask's conversations,
  // which a fresh install keeps the moment Ask is on (the schema's default, not one written here).
  it('names the conversations Ask keeps by default, where, and the setting that stops it', () => {
    expect(keep().default).toBe(true);
    const line = askKeepsLine({}, DEFS);
    expect(line).toContain('kept on this Mac, never synced');
    // The bug hunt: what is attached is kept too (`ai::kept`), and so the card says.
    expect(line).toContain('each question, what you attached to it, and its answer');
    // The setting as the hub shows it: its own section and label, read from the schema, with "›" as
    // the tooltip above it writes a place in Settings.
    expect(line).toContain(`Settings › ${keep().section} › ${keep().label}`);
  });

  // Catches the line staying after the user turned keeping off: the card would claim a keeping
  // that no longer happens.
  it('says nothing once keeping is off', () => {
    expect(askKeepsLine({ [KEEP_KEY]: false }, DEFS)).toBeNull();
    expect(askKeepsLine({ [KEEP_KEY]: true }, DEFS)).not.toBeNull();
  });

  // Catches a line drawn for a build whose schema has no such setting (nothing to name, nothing to stop).
  it('says nothing for a schema without the setting', () => {
    expect(askKeepsLine({}, DEFS.filter((d) => d.key !== KEEP_KEY))).toBeNull();
  });
});
