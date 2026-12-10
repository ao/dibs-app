/**
 * The cached provider catalogue.
 *
 * `list_ai_providers` asks every configured provider for its model list over the
 * network, on every call, and caches nothing — the backend says so explicitly and
 * leaves caching to the caller. So this is the caller, and it is the only module
 * that calls `listProviders`.
 *
 * ## Why module scope rather than component state
 *
 * The Ask window is created at startup and kept warm (spec §8.1): it is shown and
 * hidden, not mounted and unmounted. A cache in `useState` would therefore look
 * like it worked — one fetch per mount, and there is only ever one mount — while
 * actually being a cache with no eviction and no way for `set_ai_key` to
 * invalidate it. At module scope the lifetime is explicit, `invalidate()` is a
 * function call rather than a re-render, and a second consumer (the ⌘M picker, a
 * future settings panel in this same webview) shares the one fetch.
 *
 * ## The three rules
 *
 * 1. **Concurrent callers share one round trip.** The in-flight promise is the
 *    cache entry, so the mount and an arrival on screen firing together is one
 *    request, not two. Whichever a fresh Ollama race would otherwise have lost.
 * 2. **A mutation invalidates.** Adding or deleting a key changes both
 *    `keyStored` and the model list, so `setKeyAndReload` and `deleteKeyAndReload`
 *    exist rather than leaving that to each caller's memory. Rust announces the same
 *    change as `ai:providers-changed`, and a listener here hears its own change too —
 *    `reloadAfterProvidersChanged` joins the reload already under way rather than
 *    asking every provider a second time.
 * 3. **Freshness has a ceiling, not a floor.** A local model server started after
 *    Dibs must eventually appear without a restart, so entries expire; but a
 *    panel opened four times in ten seconds must not send four rounds of provider
 *    traffic, so they expire on a timer rather than per open.
 * 4. **Read for Settings only while Settings › Ask is on screen** (`openProviderSettings`).
 *    That is Amazon Bedrock's settings, whose row says whether its AWS profile exists — so
 *    Rust may read `~/.aws` for it then, and otherwise only once Bedrock is the provider in use.
 *    Ask is on by default where Apple's model answers, and the Ask tab reads this at launch.
 */
import { deleteAiKey, listProviders, setAiKey } from './askIpc';
import type { AiProviderInfo } from './types';

/**
 * How long a catalogue is considered fresh.
 *
 * Two minutes: long enough that opening and closing the panel repeatedly costs
 * nothing, short enough that "I just started Ollama" is fixed by waiting rather
 * than by restarting Dibs — and ⌘M's own refresh covers the impatient case.
 */
export const CATALOGUE_TTL_MS = 120_000;

interface Entry {
  /** The in-flight or settled fetch. Shared, so concurrent callers coalesce. */
  pending: Promise<AiProviderInfo[]>;
  /** When it was started. A rejected fetch is dropped, so this only ages hits. */
  startedAt: number;
  /**
   * Read for Settings › Ask: Bedrock's row says whether its profile exists. One read for Ask
   * does not say, so Settings does not take it; Ask takes either.
   */
  forSettings: boolean;
}

let entry: Entry | null = null;

/** How many views of Settings › Ask are on screen (`openProviderSettings`). */
let settingsOnScreen = 0;

/**
 * Settings › Ask is on screen: until the returned function is called, every read is for it.
 *
 * Counted rather than a flag, so a second view closing does not end the first's; the closer is
 * idempotent, so an effect's cleanup run twice cannot close another view's.
 */
export function openProviderSettings(): () => void {
  settingsOnScreen += 1;
  let open = true;
  return () => {
    if (!open) return;
    open = false;
    settingsOnScreen -= 1;
  };
}

/** Test seam. `Date.now` is enough in production and needs no injection. */
function now(): number {
  return Date.now();
}

/**
 * The catalogue, from cache when it is fresh.
 *
 * `force` bypasses the TTL — what a mutation and an explicit "refresh" use. A
 * rejection is never cached: the next caller retries rather than inheriting a
 * failure for two minutes.
 */
export function loadProviderCatalogue(options: { force?: boolean } = {}): Promise<AiProviderInfo[]> {
  const forSettings = settingsOnScreen > 0;
  const fresh = entry !== null && now() - entry.startedAt < CATALOGUE_TTL_MS;
  const enough = entry !== null && (entry.forSettings || !forSettings);
  if (!options.force && entry && fresh && enough) return entry.pending;

  const pending = listProviders({ forSettings });
  const created: Entry = { pending, startedAt: now(), forSettings };
  entry = created;
  // Only clear our own entry: a later force-reload may already have replaced it,
  // and dropping that would turn one failure into a second unnecessary request.
  pending.catch(() => {
    if (entry === created) entry = null;
  });
  return pending;
}

/** Drop the cache. The next `loadProviderCatalogue` refetches. */
export function invalidateProviderCatalogue(): void {
  entry = null;
}

/** True when the cache is empty or past its TTL — what Ask checks each time it is shown. */
export function catalogueIsStale(): boolean {
  return entry === null || now() - entry.startedAt >= CATALOGUE_TTL_MS;
}

/**
 * The reload a key change made in this webview is running, while it runs.
 *
 * `set_ai_key` announces `ai:providers-changed`, and the announcement reaches this webview as
 * well as every other: Settings › Ask and the Ask tab share one, and both listen. Without this
 * the one change cost two rounds of provider traffic — the caller's own reload, and the
 * listener's.
 */
let keyChange: Promise<AiProviderInfo[]> | null = null;

/**
 * Run a key change, then reload the catalogue it produces.
 *
 * `keyChange` is set *before* the change runs — it runs a microtask from now — because Rust's
 * announcement can arrive before the command's own reply does.
 */
function changeKey(change: () => Promise<void>): Promise<AiProviderInfo[]> {
  const reloaded = Promise.resolve().then(async () => {
    await change();
    invalidateProviderCatalogue();
    return loadProviderCatalogue({ force: true });
  });
  keyChange = reloaded;
  const settle = () => {
    if (keyChange === reloaded) keyChange = null;
  };
  reloaded.then(settle, settle);
  return reloaded;
}

/**
 * Store a key and return the catalogue it produces.
 *
 * One function because the two steps are never correct apart: a key that is
 * stored but not reloaded leaves `configured: false` in front of the user, which
 * reads as "it did not work" and blocks the very send they added the key for.
 *
 * `key` is not retained here, and not logged. It goes to `set_ai_key` and out of
 * scope.
 */
export function setKeyAndReload(provider: string, key: string): Promise<AiProviderInfo[]> {
  return changeKey(() => setAiKey(provider, key));
}

/** Forget a key and return the catalogue that leaves — `setKeyAndReload`'s other half. */
export function deleteKeyAndReload(provider: string): Promise<AiProviderInfo[]> {
  return changeKey(() => deleteAiKey(provider));
}

/**
 * The catalogue after `ai:providers-changed`.
 *
 * A change this webview made is already being reloaded by the call that made it, so that
 * reload is the answer. One made anywhere else — another window, a future CLI — invalidates
 * and refetches.
 */
export function reloadAfterProvidersChanged(): Promise<AiProviderInfo[]> {
  if (keyChange !== null) return keyChange;
  invalidateProviderCatalogue();
  return loadProviderCatalogue({ force: true });
}

/** The refetch the last catalogue setting's change started, keyed by the setting and its value. */
let settingChange: { change: string; pending: Promise<AiProviderInfo[]> } | null = null;

/**
 * The catalogue after `key` — one of `CATALOGUE_SETTINGS` — moved to `value`.
 *
 * A provider's models, and whether Dibs will call it at all (`endpointObjection`), depend on
 * these: the OpenAI-compatible URL, Bedrock's profile and Region. A cached catalogue then
 * describes a configuration that is no longer the one set. Settings › Ask and the Ask tab both
 * hear the change in one window: the first caller for a change refetches, and the second joins
 * it while it is still the cache's entry. Keyed by setting *and* value, because two settings can
 * hold the same string.
 */
export function reloadForSetting(key: string, value: unknown): Promise<AiProviderInfo[]> {
  const change = `${key}=${JSON.stringify(value)}`;
  if (settingChange !== null && settingChange.change === change && entry?.pending === settingChange.pending) {
    return settingChange.pending;
  }
  invalidateProviderCatalogue();
  const pending = loadProviderCatalogue({ force: true });
  settingChange = { change, pending };
  return pending;
}
