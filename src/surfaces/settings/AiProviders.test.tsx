/**
 * Settings › Ask's provider list — the user's report, verbatim: "once i have setup a model,
 * say gemini for example, i can't see that i have an api key setup or not, also i can't toggle
 * to other providers and see what is configured or not".
 *
 * Only `invoke` is stubbed; events come through the real registry, so a test drives
 * `ai:providers-changed` and `settings:changed` the way Rust does.
 */
import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { useState } from 'react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { invoke } from '../../ipc/client';
import { emitMock } from '../../ipc/events';
import { invalidateProviderCatalogue, loadProviderCatalogue } from '../ask/providerCatalogue';
import type { AiModelInfo, AiProviderInfo } from '../ask/types';
import { AiProviders } from './AiProviders';
import type { SettingDef } from './schema';

vi.mock('../../ipc/client', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../../ipc/client')>();
  return { ...actual, invoke: vi.fn() };
});

/** Not shaped like a real key: these assert what happens to it, not what it is. */
const FIXTURE_KEY = 'DIBS-FIXTURE-not-a-real-key-0123456789';

const MODELS: Record<string, AiModelInfo[]> = {
  anthropic: [
    { id: 'claude-opus-5', label: 'Opus 5', local: false },
    { id: 'claude-sonnet-5', label: 'Sonnet 5', local: false },
  ],
  openai: [{ id: 'gpt-5-mini', label: 'GPT-5 mini', local: false }],
  gemini: [{ id: 'gemini-flash-latest', label: 'Gemini Flash Latest', local: false }],
  compatible: [{ id: 'llama3.3:70b', label: 'Llama 3.3 70B', local: true }],
  bedrock: [
    { id: 'us.anthropic.claude-sonnet-5', label: 'US Anthropic Claude Sonnet 5', local: false },
    { id: 'amazon.nova-pro-v1:0', label: 'Amazon Nova Pro', local: false },
  ],
};

/**
 * Amazon Bedrock as `ai/service.rs` would report it, or `null` to leave it out — the tests
 * written before it existed list four providers, and their arrow-key walks end at the fourth.
 */
let bedrock: { profile: string; found: boolean; chosen: boolean } | null;

function bedrockEntry(state: { profile: string; found: boolean; chosen: boolean }): AiProviderInfo {
  const keyStored = keys.has('bedrock');
  const waitsForChoice = !keyStored && state.found && !state.chosen;
  const configured = keyStored || state.found;
  return {
    id: 'bedrock',
    name: 'Amazon Bedrock',
    configured,
    keyStored,
    requiresKey: false,
    local: false,
    endpointObjection: null,
    signIn: {
      via: `AWS profile ${state.profile}`,
      problem: configured ? null : `There is no AWS profile named ${state.profile}.`,
      waitsForChoice,
    },
    models: configured && !waitsForChoice ? (MODELS.bedrock ?? []) : [],
    error: null,
  };
}

/** The schema's two Bedrock rows, as `settings-schema.json` carries them. */
const BEDROCK_DEFS: ReadonlyMap<string, SettingDef> = new Map(
  (
    [
      ['ai.bedrockProfile', 'AWS profile', 'default', 'Dibs reads ~/.aws/config and ~/.aws/credentials only while Amazon Bedrock is the provider you use or this page is open.'],
      ['ai.bedrockRegion', 'AWS Region', '', 'Empty means the profile’s own region in ~/.aws/config, else us-east-1.'],
    ] as const
  ).map(([key, label, fallback, tooltip]) => [
    key,
    { key, kind: { type: 'text' }, default: fallback, section: 'Ask', label, tooltip, requires: 'ai.enabled' } as SettingDef,
  ]),
);

let keys: Set<string>;
let geminiError: string | null;
let listFails: string | null;
let calls: { cmd: string; args: Record<string, unknown> }[];
/** While set, a command answers only on `release(cmd)` — a slow endpoint, a slow Keychain. */
let holding: Set<string>;
let held: Map<string, (() => void)[]>;
function hold<T>(cmd: string, answer: () => T): Promise<T> {
  return new Promise((resolve) => {
    held.set(cmd, [...(held.get(cmd) ?? []), () => resolve(answer())]);
  });
}
function release(cmd: string): void {
  for (const go of held.get(cmd) ?? []) go();
  held.delete(cmd);
}

function entry(id: string, name: string, requiresKey: boolean, local = false): AiProviderInfo {
  const keyStored = keys.has(id);
  const configured = keyStored || !requiresKey;
  const error = id === 'gemini' && keyStored ? geminiError : null;
  return {
    id,
    name,
    configured,
    keyStored,
    requiresKey,
    local,
    endpointObjection: null,
    models: configured && error === null ? (MODELS[id] ?? []) : [],
    error,
  };
}

async function handler(cmd: string, args: Record<string, unknown> = {}): Promise<unknown> {
  calls.push({ cmd, args });
  switch (cmd) {
    case 'list_ai_providers': {
      if (listFails !== null) throw new Error(listFails);
      // The catalogue as it stands when asked, however late it is delivered.
      const snapshot = [
        entry('anthropic', 'Anthropic', true),
        entry('openai', 'OpenAI', true),
        entry('gemini', 'Google Gemini', true),
        entry('compatible', 'OpenAI-compatible', false, true),
        ...(bedrock === null ? [] : [bedrockEntry(bedrock)]),
      ];
      return holding.has(cmd) ? hold(cmd, () => snapshot) : snapshot;
    }
    case 'set_ai_key':
      keys.add(String(args.provider));
      emitMock('ai:providers-changed', { provider: String(args.provider) });
      return undefined;
    case 'delete_ai_key': {
      const go = () => {
        keys.delete(String(args.provider));
        emitMock('ai:providers-changed', { provider: String(args.provider) });
      };
      if (holding.has(cmd)) return hold(cmd, go);
      go();
      return undefined;
    }
    default:
      throw new Error(`test backend: unhandled command '${cmd}'`);
  }
}

const called = (cmd: string) => calls.filter((c) => c.cmd === cmd);

beforeEach(() => {
  keys = new Set(['anthropic', 'gemini']);
  geminiError = 'gemini returned 400: API key not valid. Please pass a valid API key.';
  listFails = null;
  calls = [];
  holding = new Set();
  held = new Map();
  bedrock = null;
  // Module state, shared with the Ask tab by design; each test starts cold.
  invalidateProviderCatalogue();
  vi.mocked(invoke).mockImplementation(handler as unknown as typeof invoke);
});

/** The block with its settings held the way the Settings store holds them. */
function Harness({
  initial,
  onChange,
  defs,
}: {
  initial: Record<string, unknown>;
  onChange: (key: string, value: unknown) => void;
  defs?: ReadonlyMap<string, SettingDef>;
}) {
  const [values, setValues] = useState(initial);
  return (
    <div className="dibs-settings-card">
      <AiProviders
        values={values}
        errors={{}}
        defs={defs}
        onChange={(key, value) => {
          onChange(key, value);
          setValues((prev) => ({ ...prev, [key]: value }));
        }}
      />
    </div>
  );
}

async function renderList(initial: Record<string, unknown> = {}, defs?: ReadonlyMap<string, SettingDef>) {
  const onChange = vi.fn();
  const user = userEvent.setup();
  render(
    <Harness
      initial={{ 'ai.defaultProvider': 'anthropic', 'ai.defaultModel': '', ...initial }}
      onChange={onChange}
      defs={defs}
    />,
  );
  await screen.findByText('Anthropic');
  return { user, onChange };
}

/** A provider's row, by its name. */
function row(name: string): HTMLElement {
  const label = screen.getAllByText(name).find((el) => el.classList.contains('dibs-set-label'));
  const found = label?.closest('.dibs-set-row');
  if (!(found instanceof HTMLElement)) throw new Error(`no row for ${name}`);
  return found;
}

describe('Settings › Ask — what each provider has', () => {
  it('lists the providers for Settings while it is on screen, and for Ask again once it is not', async () => {
    // Settings › Ask is Bedrock's settings: its row says whether the AWS profile exists, so Rust
    // may read `~/.aws` for it here — and only here, while Bedrock is not the provider in use.
    const { unmount } = render(<Harness initial={{ 'ai.defaultProvider': 'anthropic', 'ai.defaultModel': '' }} onChange={vi.fn()} />);
    await screen.findByText('Anthropic');
    expect(called('list_ai_providers').map((c) => c.args)).toEqual([{ forSettings: true }]);

    unmount();
    await loadProviderCatalogue({ force: true });
    expect(called('list_ai_providers').at(-1)?.args).toEqual({ forSettings: false });
  });

  it('reads for Settings only while the pane is on screen — not after the panel hides with it mounted (#8)', async () => {
    // The bug hunt's #8: the pane stays mounted across a hide (a permission request hides every
    // panel and promises the pane is still there), and its count of "Settings open" stayed raised
    // — so a key change heard while hidden re-read Bedrock's `~/.aws` for nobody.
    render(<Harness initial={{ 'ai.defaultProvider': 'anthropic', 'ai.defaultModel': '' }} onChange={vi.fn()} />);
    await screen.findByText('Anthropic');

    act(() => emitMock('surface:hidden', { surface: 'clipboard' }));
    act(() => emitMock('ai:providers-changed', { provider: 'gemini' }));
    await waitFor(() => expect(called('list_ai_providers').length).toBeGreaterThan(1));
    expect(called('list_ai_providers').at(-1)?.args).toEqual({ forSettings: false });

    // Shown again with the pane still up: Settings is on screen once more.
    act(() => emitMock('surface:shown', { surface: 'clipboard' }));
    await loadProviderCatalogue({ force: true });
    expect(called('list_ai_providers').at(-1)?.args).toEqual({ forSettings: true });
  });

  it('lists every provider with whether a key is saved', async () => {
    await renderList();
    expect(row('Anthropic')).toHaveTextContent('Key saved');
    expect(row('OpenAI')).toHaveTextContent('No key');
    expect(row('Google Gemini')).toHaveTextContent(
      'Key rejected — gemini returned 400: API key not valid. Please pass a valid API key.',
    );
    expect(row('OpenAI-compatible')).toHaveTextContent('No key needed (local)');
  });

  it('says where the keys are, and that Dibs never shows one', async () => {
    await renderList();
    expect(screen.getByText(/Keys are kept in the macOS Keychain/)).toHaveTextContent(
      'Dibs can tell whether one is saved, and never shows it.',
    );
  });

  it('offers the key verb each provider needs, and none where a key cannot help', async () => {
    await renderList();
    expect(within(row('OpenAI')).getByRole('button', { name: 'Add key for OpenAI' })).toBeInTheDocument();
    expect(within(row('Anthropic')).getByRole('button', { name: 'Replace key for Anthropic' })).toBeInTheDocument();
    expect(within(row('Anthropic')).getByRole('button', { name: 'Remove key for Anthropic' })).toBeInTheDocument();
    expect(within(row('OpenAI-compatible')).queryByRole('button', { name: /key/ })).toBeNull();
  });

  it('follows a key stored somewhere else', async () => {
    // The Ask tab's own prompt shares this window; what it saves must show here.
    await renderList();
    keys.add('openai');
    act(() => {
      emitMock('ai:providers-changed', { provider: 'openai' });
    });
    await waitFor(() => expect(row('OpenAI')).toHaveTextContent('Key saved'));
  });

  it('says so when the providers cannot be listed, and tries again on request', async () => {
    listFails = 'database is locked';
    const user = userEvent.setup();
    render(<Harness initial={{ 'ai.defaultProvider': 'anthropic' }} onChange={() => {}} />);
    expect(await screen.findByRole('alert')).toHaveTextContent('Could not list the providers: database is locked');

    listFails = null;
    await user.click(screen.getByRole('button', { name: 'Try again' }));
    expect(await screen.findByText('Anthropic')).toBeInTheDocument();
  });

  it('reads the providers again when Ask AI is switched on, since they refuse while it is off', async () => {
    // Settings writes `ai.enabled` and draws this block in the same moment; a list read that
    // reached Rust first was refused. The switch's own announcement is the second chance.
    listFails = 'Ask AI is turned off (ai.enabled). Turn it on in Settings → Ask.';
    render(<Harness initial={{}} onChange={() => {}} />);
    await screen.findByRole('alert');
    listFails = null;
    act(() => {
      emitMock('settings:changed', { key: 'ai.enabled', value: true });
    });
    expect(await screen.findByText('Anthropic')).toBeInTheDocument();
  });

  it('keeps a saved key when a slower, older reload lands after it', async () => {
    // The review's repro: the URL moved to a host that never answers promptly, then an OpenAI
    // key was added. The row said "Key saved" — and then the endpoint's reload, asked before
    // the key existed, landed and put "No key" back.
    const { user } = await renderList();
    holding.add('list_ai_providers');
    act(() => {
      emitMock('settings:changed', { key: 'ai.compatibleBaseUrl', value: 'http://slow.local:11434/v1' });
    });
    await waitFor(() => expect(held.get('list_ai_providers')).toHaveLength(1));
    holding.delete('list_ai_providers');

    await user.click(screen.getByRole('button', { name: 'Add key for OpenAI' }));
    await user.type(screen.getByLabelText('OpenAI API key'), FIXTURE_KEY);
    await user.click(screen.getByRole('button', { name: 'Save' }));
    await waitFor(() => expect(row('OpenAI')).toHaveTextContent('Key saved'));

    await act(async () => release('list_ai_providers'));
    expect(row('OpenAI')).toHaveTextContent('Key saved');
  });

  it('reads the endpoint again when the OpenAI-compatible URL moves', async () => {
    await renderList();
    expect(called('list_ai_providers')).toHaveLength(1);
    act(() => {
      emitMock('settings:changed', { key: 'ai.compatibleBaseUrl', value: 'http://localhost:1234/v1' });
    });
    await waitFor(() => expect(called('list_ai_providers')).toHaveLength(2));
  });
});

describe('Settings › Ask — choosing the provider', () => {
  it('marks the provider in use as the checked one of a radio group', async () => {
    await renderList();
    const group = screen.getByRole('radiogroup', { name: 'Provider Ask uses' });
    const checked = within(group).getAllByRole('radio').filter((r) => r.getAttribute('aria-checked') === 'true');
    expect(checked).toHaveLength(1);
    expect(checked[0]).toHaveAccessibleName('In use Anthropic');
  });

  it('switches with "Use this", and lets Dibs pick that provider’s model again', async () => {
    // A model id saved for one provider means nothing to another.
    const { user, onChange } = await renderList({ 'ai.defaultModel': 'claude-opus-5' });
    await user.click(screen.getByRole('radio', { name: 'Use this OpenAI-compatible' }));
    expect(onChange.mock.calls).toEqual([
      ['ai.defaultProvider', 'compatible'],
      ['ai.defaultModel', ''],
    ]);
    // It can answer, so it is what Ask now sends to.
    expect(screen.getByRole('radio', { name: 'In use OpenAI-compatible' })).toHaveAttribute('aria-checked', 'true');
  });

  it('moves between providers with the arrow keys, one tab stop for the group', async () => {
    const { user, onChange } = await renderList();
    const anthropic = screen.getByRole('radio', { name: 'In use Anthropic' });
    expect(anthropic).toHaveAttribute('tabindex', '0');
    expect(screen.getByRole('radio', { name: 'Use this OpenAI' })).toHaveAttribute('tabindex', '-1');

    anthropic.focus();
    await user.keyboard('{ArrowDown}');
    expect(onChange).toHaveBeenCalledWith('ai.defaultProvider', 'openai');
    // Chosen, not in use: OpenAI has no key, so Ask still sends to Anthropic.
    expect(screen.getByRole('radio', { name: 'Chosen OpenAI' })).toHaveFocus();
  });

  it('says what Ask uses while the chosen provider has no key', async () => {
    // `resolveChoice` falls back to a provider that can answer, and a row saying "In use"
    // over a provider Ask is not using would be the control that lies. From 0.3.0 the fallback
    // is the provider on this Mac — the local OpenAI-compatible server here — before Anthropic,
    // which has a key: adding a key never moves questions off the Mac (`resolveChoice`).
    await renderList({ 'ai.defaultProvider': 'openai' });
    expect(row('OpenAI')).toHaveTextContent('Add a key to use OpenAI. Until then Ask uses OpenAI-compatible.');
    // And the radios say the same: OpenAI is the choice, the local server is what Ask sends to.
    // "In use" over OpenAI beside that sentence was the label contradicting the line below it.
    const openai = within(row('OpenAI')).getByRole('radio');
    expect(openai).toHaveAccessibleName('Chosen OpenAI');
    expect(openai).toHaveAttribute('aria-checked', 'true');
    const local = within(row('OpenAI-compatible')).getByRole('radio');
    expect(local).toHaveAccessibleName('In use OpenAI-compatible');
    expect(local).toHaveAttribute('aria-checked', 'false');
    expect(within(row('Anthropic')).getByRole('radio')).toHaveAccessibleName('Use this Anthropic');
    expect(screen.getAllByText('In use')).toHaveLength(1);
  });
});

describe('Settings › Ask — the model', () => {
  it('offers the chosen provider’s own models, and Dibs’s pick first', async () => {
    const { user, onChange } = await renderList();
    const select = within(row('Anthropic')).getByRole('combobox', { name: 'Model' });
    expect(select).toHaveValue('');
    expect(within(select).getAllByRole('option').map((o) => o.textContent)).toEqual([
      'Recommended (Sonnet 5)',
      'Opus 5',
      'Sonnet 5',
    ]);
    // Only for the provider in use: a model is a choice within the one Ask sends to.
    expect(within(row('OpenAI-compatible')).queryByRole('combobox')).toBeNull();

    await user.selectOptions(select, 'claude-opus-5');
    expect(onChange).toHaveBeenCalledWith('ai.defaultModel', 'claude-opus-5');
  });

  it('keeps a saved model the provider no longer lists, and says what Ask uses instead', async () => {
    await renderList({ 'ai.defaultModel': 'claude-retired-1' });
    const select = within(row('Anthropic')).getByRole('combobox', { name: 'Model' });
    expect(select).toHaveValue('claude-retired-1');
    expect(row('Anthropic')).toHaveTextContent(
      'Anthropic does not list claude-retired-1 right now, so Ask uses Sonnet 5.',
    );
  });
});

describe('Settings › Ask — keys', () => {
  it('adds a key inline, never showing it, and says it is saved', async () => {
    const { user } = await renderList();
    await user.click(screen.getByRole('button', { name: 'Add key for OpenAI' }));

    const prompt = screen.getByRole('group', { name: 'Add an API key for OpenAI' });
    const field = within(prompt).getByLabelText('OpenAI API key');
    expect(field).toHaveAttribute('type', 'password');
    expect(field).toHaveValue('');
    expect(field).toHaveFocus();

    await user.type(field, FIXTURE_KEY);
    await user.click(within(prompt).getByRole('button', { name: 'Save' }));

    await waitFor(() => expect(row('OpenAI')).toHaveTextContent('Key saved'));
    expect(screen.queryByRole('group', { name: 'Add an API key for OpenAI' })).toBeNull();
    expect(calls.filter((c) => 'key' in c.args).map((c) => c.cmd)).toEqual(['set_ai_key']);
    expect(called('set_ai_key')[0]?.args).toEqual({ provider: 'openai', key: FIXTURE_KEY });
    // And back where the user was, on the verb that now applies.
    expect(screen.getByRole('button', { name: 'Replace key for OpenAI' })).toHaveFocus();
    // One change, one reload: the announcement joined the save's own.
    expect(called('list_ai_providers')).toHaveLength(2);
  });

  it('replaces a rejected key from its row', async () => {
    const { user } = await renderList();
    await user.click(screen.getByRole('button', { name: 'Replace key for Google Gemini' }));
    const prompt = screen.getByRole('group', { name: 'Replace the API key for Google Gemini' });
    expect(prompt).toHaveTextContent('The saved key stays in use until you save this one.');

    geminiError = null;
    await user.type(within(prompt).getByLabelText('Google Gemini API key'), FIXTURE_KEY);
    await user.click(within(prompt).getByRole('button', { name: 'Save' }));
    await waitFor(() => expect(row('Google Gemini')).toHaveTextContent('Key saved'));
  });

  it('closes the key field on Escape without saving, and without leaving Settings', async () => {
    const { user } = await renderList();
    const escapes = vi.fn();
    document.addEventListener('keydown', escapes);
    try {
      await user.click(screen.getByRole('button', { name: 'Add key for OpenAI' }));
      await user.keyboard('{Escape}');
    } finally {
      document.removeEventListener('keydown', escapes);
    }
    expect(screen.queryByRole('group', { name: 'Add an API key for OpenAI' })).toBeNull();
    expect(called('set_ai_key')).toHaveLength(0);
    // The hub's ⎋ closes Settings; this one belonged to the field.
    expect(escapes).not.toHaveBeenCalled();
    expect(screen.getByRole('button', { name: 'Add key for OpenAI' })).toHaveFocus();
  });

  it('asks before removing a key, says what it costs, and Cancel keeps it', async () => {
    // §1.2: Dibs keeps no copy, so a removed key is gone until it is pasted in again.
    const { user } = await renderList();
    await user.click(screen.getByRole('button', { name: 'Remove key for Anthropic' }));

    const warning = within(row('Anthropic')).getByRole('alert');
    expect(warning).toHaveTextContent(
      'Remove the Anthropic API key from the Keychain? Dibs keeps no copy, so using Anthropic again means pasting a key in again.',
    );
    expect(called('delete_ai_key')).toHaveLength(0);

    await user.click(within(row('Anthropic')).getByRole('button', { name: 'Cancel' }));
    expect(called('delete_ai_key')).toHaveLength(0);
    expect(row('Anthropic')).toHaveTextContent('Key saved');
  });

  it('never lets the press that asked also answer: the confirmation mounts fresh, on Cancel', async () => {
    // The review's repro: React reused the focused "Remove key" button as the confirmation's
    // "Remove", so focus sat on the destructive button and ↵ ↵ — or a double click, or a held
    // key's auto-repeat — removed the key without anyone having read the question.
    const { user } = await renderList();
    const removeKey = screen.getByRole('button', { name: 'Remove key for Anthropic' });
    removeKey.focus();
    await user.keyboard('{Enter}');

    const confirm = within(row('Anthropic')).getByRole('button', { name: 'Remove' });
    expect(confirm).not.toBe(removeKey);
    expect(within(row('Anthropic')).getByRole('button', { name: 'Cancel' })).toHaveFocus();

    await user.keyboard('{Enter}');
    expect(called('delete_ai_key')).toHaveLength(0);
    expect(row('Anthropic')).toHaveTextContent('Key saved');
  });

  it('leaves another row’s open key field alone when a remove finishes', async () => {
    // The review's repro: a remove that finished closed whatever row was open, so a key half
    // pasted into OpenAI's field while Anthropic's was being removed was thrown away.
    const { user } = await renderList();
    holding.add('delete_ai_key');
    await user.click(screen.getByRole('button', { name: 'Remove key for Anthropic' }));
    await user.click(within(row('Anthropic')).getByRole('button', { name: 'Remove' }));
    await waitFor(() => expect(called('delete_ai_key')).toHaveLength(1));

    await user.click(screen.getByRole('button', { name: 'Add key for OpenAI' }));
    const field = screen.getByLabelText('OpenAI API key');
    await user.type(field, 'half-pasted');

    await act(async () => release('delete_ai_key'));
    await waitFor(() => expect(row('Anthropic')).toHaveTextContent('No key'));
    expect(screen.getByLabelText('OpenAI API key')).toHaveValue('half-pasted');
    expect(screen.getByLabelText('OpenAI API key')).toHaveFocus();
  });

  it('removes the key on the second press', async () => {
    const { user } = await renderList();
    await user.click(screen.getByRole('button', { name: 'Remove key for Anthropic' }));
    await user.click(within(row('Anthropic')).getByRole('button', { name: 'Remove' }));

    await waitFor(() => expect(row('Anthropic')).toHaveTextContent('No key'));
    expect(called('delete_ai_key')[0]?.args).toEqual({ provider: 'anthropic' });
    expect(screen.getByRole('button', { name: 'Add key for Anthropic' })).toHaveFocus();
  });
});

describe('Settings › Ask — Amazon Bedrock', () => {
  // The user's request: "can we use AWS Bedrock for the 'ask'? and use keys or local profiles".
  const settings = { 'ai.bedrockProfile': 'primary1', 'ai.bedrockRegion': '' };

  it('says which AWS profile Bedrock signs in with, and offers its models', async () => {
    bedrock = { profile: 'primary1', found: true, chosen: true };
    await renderList({ ...settings, 'ai.defaultProvider': 'bedrock' }, BEDROCK_DEFS);
    expect(row('Amazon Bedrock')).toHaveTextContent('Using AWS profile primary1');
    // Dibs's pick is a Claude Sonnet inference profile (`recommendedModel`).
    expect(within(row('Amazon Bedrock')).getByRole('combobox')).toHaveDisplayValue(
      'Recommended (US Anthropic Claude Sonnet 5)',
    );
  });

  it('draws the profile and Region in Bedrock’s row, with the schema’s words for them', async () => {
    bedrock = { profile: 'primary1', found: true, chosen: false };
    await renderList(settings, BEDROCK_DEFS);
    const bedrockRow = row('Amazon Bedrock');
    expect(within(bedrockRow).getByRole('textbox', { name: 'AWS profile' })).toHaveValue('primary1');
    const region = within(bedrockRow).getByRole('textbox', { name: 'AWS Region' });
    expect(region).toHaveValue('');
    expect(region).toHaveAttribute('placeholder', 'From the profile');
    // What Dibs reads from ~/.aws is said where the field that points at it is.
    expect(within(bedrockRow).getByRole('textbox', { name: 'AWS profile' })).toHaveAccessibleDescription(
      /reads ~\/\.aws\/config and ~\/\.aws\/credentials only while Amazon Bedrock is the provider you use or this page is open/,
    );
    // And nowhere else: no other provider has fields of its own.
    expect(within(row('Anthropic')).queryByRole('textbox')).toBeNull();
  });

  it('saves a profile typed into its row, and lists the providers again for it', async () => {
    bedrock = { profile: 'default', found: true, chosen: true };
    const { user, onChange } = await renderList({ ...settings, 'ai.bedrockProfile': 'default' }, BEDROCK_DEFS);
    const field = within(row('Amazon Bedrock')).getByRole('textbox', { name: 'AWS profile' });
    await user.clear(field);
    await user.type(field, 'primary1{Enter}');
    expect(onChange).toHaveBeenCalledWith('ai.bedrockProfile', 'primary1');

    // Rust announces the write; the profile decides whether Bedrock is configured at all.
    bedrock = { profile: 'primary1', found: true, chosen: true };
    act(() => {
      emitMock('settings:changed', { key: 'ai.bedrockProfile', value: 'primary1' });
    });
    await waitFor(() => expect(row('Amazon Bedrock')).toHaveTextContent('Using AWS profile primary1'));
    expect(called('list_ai_providers')).toHaveLength(2);
  });

  it('keeps a profile cleared the moment its row appears', async () => {
    // The test above, with its `user.clear` made at the earliest moment instead, and so every
    // time: from a MutationObserver that sees the field arrive with the providers, which is
    // where `findByText` looks too. React yields after every commit (to let the page paint) and
    // runs that commit's passive effects in a later task, so a field that set its draft from the
    // stored value in `useEffect` had that effect still to run when it was already on screen —
    // and the clear made in that task was put back to `default` by it. The typing that followed
    // landed after `default`, and `defaultprimary1` was saved. That is the flake the test above
    // showed under load, where the clear after `findByText` sometimes beat the effect.
    bedrock = { profile: 'default', found: true, chosen: true };
    let cleared = false;
    const observer = new MutationObserver(() => {
      if (cleared) return;
      const field = screen.queryByRole('textbox', { name: 'AWS profile' });
      if (field === null) return;
      cleared = true;
      // `user.clear`'s edit, made synchronously so it cannot wait for the effect.
      fireEvent.change(field, { target: { value: '' } });
    });
    observer.observe(document.body, { childList: true, subtree: true });
    const { user, onChange } = await renderList({ ...settings, 'ai.bedrockProfile': 'default' }, BEDROCK_DEFS).finally(
      () => observer.disconnect(),
    );

    expect(cleared).toBe(true);
    const field = within(row('Amazon Bedrock')).getByRole('textbox', { name: 'AWS profile' });
    await user.type(field, 'primary1{Enter}');
    expect(onChange).toHaveBeenCalledWith('ai.bedrockProfile', 'primary1');
  });

  it('says what to run when the profile does not exist, and offers the API key instead', async () => {
    bedrock = { profile: 'primary1', found: false, chosen: true };
    await renderList({ ...settings, 'ai.defaultProvider': 'bedrock' }, BEDROCK_DEFS);
    expect(row('Amazon Bedrock')).toHaveTextContent('There is no AWS profile named primary1.');
    expect(within(row('Amazon Bedrock')).getByRole('button', { name: 'Add key for Amazon Bedrock' })).toBeInTheDocument();
  });

  it('lists a Bedrock nobody chose only once “Use this” chooses it', async () => {
    // Signing in with a profile runs its credential chain and lands in CloudTrail, so Rust
    // waits for the choice; choosing it must then list its models, or the row offers nothing.
    bedrock = { profile: 'primary1', found: true, chosen: false };
    const { user, onChange } = await renderList(settings, BEDROCK_DEFS);
    expect(row('Amazon Bedrock')).toHaveTextContent('Will use AWS profile primary1 once chosen in Settings › Ask');
    expect(called('list_ai_providers')).toHaveLength(1);

    await user.click(screen.getByRole('radio', { name: 'Use this Amazon Bedrock' }));
    expect(onChange).toHaveBeenCalledWith('ai.defaultProvider', 'bedrock');
    bedrock = { ...bedrock, chosen: true };
    act(() => {
      emitMock('settings:changed', { key: 'ai.defaultProvider', value: 'bedrock' });
    });
    await waitFor(() => expect(row('Amazon Bedrock')).toHaveTextContent('Using AWS profile primary1'));
    expect(called('list_ai_providers')).toHaveLength(2);
    // Choosing a provider that was already listed costs no second round trip.
    act(() => {
      emitMock('settings:changed', { key: 'ai.defaultProvider', value: 'anthropic' });
    });
    expect(called('list_ai_providers')).toHaveLength(2);
  });

  it('says a stored Bedrock key is used in place of the profile', async () => {
    bedrock = { profile: 'primary1', found: true, chosen: false };
    keys.add('bedrock');
    await renderList(settings, BEDROCK_DEFS);
    expect(row('Amazon Bedrock')).toHaveTextContent('Key saved — used instead of AWS profile primary1');
    expect(within(row('Amazon Bedrock')).getByRole('button', { name: 'Remove key for Amazon Bedrock' })).toBeInTheDocument();
  });
});
