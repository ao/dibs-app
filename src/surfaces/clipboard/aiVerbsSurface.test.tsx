/**
 * The one-key verbs in the window — ⌘⇧R rewrite, ⌘⇧S summarise, ⌘⇧T translate — on the row under
 * the cursor in All, streamed into the field's card through `ask_verb`.
 *
 * `aiVerbs.test.ts` holds which key is which verb and what each works on; this holds the
 * assembled surface: what reaches Rust, what the card names, that ↵ pastes the finished turn and
 * ⌘C keeps it as a *new clip*, that a hidden clip and Ask off are refused before Rust is asked, that
 * a refusal with a door opens System Settings, and that the `?` sheet lists the three.
 */
import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import userEvent, { type UserEvent } from '@testing-library/user-event';
import type { Clip } from '@dibs/api';
import { beforeEach, describe, expect, it, vi } from 'vitest';

vi.mock('../../ipc/client', () => import('./testing'));

import { ClipboardSurface } from './ClipboardSurface';
import { invalidateProviderCatalogue } from '../ask/providerCatalogue';
import { callsTo, defaultFakeSettings, emitMock, fake, holdCommand, makeClip, resetFake, withAiProvider } from './testing';

const PARAGRAPH = makeClip({ id: 'p1', previewText: 'teh quick brown fox jumpd over the lazy dog' });
const TOKEN = makeClip({ id: 's1', previewText: 'Deploy token', meta: { label: 'Deploy token', secret: true } });

beforeEach(() => {
  resetFake();
  fake.settings = { ...defaultFakeSettings(), 'ai.enabled': true, 'ai.defaultProvider': 'anthropic' };
  withAiProvider();
  invalidateProviderCatalogue();
});

async function renderAll(clips: Clip[] = [PARAGRAPH]): Promise<UserEvent> {
  fake.clips = clips.map((clip) => ({ ...clip }));
  const user = userEvent.setup();
  render(<ClipboardSurface />);
  await waitFor(() => expect(callsTo('get_settings').length).toBeGreaterThan(0));
  if (clips.length > 0) await waitFor(() => expect(screen.queryAllByRole('option').length).toBeGreaterThan(0));
  return user;
}

const field = () => screen.getByLabelText('Search everything') as HTMLInputElement;
const card = () => screen.queryByRole('region', { name: 'Answer from Ask AI' });

/** ⌘⇧ and a physical key, as WebKit sends it. */
function chord(code: 'KeyR' | 'KeyS' | 'KeyT'): void {
  fireEvent.keyDown(field(), { key: code.slice(3), code, metaKey: true, shiftKey: true });
}

/** The last `ask_verb`'s ids, to stream into it as Rust would. */
function lastVerb() {
  const args = callsTo('ask_verb').at(-1)!.args;
  return { conversationId: String(args.conversationId), turnId: String(args.turnId), args };
}

describe('⌘⇧S, ⌘⇧R, ⌘⇧T on the row under the cursor', () => {
  it('summarises the clip through ask_verb — never ask_send — with the provider saved for Ask', async () => {
    await renderAll();
    chord('KeyS');

    await waitFor(() => expect(callsTo('ask_verb')).toHaveLength(1));
    expect(lastVerb().args).toMatchObject({
      verb: 'summarise',
      source: { kind: 'clip', id: 'p1' },
      provider: 'anthropic',
      model: 'claude-opus-5',
      target: null,
    });
    expect(callsTo('ask_send')).toHaveLength(0);
    await waitFor(() => expect(within(card()!).getByText('Summary')).toBeInTheDocument());
  });

  it('streams into the card; ↵ pastes the finished turn, and ⌘C keeps it as a new clip', async () => {
    const user = await renderAll();
    chord('KeyR');
    await waitFor(() => expect(callsTo('ask_verb')).toHaveLength(1));
    const { conversationId, turnId } = lastVerb();
    act(() => emitMock('ai:delta', { conversationId, turnId, delta: 'The quick brown fox jumped over the lazy dog.' }));
    act(() => emitMock('ai:done', { conversationId, turnId }));
    await screen.findByText('The quick brown fox jumped over the lazy dog.');

    // ⌘C files and copies it through one command. Rust's returned outcome is authoritative;
    // clip events only refresh the list and cannot settle clipboard delivery early.
    await user.keyboard('{Meta>}c{/Meta}');
    await waitFor(() => expect(callsTo('push_clip').map((call) => call.args.text)).toEqual([
      'The quick brown fox jumped over the lazy dog.',
    ]));
    expect(callsTo('copy_text')).toHaveLength(0);
    expect(await screen.findByText('Copied and kept in your history.')).toBeInTheDocument();

    await user.keyboard('{Enter}');
    await waitFor(() => expect(callsTo('paste_text')).toHaveLength(1));
    expect(callsTo('paste_text')[0]!.args).toEqual({ text: 'The quick brown fox jumped over the lazy dog.', turnId });
  });

  it('waits for clipboard delivery before reporting that a field answer was kept', async () => {
    const user = await renderAll();
    chord('KeyR');
    await waitFor(() => expect(callsTo('ask_verb')).toHaveLength(1));
    const { conversationId, turnId } = lastVerb();
    act(() => emitMock('ai:delta', { conversationId, turnId, delta: 'The rewritten answer.' }));
    act(() => emitMock('ai:done', { conversationId, turnId }));
    await screen.findByText('The rewritten answer.');

    fake.pushClipOutcome = {
      copied: false,
      kept: true,
      message: 'Kept in your history, but not copied — the clipboard is unavailable',
    };
    const release = holdCommand('push_clip');
    await user.keyboard('{Meta>}c{/Meta}');
    await waitFor(() => expect(callsTo('push_clip')).toHaveLength(1));
    act(() => emitMock('clip:added', makeClip({ id: 'kept', previewText: 'The rewritten answer.' })));
    expect(screen.queryByText(/Copied and kept/)).toBeNull();
    release();

    expect(await screen.findByText(/Kept in your history, but not copied/)).toBeInTheDocument();
  });

  it('says it was copied, and not kept, when capture never records it', async () => {
    // Capture paused, or an app in front that Dibs ignores: the board has the text and the
    // history does not, and "kept as a new clip" would be the one thing on screen that is untrue.
    const user = await renderAll();
    chord('KeyS');
    await waitFor(() => expect(callsTo('ask_verb')).toHaveLength(1));
    const { conversationId, turnId } = lastVerb();
    act(() => emitMock('ai:delta', { conversationId, turnId, delta: 'The gist.' }));
    act(() => emitMock('ai:done', { conversationId, turnId }));
    await screen.findByText('The gist.');
    fake.pushClipOutcome = {
      copied: true,
      kept: false,
      message: 'Copied, but not kept in your history — capture is paused.',
    };

    await user.keyboard('{Meta>}c{/Meta}');

    expect(
      await screen.findByText(/Copied, but not kept in your history/),
    ).toBeInTheDocument();
    expect(screen.queryByText(/kept as a new clip/)).toBeNull();
  });

  it('uses the command outcome rather than inferring history success from row events', async () => {
    // Direct insertion emits its row event before the separate clipboard write. The command's
    // result is the only observation that covers both, so row refreshes never choose this toast.
    const user = await renderAll();
    chord('KeyS');
    await waitFor(() => expect(callsTo('ask_verb')).toHaveLength(1));
    const { conversationId, turnId } = lastVerb();
    act(() => emitMock('ai:delta', { conversationId, turnId, delta: 'The gist.' }));
    act(() => emitMock('ai:done', { conversationId, turnId }));
    await screen.findByText('The gist.');

    const release = holdCommand('push_clip');
    await user.keyboard('{Meta>}c{/Meta}');
    await waitFor(() => expect(callsTo('push_clip')).toHaveLength(1));
    act(() => emitMock('clip:updated', makeClip({ id: 'was-there', previewText: 'The gist.' })));
    expect(screen.queryByText(/Copied and kept/)).toBeNull();
    release();

    expect(await screen.findByText('Copied and kept in your history.')).toBeInTheDocument();
  });

  it('says on the card when only the start of the text was worked on', async () => {
    // Rust caps what Apple's 4,096-token window can take; ↵ then replaces the user's whole
    // selection with the summary of part of it — which must not be a surprise.
    fake.verbResults.summarise = {
      started: true,
      title: 'Summary',
      via: 'Apple on-device model',
      onDevice: true,
      sourceLabel: 'a long report',
      chars: 4_000,
      truncated: true,
    };
    await renderAll();
    chord('KeyS');
    await waitFor(() => expect(card()).not.toBeNull());
    expect(await within(card()!).findByText(/Only the first 4,000 characters were summarised/)).toBeInTheDocument();
  });

  it('refuses a row with no text of its own, rather than sending the search that found it', async () => {
    const user = await renderAll([]);
    await user.type(field(), 'saf');
    await waitFor(() => expect(screen.queryAllByRole('option')[0]?.getAttribute('data-type')).toBe('app'));
    chord('KeyR');
    expect(await screen.findByText('Safari has no text to rewrite.')).toBeInTheDocument();
    expect(callsTo('ask_verb')).toHaveLength(0);
  });

  it('refuses a hidden clip before Rust is asked, in Rust’s words', async () => {
    await renderAll([TOKEN]);
    chord('KeyR');
    expect(await screen.findByText('Hidden clips are never sent to an AI provider.')).toBeInTheDocument();
    expect(callsTo('ask_verb')).toHaveLength(0);
    expect(card()).toBeNull();
  });

  it('works on what is typed when the row has no text, and says when there is nothing at all', async () => {
    const user = await renderAll([]);
    chord('KeyR');
    expect(await screen.findByText('Nothing to rewrite here.')).toBeInTheDocument();
    expect(callsTo('ask_verb')).toHaveLength(0);

    await user.type(field(), 'bonjour tout le monde');
    await waitFor(() => expect(callsTo('list_clips').at(-1)?.args.query).toBe('bonjour tout le monde'));
    chord('KeyT');
    await waitFor(() => expect(callsTo('ask_verb')).toHaveLength(1));
    expect(lastVerb().args.source).toEqual({ kind: 'text', text: 'bonjour tout le monde' });
  });

  it('with Ask AI off, a rewrite says where Ask is turned on and calls nothing; a translation still asks Rust', async () => {
    fake.settings['ai.enabled'] = false;
    await renderAll();
    chord('KeyR');
    expect(await screen.findByText('Ask AI is off, so nothing is rewritten — Settings › Ask turns it on.')).toBeInTheDocument();
    expect(callsTo('ask_verb')).toHaveLength(0);
    expect(callsTo('list_ai_providers')).toHaveLength(0);

    // Apple translates on this Mac with no model, so Rust decides; nothing reads the catalogue.
    chord('KeyT');
    await waitFor(() => expect(callsTo('ask_verb')).toHaveLength(1));
    expect(lastVerb().args).toMatchObject({ verb: 'translate', provider: null, model: null });
    expect(callsTo('list_ai_providers')).toHaveLength(0);
  });

  it('shows a refusal with a door, and its button — or ↵ — opens System Settings there', async () => {
    fake.verbResults.translate = {
      started: false,
      message: 'French is not downloaded for translation on this Mac.',
      settingsPane: 'translationLanguages',
    };
    const user = await renderAll();
    chord('KeyT');

    await waitFor(() => expect(card()).not.toBeNull());
    expect(await within(card()!).findByText('French is not downloaded for translation on this Mac.')).toBeInTheDocument();
    await user.click(within(card()!).getByRole('button', { name: 'Open Translation Languages settings' }));
    await waitFor(() =>
      expect(callsTo('ask_open_settings_pane').map((call) => call.args)).toEqual([{ pane: 'translationLanguages' }]),
    );
    await user.keyboard('{Enter}');
    await waitFor(() => expect(callsTo('ask_open_settings_pane')).toHaveLength(2));
    expect(callsTo('paste_text')).toHaveLength(0);
  });

  it('asks before a translation this Mac cannot make goes to a model, and ↵ is the yes (#4)', async () => {
    // The bug hunt's #4 and the owner's rule: never a quiet fallback to a hosted provider. Rust
    // answers `started: false` with why and who would do it; nothing is sent until ↵.
    fake.verbResults.translate = {
      started: false,
      message: 'On-device translation needs macOS 26. ↵ translates it with Claude Opus 5 · Anthropic instead — the text is sent to Anthropic.',
      settingsPane: null,
      offer: 'Claude Opus 5 · Anthropic',
    };
    const user = await renderAll();
    chord('KeyT');

    await waitFor(() => expect(card()).not.toBeNull());
    expect(await within(card()!).findByText(/On-device translation needs macOS 26\./)).toBeInTheDocument();
    expect(within(card()!).getByRole('button', { name: 'Translate with Claude Opus 5 · Anthropic' })).toBeInTheDocument();
    expect(callsTo('ask_verb')).toHaveLength(1);
    expect(callsTo('ask_verb')[0]!.args.viaModel).not.toBe(true);

    fake.verbResults = {};
    await user.keyboard('{Enter}');

    await waitFor(() => expect(callsTo('ask_verb')).toHaveLength(2));
    expect(callsTo('ask_verb')[1]!.args).toMatchObject({ verb: 'translate', viaModel: true, source: { kind: 'clip', id: 'p1' } });
    expect(callsTo('ask_send')).toHaveLength(0);
    expect(callsTo('paste_text')).toHaveLength(0);
  });

  it('sends a translation the user said yes to only to the model the card named, even if Ask’s choice moved since', async () => {
    // The re-check of #4: ↵ on "Translate with Claude Opus 5 · Anthropic" asked again with whatever
    // Ask had saved by then — another provider chosen in Settings while the card was up got the
    // text, which the user had agreed to send to Anthropic.
    fake.aiProviders = [
      ...fake.aiProviders,
      {
        id: 'openai',
        name: 'OpenAI',
        configured: true,
        keyStored: true,
        requiresKey: true,
        local: false,
        endpointObjection: null,
        models: [{ id: 'gpt-5', label: 'GPT-5', provider: 'openai', local: false }],
        error: null,
      },
    ];
    fake.verbResults.translate = {
      started: false,
      message: 'On-device translation needs macOS 26. ↵ translates it with claude-opus-5 · Anthropic instead — the text is sent to Anthropic.',
      settingsPane: null,
      offer: 'claude-opus-5 · Anthropic',
    };
    const user = await renderAll();
    chord('KeyT');
    await waitFor(() => expect(within(card()!).getByRole('button', { name: /Translate with claude-opus-5/ })).toBeInTheDocument());
    const offered = callsTo('ask_verb')[0]!.args;
    expect(offered).toMatchObject({ provider: 'anthropic' });

    // Ask's provider moves to OpenAI while the card is up — Settings › Ask, in the app.
    fake.settings['ai.defaultProvider'] = 'openai';
    fake.settings['ai.defaultModel'] = 'gpt-5';
    act(() => emitMock('settings:changed', { key: 'ai.defaultProvider', value: 'openai' }));
    act(() => emitMock('settings:changed', { key: 'ai.defaultModel', value: 'gpt-5' }));
    await act(async () => {});
    expect(card()).not.toBeNull();

    fake.verbResults = {};
    await user.keyboard('{Enter}');

    await waitFor(() => expect(callsTo('ask_verb')).toHaveLength(2));
    expect(callsTo('ask_verb')[1]!.args).toMatchObject({ viaModel: true, provider: offered.provider, model: offered.model });
  });

  it('names who answered, and that it was on this Mac', async () => {
    fake.verbResults.summarise = {
      started: true,
      title: 'Summary',
      via: 'Apple on-device model',
      onDevice: true,
      sourceLabel: 'teh quick brown fox jumpd over the lazy dog',
      chars: 43,
      truncated: false,
    };
    await renderAll();
    chord('KeyS');
    await waitFor(() => expect(within(card()!).getByText(/Apple on-device model · on this Mac/)).toBeInTheDocument());
  });

  it('is listed on the ? sheet as three keys that work from every row', async () => {
    const user = await renderAll();
    await user.type(field(), '?');
    const keys = await screen.findByRole('region', { name: 'Keys on every row' });
    expect(keys).toHaveTextContent('⌘⇧R rewrite it');
    expect(keys).toHaveTextContent('⌘⇧S summarise it');
    expect(keys).toHaveTextContent('⌘⇧T translate it');
  });
});
