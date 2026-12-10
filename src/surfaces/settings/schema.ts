/**
 * The settings schema, as `get_settings_schema` puts it on the wire.
 *
 * Maccy has ~60 preferences and this app has to reach parity with all of them
 * (spec §7.3). Sixty hand-written controls is where parity quietly dies, so
 * this surface is a loop over `SettingDef` — spec §5.3 — and adding a
 * preference costs one appended entry in `src-tauri/src/settings/schema.rs`
 * and nothing here at all.
 *
 * Everything in this module is therefore *derivation*, never per-key data:
 * grouping, ordering, label prettying, search matching, and the `requires`
 * predicate. The two deliberate exceptions are `WARNING_KEYS` and `BLOCKS` — see
 * their comments.
 *
 * The types mirror `SettingDefDto` / `setting_kind_to_json` in
 * `src-tauri/src/ipc/commands.rs`. They are hand-written rather than generated
 * because the DTO's `kind` is an untyped `serde_json::Value` on the Rust side,
 * so ts-rs has nothing to narrow; `parseSchema` below is what keeps the two
 * honest, and it fails loudly per entry rather than rendering `undefined`.
 */

export type SettingKind =
  | { readonly type: 'bool' }
  | { readonly type: 'int'; readonly min: number; readonly max: number }
  | { readonly type: 'enum'; readonly variants: readonly string[] }
  | { readonly type: 'text' }
  | { readonly type: 'hotkey' }
  | { readonly type: 'stringList' }
  | { readonly type: 'color' }
  /** Several lines, up to `maxChars` characters (code points, as Rust's `chars()` counts). */
  | { readonly type: 'longText'; readonly maxChars: number };

export type SettingKindName = SettingKind['type'];

export interface SettingDef {
  readonly key: string;
  readonly kind: SettingKind;
  readonly default: unknown;
  readonly section: string;
  readonly label: string;
  readonly tooltip: string | null;
  /** Render only while this other key holds a truthy value. */
  readonly requires: string | null;
}

/**
 * Section order.
 *
 * Not alphabetical, and not schema order: it runs from "what the app is" to
 * "what the app does", which is how System Settings reads. A section the
 * schema grows later still renders — it lands after these, in schema order —
 * so a new section is never invisible just because this list is stale.
 *
 * The one field's sources sit together after the keys that reach them: Search (answers, live
 * answers, by meaning and text in images), Ask, Obsidian, Shell (`!`), then Shortcuts and Calendar &
 * Reminders. What is kept and how it
 * looks follow; recall's page addresses are under Privacy, beside what capture keeps out.
 */
export const SECTION_ORDER: readonly string[] = [
  'General',
  'Hotkeys',
  // Sync across your Macs (`src-tauri/src/sync/`): 0.4.0's headline, so near the top.
  'Sync',
  'Search',
  'Ask',
  'Obsidian',
  // `!` commands (`src-tauri/src/shell/`): the field's fourth source, and off until chosen.
  'Shell',
  // The mini apps (`src-tauri/src/shortcuts/`, `src-tauri/src/agenda/`): more of the field's
  // sources, so beside the shell.
  'Shortcuts',
  'Calendar & Reminders',
  // Boards and snippets (`src-tauri/src/snippets/`): the date and time `{date}` and `{time}` paste.
  'Snippets',
  'Appearance',
  'Storage',
  'Privacy',
  'Behavior',
];

/**
 * Settings whose tooltip is a *warning* rather than a hint, and so is shown
 * inline and emphasised instead of hidden behind a disclosure.
 *
 * This is presentation metadata, not a default value, so it does not violate
 * "never hardcode a preference in a component" (AGENTS rule 7) — but it does
 * belong in `SettingDef` as a `severity` field, and the stream report asks for
 * exactly that. Until then, one line per genuinely dangerous setting is the
 * honest version: each of these can silently stop the privacy gate from
 * protecting the user, and spec §15.5.5 requires the UI to "state the risk
 * plainly".
 */
const WARNING_KEYS: ReadonlySet<string> = new Set([
  // Bypasses password-manager filtering for the listed apps (spec §15.5.5).
  'clipboard.concealedTypeExceptions',
  // Off, copies from Passwords and the other password managers are recorded (spec 0.5.0 §6.2).
  'clipboard.ignorePasswordManagers',
  // Inverts the ignore list: everything *not* listed stops being captured.
  'clipboard.ignoredAppsInverted',
  // Destructive, and takes pinned items with it.
  'clipboard.clearHistoryOnQuit',
  // The one entry here whose risk is what it does *not* do. The panel's AppKit
  // sharing type keeps the window out of `screencapture` and legacy CoreGraphics
  // and nothing else — WebRTC bypasses it (`00-meta/decisions.md`) — so the tooltip
  // is where a user learns the call they are on can still see the panel. Behind an
  // ⓘ that is a sentence nobody reads, and this control shipped with no tooltip at
  // all, which is exactly how its label came to be believed.
  'privacy.excludeFromScreenCapture',
  // Commands run with Dibs's privacy grants — whatever the user allowed Dibs, a command
  // can use too. That has to be read before the switch is on, not behind an ⓘ.
  'shell.enabled',
]);

/** Whether this setting's tooltip carries a risk the user must see up front. */
export function isWarning(def: SettingDef): boolean {
  return WARNING_KEYS.has(def.key);
}

/** A bespoke block that draws some settings in place of their generic rows. */
export type SettingBlock = 'aiProviders' | 'syncFolder';

/**
 * Settings drawn by a block of their own rather than one generic row each.
 *
 * `ai.defaultProvider` and `ai.defaultModel` mean nothing apart from the provider list they
 * choose from: four segments and a free-text field could not say which provider had a key,
 * offer the models a provider actually lists, or reach a key at all — the user could not
 * "see that i have an api key setup or not" (`AiProviders.tsx`). The settings stay schema
 * entries, validated and persisted like any other; only their drawing moves.
 *
 * Presentation metadata, like `WARNING_KEYS`, and it belongs in `SettingDef` for the same
 * reason. Here because a new `SettingDef` field changes all sixty entries in
 * `settings/schema.rs`, a serialised path several streams append to at once; one map in this
 * file changes nothing they touch.
 */
const BLOCKS: ReadonlyMap<string, SettingBlock> = new Map([
  ['ai.defaultProvider', 'aiProviders'],
  ['ai.defaultModel', 'aiProviders'],
  // Amazon Bedrock's own fields, drawn in its row (`PROVIDER_SETTINGS`).
  ['ai.bedrockProfile', 'aiProviders'],
  ['ai.bedrockRegion', 'aiProviders'],
  // The folder sync goes through: Settings › Sync's Choose folder… and Use iCloud Drive draw and
  // set it (`SyncSettingsRow`), through `sync_set_folder`, which asks first where a move would
  // leave other Macs or this Mac's copy behind. A raw text row went through `set_setting`, past
  // the question and the word left for the other Macs (ff2-life2, from ui-sync-polish).
  ['sync.folder', 'syncFolder'],
]);

/**
 * The words a block's own copy uses, so a search for them reaches it. The provider list says
 * "API key" on every row, and neither setting's label or tooltip does (`matchesQuery`).
 */
const BLOCK_TERMS: Readonly<Record<SettingBlock, string>> = {
  aiProviders: 'API key Keychain',
  syncFolder: 'Choose folder… iCloud Drive',
};

/** Which block draws this setting, or `null` for the generic row. */
export function settingBlock(def: SettingDef): SettingBlock | null {
  return BLOCKS.get(def.key) ?? null;
}

// ---------------------------------------------------------------------------
// Parsing
// ---------------------------------------------------------------------------

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function parseKind(raw: unknown): SettingKind | null {
  if (!isRecord(raw)) return null;
  switch (raw.type) {
    case 'bool':
    case 'text':
    case 'hotkey':
    case 'stringList':
    case 'color':
      return { type: raw.type };
    case 'int':
      if (typeof raw.min !== 'number' || typeof raw.max !== 'number') return null;
      return { type: 'int', min: raw.min, max: raw.max };
    case 'longText':
      if (typeof raw.maxChars !== 'number' || raw.maxChars <= 0) return null;
      return { type: 'longText', maxChars: raw.maxChars };
    case 'enum': {
      if (!Array.isArray(raw.variants)) return null;
      const variants = raw.variants.filter((v): v is string => typeof v === 'string');
      if (variants.length !== raw.variants.length) return null;
      return { type: 'enum', variants };
    }
    default:
      return null;
  }
}

/**
 * Narrow the wire payload to `SettingDef[]`, dropping anything malformed.
 *
 * A kind this build does not understand is a *new renderer we owe the user*,
 * not a reason to blank the whole window — so unknown entries are skipped and
 * named on the console, and the other 37 settings still work.
 */
export function parseSchema(raw: unknown): SettingDef[] {
  if (!Array.isArray(raw)) return [];
  const defs: SettingDef[] = [];
  for (const entry of raw) {
    if (!isRecord(entry) || typeof entry.key !== 'string') continue;
    const kind = parseKind(entry.kind);
    if (!kind) {
      console.warn(
        `[settings] no renderer for '${entry.key}' (kind ${JSON.stringify(entry.kind)}). ` +
          'Add one in src/surfaces/settings/controls/.',
      );
      continue;
    }
    defs.push({
      key: entry.key,
      kind,
      default: entry.default,
      section: typeof entry.section === 'string' ? entry.section : 'General',
      label: typeof entry.label === 'string' ? entry.label : entry.key,
      tooltip: typeof entry.tooltip === 'string' ? entry.tooltip : null,
      requires: typeof entry.requires === 'string' ? entry.requires : null,
    });
  }
  return defs;
}

// ---------------------------------------------------------------------------
// Grouping and search
// ---------------------------------------------------------------------------

export interface SettingSection {
  readonly name: string;
  readonly defs: readonly SettingDef[];
}

/** Group by `section`, ordered by `SECTION_ORDER`, unknown sections last. */
export function groupBySection(defs: readonly SettingDef[]): SettingSection[] {
  const groups = new Map<string, SettingDef[]>();
  for (const def of defs) {
    const bucket = groups.get(def.section);
    if (bucket) bucket.push(def);
    else groups.set(def.section, [def]);
  }

  const rank = (name: string): number => {
    const i = SECTION_ORDER.indexOf(name);
    return i === -1 ? SECTION_ORDER.length : i;
  };

  return [...groups.entries()]
    .map(([name, sectionDefs]) => ({ name, defs: sectionDefs }))
    .sort((a, b) => rank(a.name) - rank(b.name));
}

/**
 * Filter predicate for the search box: label, key, section and tooltip, all
 * tokens required.
 *
 * The key is in the haystack on purpose — "historySize" is how this setting is
 * discussed in the issue tracker and in the schema, so a user who knows the
 * key should not have to guess the prose label.
 *
 * The tooltip is in the haystack because leaving it out made a correct copy fix
 * unfindable. `privacy.excludeFromScreenCapture` was labelled "Hide window from
 * screen recording and sharing" and narrowed to "Hide the window from
 * screenshots, not from a shared screen", which is honest — the flag cannot keep
 * the recording half. "Recording" moved into the tooltip, and with the tooltip
 * out of the haystack a user searching Settings for the word they remember got
 * "no such setting". **A word a control's own copy uses must reach that
 * control.** Narrowing a promise is allowed; narrowing what is findable is a
 * different change, and nothing had asked for it.
 */
export function matchesQuery(def: SettingDef, query: string): boolean {
  const q = query.trim().toLowerCase();
  if (q === '') return true;
  const block = settingBlock(def);
  const haystack =
    `${def.label} ${def.key} ${def.section} ${def.tooltip ?? ''} ${block ? BLOCK_TERMS[block] : ''}`.toLowerCase();
  return q.split(/\s+/).every((token) => haystack.includes(token));
}

// ---------------------------------------------------------------------------
// `requires`
// ---------------------------------------------------------------------------

/**
 * Truthiness for a settings value.
 *
 * Deliberately not bare `Boolean`, so a value of the wrong shape cannot reveal a
 * dependent control that does not apply. Rust's `get_settings` no longer sends a
 * hand-edited `"false"` for a bool — `Settings::effective` reports a bool override
 * that is not a bool as its default, which is what Rust honours — so the string
 * branch matters only to a double that passes values through.
 */
export function isTruthy(value: unknown): boolean {
  if (typeof value === 'boolean') return value;
  if (typeof value === 'number') return value !== 0;
  if (typeof value === 'string') return value !== '' && value !== 'false';
  if (Array.isArray(value)) return value.length > 0;
  return Boolean(value);
}

/** Whether `def`'s `requires` gate is open, given a value lookup. */
export function isEnabledBy(def: SettingDef, valueOf: (key: string) => unknown): boolean {
  if (def.requires === null) return true;
  return isTruthy(valueOf(def.requires));
}

// ---------------------------------------------------------------------------
// Value coercion
// ---------------------------------------------------------------------------

export function asBool(value: unknown, fallback = false): boolean {
  if (typeof value === 'boolean') return value;
  if (value === 'true') return true;
  if (value === 'false') return false;
  return fallback;
}

export function asInt(value: unknown, fallback = 0): number {
  const n = typeof value === 'number' ? value : Number(value);
  return Number.isFinite(n) ? Math.trunc(n) : fallback;
}

export function asString(value: unknown, fallback = ''): string {
  return typeof value === 'string' ? value : fallback;
}

export function asStringList(value: unknown): string[] {
  return Array.isArray(value) ? value.filter((v): v is string => typeof v === 'string') : [];
}

// ---------------------------------------------------------------------------
// Presentation helpers
// ---------------------------------------------------------------------------

/**
 * Word fixes for `humanize`. Acronyms only — anything longer belongs in the
 * schema's `label`, where translators can reach it.
 */
const GLOSSARY: Record<string, string> = {
  ai: 'AI',
  api: 'API',
  html: 'HTML',
  id: 'ID',
  json: 'JSON',
  openai: 'OpenAI',
  rtf: 'RTF',
  url: 'URL',
  utf8: 'UTF-8',
};

/** `'lastCopiedAt'` → `'Last copied at'`; `'openai'` → `'OpenAI'`. */
export function humanize(token: string): string {
  const words = token
    .replace(/([a-z0-9])([A-Z])/g, '$1 $2')
    .replace(/[._-]+/g, ' ')
    .trim()
    .split(/\s+/)
    .filter((w) => w !== '');
  if (words.length === 0) return token;

  return words
    .map((word, i) => {
      const lower = word.toLowerCase();
      const known = GLOSSARY[lower];
      if (known) return known;
      return i === 0 ? lower.charAt(0).toUpperCase() + lower.slice(1) : lower;
    })
    .join(' ');
}

/**
 * Whether `0` means "no limit" for this int.
 *
 * Derived from `min === 0` rather than from a key list: an int that legitimately
 * accepts zero as a *quantity* would have a different floor, and every `min: 0`
 * int in the schema documents zero as unlimited/forever in its tooltip
 * (`historySize`, `maxTotalBytes`, `purgeAfterDays`). The number field uses
 * this to show the word instead of a bare, confusing `0`.
 */
export function zeroMeansUnlimited(kind: SettingKind, key?: string): boolean {
  return kind.type === 'int' && kind.min === 0 && (key === undefined || !ZERO_IS_A_SIZE.has(key));
}

/**
 * The one `min: 0` int whose zero is a size, not "no limit": `sync.maxBlobBytes`. Sync keeps back
 * every clipboard type larger than it (`sync::local::content_of`, `f.size > max_blob_bytes`), so 0
 * sends no content at all — and a "No limit" box that stored 0 said the opposite of what it did.
 */
const ZERO_IS_A_SIZE: ReadonlySet<string> = new Set(['sync.maxBlobBytes']);

const UNITS = ['bytes', 'KiB', 'MiB', 'GiB', 'TiB'] as const;

/** `2147483648` → `'2 GiB'`. */
export function humanBytes(n: number): string {
  if (!Number.isFinite(n) || n <= 0) return '0 bytes';
  let value = n;
  let unit = 0;
  while (value >= 1024 && unit < UNITS.length - 1) {
    value /= 1024;
    unit += 1;
  }
  const rounded = value >= 100 || Number.isInteger(value) ? Math.round(value) : Number(value.toFixed(1));
  return `${rounded} ${UNITS[unit]}`;
}

/**
 * The hint line under a control, or `null`.
 *
 * A byte count is unreadable as a raw integer, and the schema deliberately
 * keeps it an int (validated in Rust) rather than a formatted string. Keys that
 * end in `Bytes` therefore get a scaled echo of what they currently mean. The
 * suffix is a schema-wide naming convention, not a per-key exception.
 */
export function unitHint(def: SettingDef, value: unknown): string | null {
  if (def.kind.type !== 'int' || !/bytes$/i.test(def.key)) return null;
  const n = asInt(value, -1);
  if (n <= 0) return null;
  return `= ${humanBytes(n)}`;
}
