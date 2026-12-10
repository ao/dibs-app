import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import {
  CATALOGUE_TTL_MS,
  catalogueIsStale,
  deleteKeyAndReload,
  invalidateProviderCatalogue,
  loadProviderCatalogue,
  openProviderSettings,
  reloadAfterProvidersChanged,
  reloadForSetting,
  setKeyAndReload,
} from './providerCatalogue';
import type { AiProviderInfo } from './types';

vi.mock('./askIpc', () => ({
  listProviders: vi.fn(),
  setAiKey: vi.fn(),
  deleteAiKey: vi.fn(),
}));

const { deleteAiKey, listProviders, setAiKey } = await import('./askIpc');

function catalogue(keyStored: boolean): AiProviderInfo[] {
  return [
    {
      id: 'anthropic',
      name: 'Anthropic',
      configured: keyStored,
      keyStored,
      requiresKey: true,
      local: false,
      endpointObjection: null,
      error: null,
      models: keyStored ? [{ id: 'claude-opus-5', label: 'Opus 5', local: false }] : [],
    },
  ];
}

beforeEach(() => {
  vi.useFakeTimers();
  invalidateProviderCatalogue();
  vi.mocked(listProviders).mockReset();
  vi.mocked(setAiKey).mockReset();
  vi.mocked(deleteAiKey).mockReset();
  vi.mocked(listProviders).mockResolvedValue(catalogue(false));
  vi.mocked(setAiKey).mockResolvedValue(undefined);
  vi.mocked(deleteAiKey).mockResolvedValue(undefined);
});

afterEach(() => {
  vi.useRealTimers();
});

describe('loadProviderCatalogue', () => {
  it('asks the backend once and serves the rest from cache', async () => {
    await loadProviderCatalogue();
    await loadProviderCatalogue();
    await loadProviderCatalogue();
    // `list_ai_providers` hits the network per configured provider and caches
    // nothing, so three opens of the panel must not be three rounds of traffic.
    expect(listProviders).toHaveBeenCalledTimes(1);
  });

  it('coalesces concurrent callers into one round trip', async () => {
    // Mount and `surface:shown` can fire together; whichever lost that race would
    // otherwise duplicate every provider request.
    const both = Promise.all([loadProviderCatalogue(), loadProviderCatalogue()]);
    await both;
    expect(listProviders).toHaveBeenCalledTimes(1);
  });

  it('refetches once the entry has aged past its TTL', async () => {
    await loadProviderCatalogue();
    expect(catalogueIsStale()).toBe(false);

    vi.advanceTimersByTime(CATALOGUE_TTL_MS + 1);

    expect(catalogueIsStale()).toBe(true);
    await loadProviderCatalogue();
    expect(listProviders).toHaveBeenCalledTimes(2);
  });

  it('refetches on force, even while fresh — what ⌘M’s Refresh is for', async () => {
    await loadProviderCatalogue();
    await loadProviderCatalogue({ force: true });
    expect(listProviders).toHaveBeenCalledTimes(2);
  });

  it('does not cache a failure', async () => {
    vi.mocked(listProviders).mockRejectedValueOnce(new Error('no backend'));
    await expect(loadProviderCatalogue()).rejects.toThrow('no backend');

    vi.mocked(listProviders).mockResolvedValueOnce(catalogue(true));
    // A rejection held for the whole TTL would leave the picker empty for two
    // minutes after one transient failure.
    await expect(loadProviderCatalogue()).resolves.toHaveLength(1);
    expect(listProviders).toHaveBeenCalledTimes(2);
  });
});

describe('setKeyAndReload', () => {
  it('stores the key and returns the catalogue that key produces', async () => {
    await loadProviderCatalogue();
    vi.mocked(listProviders).mockResolvedValue(catalogue(true));

    const loaded = await setKeyAndReload('anthropic', 'DIBS-FIXTURE-not-a-real-key');

    expect(setAiKey).toHaveBeenCalledWith('anthropic', 'DIBS-FIXTURE-not-a-real-key');
    // The reload is the point: a stored key that still reports `keyStored: false`
    // would send the next question back into the pre-flight gate.
    expect(loaded[0]?.keyStored).toBe(true);
    expect(loaded[0]?.models).toHaveLength(1);
  });

  it('does not reload when the key could not be stored', async () => {
    vi.mocked(setAiKey).mockRejectedValueOnce(new Error('keychain refused'));
    await expect(setKeyAndReload('anthropic', 'x')).rejects.toThrow('keychain refused');
    expect(listProviders).not.toHaveBeenCalled();
  });
});

describe('deleteKeyAndReload', () => {
  it('forgets the key and returns the catalogue that leaves', async () => {
    vi.mocked(listProviders).mockResolvedValue(catalogue(true));
    await loadProviderCatalogue();
    vi.mocked(listProviders).mockResolvedValue(catalogue(false));

    const loaded = await deleteKeyAndReload('anthropic');

    expect(deleteAiKey).toHaveBeenCalledWith('anthropic');
    // A removed key still reported as saved is the row this whole change exists to stop.
    expect(loaded[0]?.keyStored).toBe(false);
  });
});

describe('reloadAfterProvidersChanged', () => {
  it('joins the reload of a change made here rather than asking every provider again', async () => {
    // Rust announces the change this webview just made, before the command's own reply —
    // so the listener hears it while `set_ai_key` is still in flight.
    let heard: Promise<AiProviderInfo[]> | null = null;
    vi.mocked(setAiKey).mockImplementationOnce(async () => {
      heard = reloadAfterProvidersChanged();
    });

    const loaded = await setKeyAndReload('anthropic', 'DIBS-FIXTURE-not-a-real-key');
    expect(heard).not.toBeNull();
    await expect(heard).resolves.toBe(loaded);
    expect(listProviders).toHaveBeenCalledTimes(1);
  });

  it('refetches for a change made anywhere else, even over a fresh cache', async () => {
    await loadProviderCatalogue();
    vi.mocked(listProviders).mockResolvedValue(catalogue(true));

    const loaded = await reloadAfterProvidersChanged();

    expect(listProviders).toHaveBeenCalledTimes(2);
    expect(loaded[0]?.keyStored).toBe(true);
  });
});

describe('reloadForSetting', () => {
  it('refetches once per new value, however many listeners hear the change', async () => {
    // Settings › Ask and the Ask tab both hear `ai.compatibleBaseUrl` move, in one window.
    await loadProviderCatalogue();
    const first = reloadForSetting('ai.compatibleBaseUrl', 'http://localhost:1234/v1');
    const second = reloadForSetting('ai.compatibleBaseUrl', 'http://localhost:1234/v1');
    await expect(second).resolves.toBe(await first);
    expect(listProviders).toHaveBeenCalledTimes(2);

    // A URL moved again is a new endpoint, and is asked again.
    await reloadForSetting('ai.compatibleBaseUrl', 'http://localhost:11434/v1');
    expect(listProviders).toHaveBeenCalledTimes(3);
  });

  it('keys the coalescing by setting as well as value', async () => {
    // Bedrock's profile and Region are two settings that can hold the same string; a change to
    // the second must not be answered with the reload the first one started.
    await loadProviderCatalogue();
    await reloadForSetting('ai.bedrockProfile', 'work');
    await reloadForSetting('ai.bedrockRegion', 'work');
    expect(listProviders).toHaveBeenCalledTimes(3);
  });
});

describe('openProviderSettings', () => {
  it('lists for Ask, never for Bedrock’s AWS profile, until Settings › Ask is on screen', async () => {
    // Ask is on by default where Apple's model answers, and the Ask tab lists the providers at
    // launch: that listing must not have Rust read `~/.aws` for a Bedrock nobody chose.
    await loadProviderCatalogue();
    expect(listProviders).toHaveBeenLastCalledWith({ forSettings: false });

    const close = openProviderSettings();
    try {
      // The cached catalogue says nothing of the profile, so Settings reads its own — once.
      await loadProviderCatalogue();
      await loadProviderCatalogue();
      expect(listProviders).toHaveBeenCalledTimes(2);
      expect(listProviders).toHaveBeenLastCalledWith({ forSettings: true });
      // And every reload while it is open: a key saved there, a setting moved.
      await setKeyAndReload('bedrock', 'k');
      expect(listProviders).toHaveBeenCalledTimes(3);
      expect(listProviders).toHaveBeenLastCalledWith({ forSettings: true });
    } finally {
      close();
    }

    // A catalogue read for Settings serves Ask while it is fresh; the next read is for Ask.
    await loadProviderCatalogue();
    expect(listProviders).toHaveBeenCalledTimes(3);
    await loadProviderCatalogue({ force: true });
    expect(listProviders).toHaveBeenLastCalledWith({ forSettings: false });
  });

  it('stays open while any view of it is, and a second close changes nothing', async () => {
    const first = openProviderSettings();
    const second = openProviderSettings();
    first();
    first();
    await loadProviderCatalogue();
    expect(listProviders).toHaveBeenLastCalledWith({ forSettings: true });

    second();
    await loadProviderCatalogue({ force: true });
    expect(listProviders).toHaveBeenLastCalledWith({ forSettings: false });
  });
});
