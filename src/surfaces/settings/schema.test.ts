import { describe, expect, it, vi } from 'vitest';
// The real schema, generated from `src-tauri/src/settings/schema.rs`. Testing
// against the fixture rather than against invented defs is the point: if Rust
// grows a kind this surface cannot render, these tests fail here rather than in
// front of a user.
import schemaFixture from '../../fixtures/settings-schema.json';
import { PROVIDER_SETTINGS } from '../ask/askSettings';
import {
  SECTION_ORDER,
  asBool,
  asInt,
  asString,
  asStringList,
  groupBySection,
  humanBytes,
  humanize,
  isEnabledBy,
  isTruthy,
  isWarning,
  matchesQuery,
  parseSchema,
  settingBlock,
  unitHint,
  zeroMeansUnlimited,
  type SettingDef,
} from './schema';

const DEFS = parseSchema(schemaFixture);

function def(key: string): SettingDef {
  const found = DEFS.find((d) => d.key === key);
  if (!found) throw new Error(`fixture has no '${key}'`);
  return found;
}

describe('parseSchema', () => {
  it('reads every entry of the shipped schema', () => {
    expect(DEFS).toHaveLength(schemaFixture.length);
  });

  it('covers all eight kinds, so no kind ships without a renderer', () => {
    const kinds = new Set(DEFS.map((d) => d.kind.type));
    expect([...kinds].sort()).toEqual([
      'bool',
      'color',
      'enum',
      'hotkey',
      'int',
      'longText',
      'stringList',
      'text',
    ]);
  });

  it('narrows a long text\'s limit off the wire', () => {
    expect(def('ai.aboutMe').kind).toEqual({ type: 'longText', maxChars: 2000 });
    const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
    expect(parseSchema([{ key: 'a.b', kind: { type: 'longText' }, section: 'General', label: 'x' }])).toEqual([]);
    warn.mockRestore();
  });

  it('narrows int bounds and enum variants off the wire', () => {
    expect(def('clipboard.historySize').kind).toEqual({ type: 'int', min: 0, max: 1000000 });
    expect(def('clipboard.searchMode').kind).toEqual({
      type: 'enum',
      variants: ['exact', 'fuzzy', 'regex', 'mixed'],
    });
  });

  it('skips an entry whose kind this build cannot render instead of blanking the window', () => {
    const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
    const parsed = parseSchema([
      { key: 'a.future', kind: { type: 'fileList' }, section: 'General', label: 'Later' },
      { key: 'a.now', kind: { type: 'bool' }, default: true, section: 'General', label: 'Now' },
    ]);
    expect(parsed.map((d) => d.key)).toEqual(['a.now']);
    expect(warn).toHaveBeenCalled();
    warn.mockRestore();
  });
});

describe('groupBySection', () => {
  it('orders sections by SECTION_ORDER', () => {
    const names = groupBySection(DEFS).map((g) => g.name);
    expect(names).toEqual(SECTION_ORDER.filter((s) => names.includes(s)));
  });

  it('puts a section the order list has never heard of last, not first', () => {
    const names = groupBySection([
      { ...def('general.launchAtLogin'), section: 'Experimental' },
      def('appearance.showFooter'),
      def('general.launchAtLogin'),
    ]).map((g) => g.name);
    expect(names).toEqual(['General', 'Appearance', 'Experimental']);
  });
});

describe('matchesQuery', () => {
  const historySize = def('clipboard.historySize');

  it('matches the prose label', () => {
    expect(matchesQuery(historySize, 'items to keep')).toBe(true);
  });

  it('matches the key, because that is how the setting is named everywhere else', () => {
    expect(matchesQuery(historySize, 'historysize')).toBe(true);
  });

  it('matches the section', () => {
    expect(matchesQuery(historySize, 'storage')).toBe(true);
  });

  it('requires every token, so two words narrow instead of widen', () => {
    expect(matchesQuery(historySize, 'storage keep')).toBe(true);
    expect(matchesQuery(historySize, 'storage launch')).toBe(false);
  });

  it('treats an empty query as no filter', () => {
    expect(DEFS.every((d) => matchesQuery(d, '   '))).toBe(true);
  });
});

/**
 * The two Ask settings Settings › Ask's provider list draws (`AiProviders`). A schema-side
 * flag would have been the other way to say it, and is the better one once `SettingDef` can
 * grow a field without every entry changing with it; until then the map is the honest version,
 * and these pin it to keys the schema really has.
 */
describe('settingBlock', () => {
  it('gives the provider, the model and Bedrock’s own two fields to the provider list, the folder to Settings › Sync, and nothing else', () => {
    // Bedrock's AWS profile and Region are drawn in Bedrock's row (`PROVIDER_SETTINGS`): a
    // profile name on a row of its own, away from the provider it signs in to, says nothing.
    const drawn = DEFS.filter((d) => settingBlock(d) !== null).map((d) => [d.key, settingBlock(d)]);
    expect(drawn).toEqual([
      ['ai.defaultProvider', 'aiProviders'],
      ['ai.defaultModel', 'aiProviders'],
      ['ai.bedrockProfile', 'aiProviders'],
      ['ai.bedrockRegion', 'aiProviders'],
      // And the sync folder to Settings › Sync's own row, which moves it only through Choose folder….
      ['sync.folder', 'syncFolder'],
    ]);
  });

  it('draws in a provider’s row exactly the settings the provider list gives a block', () => {
    // The other half of the map: a key in `PROVIDER_SETTINGS` that was not a block would be
    // drawn twice, once as a generic row; a block key no row draws would not be drawn at all.
    const inRows = Object.values(PROVIDER_SETTINGS).flat();
    for (const key of inRows) expect(settingBlock(def(key))).toBe('aiProviders');
    const blockOnly = DEFS.filter((d) => settingBlock(d) === 'aiProviders').map((d) => d.key);
    expect(blockOnly.filter((key) => !inRows.includes(key))).toEqual(['ai.defaultProvider', 'ai.defaultModel']);
  });

  it('lets a search for the words the list uses reach it', () => {
    // "A word a control's own copy uses must reach that control" (`matchesQuery`): the list
    // says "API key" on every row, and neither setting's label or tooltip does.
    expect(matchesQuery(def('ai.defaultProvider'), 'api key')).toBe(true);
    expect(matchesQuery(def('ai.defaultModel'), 'keychain')).toBe(true);
    expect(matchesQuery(def('ai.compatibleBaseUrl'), 'api key')).toBe(false);
  });
});

describe('requires', () => {
  it('is open for a setting with no dependency', () => {
    expect(isEnabledBy(def('general.launchAtLogin'), () => undefined)).toBe(true);
  });

  it('follows the named setting', () => {
    const dependent = def('appearance.highlightColor');
    expect(dependent.requires).toBe('appearance.highlightMatches');
    expect(isEnabledBy(dependent, () => true)).toBe(true);
    expect(isEnabledBy(dependent, () => false)).toBe(false);
  });

  it('does not treat a stringified "false" from a hand-edited store as on', () => {
    expect(isTruthy('false')).toBe(false);
    expect(isTruthy('')).toBe(false);
    expect(isTruthy(0)).toBe(false);
    expect(isTruthy([])).toBe(false);
    expect(isTruthy(['com.apple.Safari'])).toBe(true);
    expect(isTruthy(true)).toBe(true);
  });
});

describe('value coercion', () => {
  it('survives JSON round-tripping and hand-edited stores', () => {
    expect(asBool('true')).toBe(true);
    expect(asBool('false', true)).toBe(false);
    expect(asBool(undefined, true)).toBe(true);
    expect(asInt('450')).toBe(450);
    expect(asInt(4.7)).toBe(4);
    expect(asInt('nonsense', 999)).toBe(999);
    expect(asString(7, 'fallback')).toBe('fallback');
    expect(asStringList(['a', 2, 'b'])).toEqual(['a', 'b']);
    expect(asStringList('a')).toEqual([]);
  });
});

describe('presentation', () => {
  it('humanizes an enum variant without a per-variant string', () => {
    expect(humanize('lastCopiedAt')).toBe('Last copied at');
    expect(humanize('numberOfCopies')).toBe('Number of copies');
    expect(humanize('menuBarIcon')).toBe('Menu bar icon');
    expect(humanize('anthropic')).toBe('Anthropic');
  });

  it('keeps acronyms as acronyms', () => {
    expect(humanize('openai')).toBe('OpenAI');
    expect(humanize('urlHandler')).toBe('URL handler');
  });

  it('knows which ints treat zero as unlimited', () => {
    expect(zeroMeansUnlimited(def('clipboard.historySize').kind)).toBe(true);
    expect(zeroMeansUnlimited(def('clipboard.purgeAfterDays').kind)).toBe(true);
    // A preview width of 0 would hide the pane, not make it unlimited.
    expect(zeroMeansUnlimited(def('appearance.previewWidth').kind)).toBe(false);
  });

  it('gives the delete window a floor of one day, so no value of it means forever', () => {
    // DIBS-M55 criterion 5. Zero means forever on the neighbouring `clipboard.*` ints, and on
    // this one forever would mean a deleted clip's bytes are never released — so the floor
    // is the assertion, and lowering `min` to 0 "for consistency" fails here first.
    const window = def('clipboard.keepDeletedForDays');
    expect(window.kind).toEqual({ type: 'int', min: 1, max: 3650 });
    expect(zeroMeansUnlimited(window.kind)).toBe(false);
    expect(window.default).toBe(7);
  });

  it('scales a byte count the schema has to keep as an integer', () => {
    expect(humanBytes(2147483648)).toBe('2 GiB');
    expect(humanBytes(65536)).toBe('64 KiB');
    expect(unitHint(def('clipboard.maxTotalBytes'), 2147483648)).toBe('= 2 GiB');
    // Zero is "no limit" and gets the word, not a size.
    expect(unitHint(def('clipboard.maxTotalBytes'), 0)).toBeNull();
    expect(unitHint(def('clipboard.historySize'), 999)).toBeNull();
  });

  it('flags the settings whose tooltip is a risk, not a hint', () => {
    expect(isWarning(def('clipboard.concealedTypeExceptions'))).toBe(true);
    expect(isWarning(def('general.launchAtLogin'))).toBe(false);
  });

  it("the password-manager switch's tooltip is a warning shown inline", () => {
    // Off, Passwords' copies are recorded. The sentence that says so — and that they still never
    // sync — has to be read before the switch is turned off, not behind an ⓘ.
    expect(isWarning(def('clipboard.ignorePasswordManagers'))).toBe(true);
  });

  it('flags the capture exclusion, whose risk is the case it does not cover', () => {
    // The panel's AppKit sharing type does not stop a WebRTC screen share, and this control
    // shipped with `tooltip: None` — so the sentence that says so has to be on
    // screen rather than behind an ⓘ. Spelled out as its own test because the
    // reason differs from the other three: those are dangerous when switched on,
    // this one is misleading when left alone.
    expect(isWarning(def('privacy.excludeFromScreenCapture'))).toBe(true);
  });

  it('keeps the word a user searches for reachable without promising it', () => {
    // The label dropped "sharing" because the flag cannot keep that promise. It
    // keeps "shared screen", so a user looking for the screen-sharing control
    // still finds it — and finds it next to the sentence saying what it does not
    // do. Dropping the word outright would have answered "no such setting",
    // which is the other wrong answer.
    const capture = def('privacy.excludeFromScreenCapture');
    expect(matchesQuery(capture, 'share')).toBe(true);
    expect(matchesQuery(capture, 'screenshot')).toBe(true);
    expect(`${capture.label} ${capture.tooltip ?? ''}`).not.toContain('sharing');
  });

  it('still reaches a control by the word its OLD label used', () => {
    // The case the narrowing missed. The label used to read "Hide window from
    // screen recording and sharing"; it now reads "Hide the window from
    // screenshots, not from a shared screen", and "recording" survives only in
    // the tooltip. While the haystack was label + key + section, a user
    // searching for the word they remembered got "no such setting" — a copy fix
    // that was right about the promise and quietly wrong about discoverability.
    //
    // The two assertions are deliberately different shapes: a single token, and
    // a multi-token query, because matchesQuery requires EVERY token to hit and
    // "screen" and "recording" live in different sentences of the tooltip.
    const capture = def('privacy.excludeFromScreenCapture');
    expect(matchesQuery(capture, 'recording')).toBe(true);
    expect(matchesQuery(capture, 'screen recording')).toBe(true);
    // And the negative control, so this test cannot pass by the haystack having
    // become everything: a word in no field of this def must still miss.
    expect(matchesQuery(capture, 'frecency')).toBe(false);
  });
});
