/**
 * Settings › Ask: every provider, whether its key is saved, and which one Ask uses.
 *
 * Built for one report, in the user's words: *"once i have setup a model, say gemini for
 * example, i can't see that i have an api key setup or not, also i can't toggle to other
 * providers and see what is configured or not"*. Settings drew `ai.defaultProvider` as four
 * segments and `ai.defaultModel` as a free-text field, and no key anywhere — the only way to
 * add one was to be refused by a send, and there was no way at all to see one was saved,
 * replace it, or remove it.
 *
 * So these two settings are drawn here instead of as generic rows (`settingBlock` in
 * `schema.ts`): one row per provider from `list_ai_providers`, with
 *
 * - its **status** (`providerStatus`, the same line ⌘M's headers show);
 * - its **key verbs** (`keyAction`) — Add key, or Replace and Remove. The field is
 *   `KeyPrompt`, Ask's own, so every rule about a key's value holds here by construction:
 *   never displayed, never prefilled, gone from state once the Keychain has it;
 * - **Use this**, a radio group over `ai.defaultProvider`;
 * - the **settings only that provider reads** (`PROVIDER_SETTINGS`) — Amazon Bedrock's AWS
 *   profile and Region — as fields in its row, with the schema's own labels and tooltips, because
 *   a profile name means nothing apart from the provider it signs in to;
 * - and for the provider in use, its **model**, a choice among the models that provider
 *   itself lists, writing `ai.defaultModel` — with "Recommended", the empty value, first.
 *
 * It is drawn only while Ask AI is on, because the AI commands refuse while it is off: the two
 * settings it stands for are `requires`'d on `ai.enabled`, so the gate is the schema's.
 */
import { useCallback, useEffect, useRef, useState, type KeyboardEvent } from 'react';
import { onDibsEvent } from '../../ipc/events';
import { DestructiveConfirmButton } from '../../ui/DestructiveConfirmation';
import { isImeKeystroke } from '../clipboard/accelerator';
import { KeyPrompt } from '../ask/KeyPrompt';
import { ASK_SETTINGS, CATALOGUE_SETTINGS, PROVIDER_SETTINGS } from '../ask/askSettings';
import { errorMessage } from '../ask/askIpc';
import { catalogueWaitsFor, keyAction, providerStatus, recommendedModel, resolveChoice, staysOnTheMac } from '../ask/models';
import { OnDeviceStatusPanel } from '../ask/OnDeviceStatus';
import {
  deleteKeyAndReload,
  loadProviderCatalogue,
  openProviderSettings,
  reloadAfterProvidersChanged,
  reloadForSetting,
  setKeyAndReload,
} from '../ask/providerCatalogue';
import type { AiProviderInfo } from '../ask/types';
import { TextField } from './controls/TextField';
import { asString, type SettingDef } from './schema';

export interface AiProvidersProps {
  /** Every setting's current value — the store's `values`. */
  readonly values: Readonly<Record<string, unknown>>;
  /** What `set_setting` said about a key, verbatim — the store's `errors`. */
  readonly errors: Readonly<Record<string, string>>;
  readonly onChange: (key: string, value: unknown) => void;
  /** Indented under "Turn on Ask AI", like every other row that switch reveals. */
  readonly dependent?: boolean;
  /**
   * The schema, by key — where a provider's own fields (`PROVIDER_SETTINGS`) take their label and
   * tooltip, so neither is a second copy of the schema's words.
   */
  readonly defs?: ReadonlyMap<string, SettingDef>;
}

type Catalogue =
  | { readonly kind: 'loading' }
  | { readonly kind: 'ready'; readonly providers: AiProviderInfo[] }
  | { readonly kind: 'failed'; readonly message: string };

/**
 * What one row is in the middle of, if anything. One row at a time: a second open key field
 * is a second thing to finish, and the one left open would be the one forgotten.
 */
type Editing =
  | { readonly providerId: string; readonly step: 'key' }
  | { readonly providerId: string; readonly step: 'confirmRemove' }
  | { readonly providerId: string; readonly step: 'removing' };

export function AiProviders({ values, errors, onChange, dependent = false, defs }: AiProvidersProps) {
  const [catalogue, setCatalogue] = useState<Catalogue>({ kind: 'loading' });
  const [editing, setEditing] = useState<Editing | null>(null);
  const [failure, setFailure] = useState<{ providerId: string; message: string } | null>(null);
  /** Which provider's key button takes focus once the row has re-rendered. */
  const [focusKeyOf, setFocusKeyOf] = useState<string | null>(null);
  const keyButtons = useRef(new Map<string, HTMLButtonElement>());
  const radios = useRef(new Map<string, HTMLButtonElement>());
  const confirmCancel = useRef<HTMLButtonElement | null>(null);
  /** `editing` as the async ends of a save or a remove see it: they finish later than they began. */
  const editingRef = useRef<Editing | null>(null);
  editingRef.current = editing;
  /** The providers as the settings listener sees them: it subscribes once and outlives renders. */
  const providersRef = useRef<AiProviderInfo[]>([]);
  /**
   * The newest catalogue read, by number. Reads overlap — the endpoint asked about after its
   * URL moved can answer after a key saved since — and taking whichever finished last put the
   * older catalogue back: a row read "Key saved" and then "No key" again.
   */
  const reads = useRef(0);
  const startRead = useCallback(() => {
    reads.current += 1;
    const mine = reads.current;
    return () => mine === reads.current;
  }, []);

  const chosen = asString(values[ASK_SETTINGS.provider]);
  const model = asString(values[ASK_SETTINGS.model]);
  const settingError = errors[ASK_SETTINGS.provider] ?? errors[ASK_SETTINGS.model];

  const adopt = useCallback(
    (pending: Promise<AiProviderInfo[]>) => {
      const current = startRead();
      pending.then(
        (providers) => {
          if (current()) setCatalogue({ kind: 'ready', providers });
        },
        (err: unknown) => {
          if (current()) setCatalogue({ kind: 'failed', message: errorMessage(err) });
        },
      );
    },
    [startRead],
  );

  // The shared cache (`providerCatalogue.ts`): the Ask tab behind this pane has usually read
  // it already, and every read is a round trip to every provider. Read for Settings while this
  // is on screen — Bedrock's row says whether its AWS profile exists, which the Ask tab's read
  // does not look at — so opened before the first read, and closed with the pane.
  //
  // **On screen**, not mounted (the bug hunt's #8): the pane stays mounted across a hide — a
  // permission request hides every panel and promises the pane is still there — and a count held
  // through the hide had a key change heard while hidden read `~/.aws` for nobody. So the hide
  // closes it and the next show opens it again.
  useEffect(() => {
    let close: (() => void) | null = openProviderSettings();
    adopt(loadProviderCatalogue());
    let disposed = false;
    const offs: (() => void)[] = [];
    const track = (pending: Promise<() => void>) => {
      void pending.then((off) => (disposed ? off() : offs.push(off)));
    };
    track(
      onDibsEvent('surface:hidden', (payload) => {
        if (payload.surface !== 'clipboard') return;
        close?.();
        close = null;
      }),
    );
    track(
      onDibsEvent('surface:shown', (payload) => {
        if (payload.surface !== 'clipboard' || close !== null) return;
        close = openProviderSettings();
      }),
    );
    return () => {
      disposed = true;
      for (const off of offs) off();
      close?.();
    };
  }, [adopt]);

  useEffect(() => {
    let disposed = false;
    const offs: (() => void)[] = [];
    const track = (pending: Promise<() => void>) => {
      void pending.then((off) => (disposed ? off() : offs.push(off)));
    };
    // A key saved by the Ask tab's own prompt, or anywhere else.
    track(onDibsEvent('ai:providers-changed', () => adopt(reloadAfterProvidersChanged())));
    track(
      onDibsEvent('settings:changed', ({ key, value }) => {
        // Heard after Rust has the value, which a prop change is not: this block is drawn the
        // moment Settings writes `ai.enabled`, and a list read that beat the write was refused.
        if (key === 'ai.enabled' && value === true) adopt(loadProviderCatalogue({ force: true }));
        // A provider's models, and whether Dibs will call it at all, depend on these: the
        // compatible URL, Bedrock's profile and Region.
        if (CATALOGUE_SETTINGS.includes(key)) adopt(reloadForSetting(key, value));
        // Choosing a provider whose sign-in waited for the choice is what lists its models.
        if (key === ASK_SETTINGS.provider && catalogueWaitsFor(providersRef.current, value)) {
          adopt(reloadForSetting(key, value));
        }
      }),
    );
    return () => {
      disposed = true;
      for (const off of offs) off();
    };
  }, [adopt]);

  useEffect(() => {
    if (focusKeyOf === null) return;
    keyButtons.current.get(focusKeyOf)?.focus();
    setFocusKeyOf(null);
  }, [focusKeyOf, catalogue]);

  // The question gets the focus, on its safe answer. React reused the focused "Remove key"
  // button as the confirmation's "Remove", so the press that asked could also answer — ↵ ↵, a
  // double click or a key's auto-repeat removed a key nobody had confirmed.
  useEffect(() => {
    if (editing?.step === 'confirmRemove') confirmCancel.current?.focus();
  }, [editing]);

  const providers = catalogue.kind === 'ready' ? catalogue.providers : [];
  providersRef.current = providers;

  const choose = (id: string) => {
    if (id === chosen) return;
    onChange(ASK_SETTINGS.provider, id);
    // A model id saved for one provider names nothing at another, so Dibs picks again.
    if (model !== '') onChange(ASK_SETTINGS.model, '');
  };

  /** ↑ ↓ ← → move the choice, as in any radio group; one tab stop for all of them. */
  const onRadioKey = (e: KeyboardEvent, index: number) => {
    const step =
      e.key === 'ArrowDown' || e.key === 'ArrowRight' ? 1 : e.key === 'ArrowUp' || e.key === 'ArrowLeft' ? -1 : 0;
    if (step === 0) return;
    e.preventDefault();
    const next = providers[Math.max(0, Math.min(index + step, providers.length - 1))];
    if (next === undefined) return;
    radios.current.get(next.id)?.focus();
    choose(next.id);
  };

  /**
   * Close what `providerId`'s row has open and give its key button the focus — only if that
   * row is still the one open. A remove that finished closed whatever was open, so a key half
   * pasted into another row's field while it ran was thrown away, and its focus taken.
   */
  const finish = (providerId: string) => {
    if (editingRef.current?.providerId !== providerId) return;
    setEditing((open) => (open?.providerId === providerId ? null : open));
    setFocusKeyOf(providerId);
  };

  const saveKey = async (provider: AiProviderInfo, key: string) => {
    // `key` goes to `set_ai_key` and out of scope; a rejection is `KeyPrompt`'s to show.
    const current = startRead();
    const loaded = await setKeyAndReload(provider.id, key);
    if (current()) setCatalogue({ kind: 'ready', providers: loaded });
    finish(provider.id);
  };

  const removeKey = (provider: AiProviderInfo) => {
    setEditing({ providerId: provider.id, step: 'removing' });
    setFailure(null);
    const current = startRead();
    deleteKeyAndReload(provider.id).then(
      (loaded) => {
        if (current()) setCatalogue({ kind: 'ready', providers: loaded });
        finish(provider.id);
      },
      (err: unknown) => {
        setEditing((open) => (open?.providerId === provider.id ? null : open));
        setFailure({ providerId: provider.id, message: `Could not remove the key: ${errorMessage(err)}` });
      },
    );
  };

  // ⎋ closes what is open in a row — the key field, or the remove confirmation — and nothing
  // more. The hub takes ⎋ on the document's capture phase to close Settings, so a ⎋ this row
  // waited for in the bubble phase never arrived and the press closed the whole pane instead.
  // A window capture listener runs first, as `HotkeyRecorder`'s does while it records.
  const openRow = editing !== null && editing.step !== 'removing' ? editing.providerId : null;
  useEffect(() => {
    if (openRow === null) return;
    const onKeyDown = (event: globalThis.KeyboardEvent) => {
      if (event.key !== 'Escape' || isImeKeystroke(event)) return;
      event.preventDefault();
      event.stopPropagation();
      finish(openRow);
    };
    window.addEventListener('keydown', onKeyDown, true);
    return () => window.removeEventListener('keydown', onKeyDown, true);
    // `finish` reads refs and calls setters; a new one each render must not re-subscribe.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [openRow]);

  // Which provider Ask is actually sending to: `resolveChoice` falls back from a chosen provider
  // that cannot answer to one that can. "In use" is that provider's word alone — beside a
  // chosen provider with no key, above "Until then Ask uses Google Gemini", it contradicted the
  // line under it. The chosen one that cannot answer yet reads "Chosen".
  const fallback = resolveChoice(providers, values as Record<string, unknown>);
  const answering = providers.find((p) => p.id === fallback?.provider);

  return (
    <div className="dibs-set-providers">
      <div className="dibs-set-row" data-kind="aiProvidersHead" data-dependent={dependent || undefined}>
        <div className="dibs-set-labelcell">
          <span className="dibs-set-label" id="dibs-ai-providers-label">
            Provider Ask uses
          </span>
        </div>
        <div className="dibs-set-detailcell">
          {/* Apple's on-device model first, in Rust's words: whether it is answering on this Mac, and
              if not, what is in the way and the button that fixes it (`OnDeviceStatus.tsx`). */}
          <OnDeviceStatusPanel variant="settings" />
          <p className="dibs-set-hint">
            Keys are kept in the macOS Keychain. Dibs can tell whether one is saved, and never shows it.
          </p>
          {catalogue.kind === 'loading' && <p className="dibs-set-hint">Checking providers…</p>}
          {catalogue.kind === 'failed' && (
            <div className="dibs-set-inline">
              <p className="dibs-set-error" role="alert">
                Could not list the providers: {catalogue.message}
              </p>
              <button
                type="button"
                className="dibs-set-button"
                onClick={() => {
                  setCatalogue({ kind: 'loading' });
                  adopt(loadProviderCatalogue({ force: true }));
                }}
              >
                Try again
              </button>
            </div>
          )}
          {settingError !== undefined && (
            <p className="dibs-set-error" role="alert">
              {settingError}
            </p>
          )}
        </div>
      </div>

      <div role="radiogroup" aria-labelledby="dibs-ai-providers-label" className="dibs-set-providerlist">
        {providers.map((provider, index) => {
          const status = providerStatus(provider);
          const verb = keyAction(provider);
          const isChosen = provider.id === chosen;
          const sendsTo = provider.id === answering?.id;
          const mine = editing?.providerId === provider.id ? editing : null;
          const slug = `dibs-ai-${provider.id.replace(/[^a-zA-Z0-9]+/g, '-')}`;
          const recommended = recommendedModel(provider);
          const listed = model === '' || provider.models.some((m) => m.id === model);
          const busy = mine?.step === 'removing';
          // One tab stop for the group: the chosen radio, or the first when none is.
          const tabStop = isChosen || (!providers.some((p) => p.id === chosen) && index === 0);

          return (
            <div
              key={provider.id}
              className="dibs-set-row"
              data-kind="aiProvider"
              data-chosen={isChosen || undefined}
              data-in-use={sendsTo || undefined}
              data-dependent={dependent || undefined}
            >
              <div className="dibs-set-labelcell dibs-set-ai-head">
                <span className="dibs-set-label" id={`${slug}-name`}>
                  {provider.name}
                </span>
                <span className="dibs-set-ai-status" data-tone={status.tone} aria-live="polite">
                  {status.text}
                </span>
              </div>

              <div className="dibs-set-controlcell dibs-set-ai-actions">
                {/* Keyed apart, so the confirmation's buttons are new elements rather than the
                    ones just pressed with new words on them. */}
                {mine?.step === 'confirmRemove' ? (
                  <>
                    <button
                      key="confirm-cancel"
                      ref={confirmCancel}
                      type="button"
                      className="dibs-set-cancel"
                      onClick={() => finish(provider.id)}
                    >
                      Cancel
                    </button>
                    <DestructiveConfirmButton
                      key="confirm-remove"
                      type="button"
                      className="dibs-set-erase"
                      onConfirm={() => removeKey(provider)}
                    >
                      Remove
                    </DestructiveConfirmButton>
                  </>
                ) : (
                  <>
                    {verb !== null && (
                      <button
                        key="key-verb"
                        type="button"
                        className="dibs-set-button"
                        ref={(el) => {
                          if (el) keyButtons.current.set(provider.id, el);
                          else keyButtons.current.delete(provider.id);
                        }}
                        aria-label={`${verb === 'add' ? 'Add key' : 'Replace key'} for ${provider.name}`}
                        aria-expanded={mine?.step === 'key'}
                        disabled={busy}
                        onClick={() => {
                          setFailure(null);
                          setEditing(mine?.step === 'key' ? null : { providerId: provider.id, step: 'key' });
                        }}
                      >
                        {verb === 'add' ? 'Add key' : 'Replace key'}
                      </button>
                    )}
                    {provider.keyStored && (
                      <button
                        key="remove-key"
                        type="button"
                        className="dibs-set-erase"
                        aria-label={`Remove key for ${provider.name}`}
                        disabled={busy}
                        onClick={() => {
                          setFailure(null);
                          setEditing({ providerId: provider.id, step: 'confirmRemove' });
                        }}
                      >
                        Remove key
                      </button>
                    )}
                    <button
                      key="use"
                      type="button"
                      role="radio"
                      className="dibs-set-use"
                      aria-checked={isChosen}
                      data-in-use={sendsTo || undefined}
                      // "In use Anthropic" / "Use this Anthropic": the visible words, then whose.
                      aria-labelledby={`${slug}-use ${slug}-name`}
                      tabIndex={tabStop ? 0 : -1}
                      ref={(el) => {
                        if (el) radios.current.set(provider.id, el);
                        else radios.current.delete(provider.id);
                      }}
                      onClick={() => choose(provider.id)}
                      onKeyDown={(e) => onRadioKey(e, index)}
                    >
                      <span id={`${slug}-use`}>{sendsTo ? 'In use' : isChosen ? 'Chosen' : 'Use this'}</span>
                    </button>
                  </>
                )}
              </div>

              <div className="dibs-set-detailcell">
                {mine?.step === 'key' && (
                  <KeyPrompt
                    providerId={provider.id}
                    providerName={provider.name}
                    pending={false}
                    replacing={provider.keyStored}
                    variant="settings"
                    onSave={(key) => saveKey(provider, key)}
                    onCancel={() => finish(provider.id)}
                  />
                )}
                {mine?.step === 'confirmRemove' && (
                  <p className="dibs-set-warning" role="alert">
                    Remove the {provider.name} API key from the Keychain? Dibs keeps no copy, so using{' '}
                    {provider.name} again means pasting a key in again.
                  </p>
                )}
                {busy && (
                  <p className="dibs-set-hint" role="status">
                    Removing the key…
                  </p>
                )}
                {failure?.providerId === provider.id && (
                  <p className="dibs-set-error" role="alert">
                    {failure.message}
                  </p>
                )}

                {(PROVIDER_SETTINGS[provider.id] ?? []).map((key) => {
                  const def = defs?.get(key);
                  const fieldSlug = `${slug}-${key.replace(/[^a-zA-Z0-9]+/g, '-')}`;
                  const error = errors[key];
                  return (
                    <div key={key} className="dibs-set-ai-field">
                      <span className="dibs-set-ai-model-label" id={`${fieldSlug}-label`}>
                        {def?.label ?? key}
                      </span>
                      <TextField
                        id={fieldSlug}
                        labelledBy={`${fieldSlug}-label`}
                        describedBy={def?.tooltip ? `${fieldSlug}-tip` : undefined}
                        value={asString(values[key])}
                        invalid={error !== undefined}
                        placeholder={def && def.default !== '' ? String(def.default) : 'From the profile'}
                        onCommit={(next) => onChange(key, next)}
                      />
                      {def?.tooltip && (
                        <p className="dibs-set-hint" id={`${fieldSlug}-tip`}>
                          {def.tooltip}
                        </p>
                      )}
                      {error !== undefined && (
                        <p className="dibs-set-error" role="alert">
                          {error}
                        </p>
                      )}
                    </div>
                  );
                })}

                {isChosen && provider.models.length > 0 && (
                  <label className="dibs-set-ai-model">
                    <span className="dibs-set-ai-model-label">Model</span>
                    <select
                      className="dibs-input dibs-select"
                      value={model}
                      onChange={(e) => onChange(ASK_SETTINGS.model, e.target.value)}
                    >
                      <option value="">{recommended ? `Recommended (${recommended.label})` : 'Recommended'}</option>
                      {/* A saved model the provider does not list still shows, rather than the
                          select silently claiming the first option is current. */}
                      {!listed && <option value={model}>{model}</option>}
                      {provider.models.map((m) => (
                        <option key={m.id} value={m.id}>
                          {m.label}
                        </option>
                      ))}
                    </select>
                  </label>
                )}
                {isChosen && provider.models.length > 0 && !listed && recommended && (
                  <p className="dibs-set-hint">
                    {provider.name} does not list {model} right now, so Ask uses {recommended.label}.
                  </p>
                )}
                {isChosen && provider.models.length === 0 && (
                  <p className="dibs-set-hint">
                    {provider.requiresKey && !provider.keyStored
                      ? `Add a key to use ${provider.name}.`
                      : `${provider.name} has no models to offer right now.`}
                    {answering !== undefined && answering.id !== provider.id && ` Until then Ask uses ${answering.name}.`}
                    {/* `resolveChoice` never falls back from a provider that answers on this Mac, so
                        there is no "until then" to name — and the user should know why not. */}
                    {staysOnTheMac(providers, provider.id) &&
                      ' Ask waits for it, rather than send your questions off this Mac.'}
                  </p>
                )}
              </div>
            </div>
          );
        })}
      </div>
    </div>
  );
}
