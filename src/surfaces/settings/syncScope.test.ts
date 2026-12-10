/**
 * Settings › Sync's checklist offers what Rust lets sync, and only that.
 *
 * `syncScope.ts` copies two facts from `src-tauri/src/sync/local.rs` — `NEVER_SYNCED` and the
 * ignored-apps pair — and these tests read that file, so a key Rust stops syncing cannot stay a
 * choice here, and a choice here cannot name a setting Rust refuses.
 */
import { describe, expect, it } from 'vitest';
import schemaFixture from '../../fixtures/settings-schema.json';
import { asStringList, parseSchema } from './schema';
import { IGNORED_APPS_PAIR, NEVER_SYNCED, isChosen, isDefault, neverSynced, syncChoices, withChoice } from './syncScope';

declare const process: { cwd(): string };
const NODE_FS: string = 'node:fs';
const { readFileSync } = (await import(NODE_FS)) as { readFileSync(path: string, encoding: string): string };

const LOCAL_RS = readFileSync(`${process.cwd()}/src-tauri/src/sync/local.rs`, 'utf8');
const DEFS = parseSchema(schemaFixture);
const DEFAULTS = asStringList(DEFS.find((d) => d.key === 'sync.settings')!.default);

/** The string literals of `pub const NAME: &[&str] = &[ … ];` in `local.rs`. */
function rustList(name: string): string[] {
  const start = LOCAL_RS.indexOf(`pub const ${name}: &[&str] = &[`);
  if (start < 0) throw new Error(`local.rs has no ${name}: the read or the parse broke`);
  const body = LOCAL_RS.slice(start, LOCAL_RS.indexOf('];', start));
  return [...body.matchAll(/"([^"]*)"/g)].map((m) => m[1]!);
}

/** The value of `pub const NAME: &str = "…";` in `local.rs`. */
function rustStr(name: string): string {
  const found = new RegExp(`pub const ${name}: &str = "([^"]*)";`).exec(LOCAL_RS);
  if (!found) throw new Error(`local.rs has no ${name}`);
  return found[1]!;
}

describe('the rule, as Rust has it', () => {
  it('never offers what local::NEVER_SYNCED holds, entry for entry', () => {
    const rust = rustList('NEVER_SYNCED');
    // A positive control on the parse: the list is not empty and holds a prefix and a whole key.
    expect(rust).toContain('hotkey.');
    expect(rust).toContain('general.launchAtLogin');
    expect([...NEVER_SYNCED]).toEqual(rust);
  });

  it('treats the ignored apps and their switch as Rust’s one pair', () => {
    expect([...IGNORED_APPS_PAIR]).toEqual([rustStr('IGNORED_APPS'), rustStr('IGNORED_APPS_INVERTED')]);
    expect(rustStr('IGNORED_APPS_PAIR')).toBe(IGNORED_APPS_PAIR.join('+'));
  });

  it('defaults to local::DEFAULT_SYNCED_SETTINGS, the schema’s own default', () => {
    expect([...DEFAULTS].sort()).toEqual(rustList('DEFAULT_SYNCED_SETTINGS').sort());
    expect(DEFAULTS.filter(neverSynced)).toEqual([]);
  });
});

describe('the choices', () => {
  const choices = syncChoices(DEFS);
  const offered = choices.flatMap((c) => c.keys);

  it('offers every setting that can sync once, and none that cannot', () => {
    const syncable = DEFS.map((d) => d.key).filter((key) => !neverSynced(key));
    expect([...offered].sort()).toEqual([...syncable].sort());
    expect(new Set(offered).size).toBe(offered.length);
    for (const key of ['general.launchAtLogin', 'hotkey.surface.clipboard', 'ai.enabled', 'shell.enabled', 'sync.enabled', 'vault.path']) {
      expect(offered).not.toContain(key);
    }
  });

  it('shows the pair as one choice, by the list’s label, with the switch’s', () => {
    const pair = choices.filter((c) => c.keys.some((k) => IGNORED_APPS_PAIR.includes(k)));
    expect(pair).toHaveLength(1);
    expect(pair[0]!.keys).toEqual([...IGNORED_APPS_PAIR]);
    expect(pair[0]!.label).toBe('Never capture from these applications');
    expect(pair[0]!.with).toBe('Treat the list as an allowlist instead');
  });

  it('counts the pair chosen when either half is listed, as Policy::syncs_setting does', () => {
    const pair = choices.find((c) => c.keys.length === 2)!;
    expect(isChosen(pair, ['clipboard.ignoredAppsInverted'])).toBe(true);
    expect(isChosen(pair, ['clipboard.ignoredApps'])).toBe(true);
    expect(isChosen(pair, ['appearance.textSize'])).toBe(false);
  });

  it('turns the pair on and off whole, and leaves every other entry where it was', () => {
    const pair = choices.find((c) => c.keys.length === 2)!;
    const stored = ['hotkey.pin', 'clipboard.ignoredAppsInverted', 'some.futureKey', 'appearance.textSize'];
    expect(withChoice(stored, pair, false)).toEqual(['hotkey.pin', 'some.futureKey', 'appearance.textSize']);
    expect(withChoice(['appearance.textSize'], pair, true)).toEqual(['appearance.textSize', ...IGNORED_APPS_PAIR]);
  });

  it('knows the shipped list in any order', () => {
    expect(isDefault([...DEFAULTS].reverse(), DEFAULTS)).toBe(true);
    expect(isDefault(DEFAULTS.slice(1), DEFAULTS)).toBe(false);
    expect(isDefault([...DEFAULTS, 'general.showInStatusBar'], DEFAULTS)).toBe(false);
  });
});
