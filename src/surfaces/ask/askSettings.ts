/**
 * The settings keys Ask reads and writes.
 *
 * Named here rather than spelled inline so the list of schema entries stream D
 * (or the orchestrator) has to append to `src-tauri/src/settings/schema.rs` is
 * one grep away. A preference is never hardcoded in a component — AGENTS.md
 * rule 7 — so "remember the last model" is a setting, not component state.
 */
export const ASK_SETTINGS = {
  /** Enum over provider ids. Chosen in ⌘M or with Settings › Ask's "Use this". */
  provider: 'ai.defaultProvider',
  /**
   * Text. Chosen in ⌘M or Settings › Ask. Empty — the shipped default — means "Dibs picks":
   * `recommendedModel` chooses from what the provider lists.
   */
  model: 'ai.defaultModel',
  /**
   * Text. The OpenAI-compatible endpoint. Read here only to know when the catalogue is stale:
   * that provider's models, and whether Dibs will call it at all, depend on the URL.
   */
  compatibleBaseUrl: 'ai.compatibleBaseUrl',
  /**
   * Text. The AWS profile Amazon Bedrock signs in with when no Bedrock API key is stored; blank
   * is `default`, as it is to the AWS CLI. Drawn in Bedrock's own row of Settings › Ask.
   */
  bedrockProfile: 'ai.bedrockProfile',
  /** Text. The Region Amazon Bedrock is called in; blank is the profile's own, else us-east-1. */
  bedrockRegion: 'ai.bedrockRegion',
  /**
   * Int. How much selected text may ride along as context before the chip shows
   * a truncation indicator and the send is clipped.
   */
  contextCharLimit: 'ai.contextCharLimit',
  /**
   * Bool. Whether the frontmost app's selection is offered *pre-attached*.
   *
   * The setting shipped and nothing read it — found by `tests/settings_coverage.rs`, which
   * exists for exactly this. Its label promises "offer the current selection as context", so a
   * user who turned it off still had their selection attached on every open: the control was
   * drawn, tooltipped, and inert.
   *
   * Note what it does and does not govern. Off means the chip is not attached *by default*;
   * ⌘⇧A still attaches it on request, and nothing is ever sent without being shown first
   * (spec §8.4). It is a default, not a capability gate.
   */
  attachSelectionAutomatically: 'ai.attachSelectionAutomatically',
  /** Bool, off by default. Whether Ask may search the user's clips and notes (`ai::tools`). */
  tools: 'ai.tools',
  /** Bool, on by default. Whether Ask offers, once, to turn look-ups on (`LookupOffer`). */
  offerLookups: 'ai.offerLookups',
  /** Bool, on by default. Whether each finished turn is kept for ⌘Y (`ai::kept`, Rust's reader). */
  keepHistory: 'ai.keepConversationHistory',
  /**
   * Hotkey, `Alt+Backspace` as shipped. The one delete chord the app has, so ⌘Y deletes a
   * conversation with the key the history deletes a clip with (`HistoryPanel`).
   */
  deleteHotkey: 'hotkey.delete',
} as const;

/**
 * The settings a provider's catalogue entry is read from besides its key. When one changes, the
 * cached catalogue describes a configuration that is no longer the one set — the models an
 * endpoint or a Region offers, whether a profile exists — so both listeners in the window
 * reload it (`reloadForSetting`).
 */
export const CATALOGUE_SETTINGS: readonly string[] = [
  ASK_SETTINGS.compatibleBaseUrl,
  ASK_SETTINGS.bedrockProfile,
  ASK_SETTINGS.bedrockRegion,
];

/**
 * The settings Settings › Ask draws inside a provider's own row, by provider id, rather than as
 * rows of their own: a profile and a Region mean nothing apart from the provider they sign in to.
 * One row of this table per provider that has any; the row draws them generically.
 */
export const PROVIDER_SETTINGS: Readonly<Record<string, readonly string[]>> = {
  bedrock: [ASK_SETTINGS.bedrockProfile, ASK_SETTINGS.bedrockRegion],
};

/**
 * Used until the setting exists. Chosen to be visibly a limit rather than
 * effectively unlimited: a chip claiming "will send 240,000 characters" is the
 * kind of thing spec §8.4 exists to prevent going unnoticed.
 */
export const CONTEXT_CHAR_LIMIT_FALLBACK = 8_000;

/** Read an int setting, falling back when it is absent or malformed. */
export function intSetting(settings: Record<string, unknown>, key: string, fallback: number): number {
  const raw = settings[key];
  const n = typeof raw === 'number' ? raw : Number(raw);
  return Number.isFinite(n) && n > 0 ? Math.floor(n) : fallback;
}

/**
 * Read a bool setting.
 *
 * `fallback` rather than `false`, because these keys mostly default to `true` in the schema and
 * a reader that treated "absent" as "off" would silently disable a feature during the window
 * before settings load — which looks exactly like the feature being broken.
 */
export function boolSetting(
  settings: Record<string, unknown>,
  key: string,
  fallback: boolean,
): boolean {
  const raw = settings[key];
  return typeof raw === 'boolean' ? raw : fallback;
}

/** Read a string setting, falling back when it is absent or not a string. */
export function stringSetting(settings: Record<string, unknown>, key: string): string | null {
  const raw = settings[key];
  return typeof raw === 'string' && raw.length > 0 ? raw : null;
}
