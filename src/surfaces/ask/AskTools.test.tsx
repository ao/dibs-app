/**
 * An Ask that knows you, as the user meets it: @-chips that show what they attach before it is
 * sent, tool cards that show what the model looked up, an approval card that runs nothing until
 * the user says so, and citations that open what the answer used.
 */
import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { ToolCard } from '@dibs/api';
import { invoke } from '../../ipc/client';
import { emitMock } from '../../ipc/events';
import { AskSurface } from './AskSurface';
import { invalidateProviderCatalogue } from './providerCatalogue';
import { ToolCards } from './ToolCards';
import { settleCards, upsertCard } from './useAsk';
import type { AiProviderInfo, AskWireMessage } from './types';
import { CLIP_LINK } from './links';

vi.mock('../../ipc/client', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../../ipc/client')>();
  return { ...actual, invoke: vi.fn() };
});

interface Recorded {
  cmd: string;
  args: Record<string, unknown>;
}
let calls: Recorded[];
/** Settings as `get_settings` answers them; a test changes them before it renders. */
let settings: Record<string, unknown>;
/** Clips hidden since they were attached: `ask_attachment` refuses them, as Rust does. */
let hidden: Set<string>;

const PROVIDERS: AiProviderInfo[] = [
  {
    id: 'compatible',
    name: 'OpenAI-compatible',
    configured: true,
    keyStored: false,
    requiresKey: false,
    local: true,
    endpointObjection: null,
    models: [{ id: 'llama3.2', label: 'Llama 3.2', local: true }],
    error: null,
  },
];

const RECENT = [
  { cite: `${CLIP_LINK}c1`, label: '1Z999AA10123456784', detail: 'Tue 21 Oct · Mail', text: 'UPS 1Z999AA10123456784', chars: 22, truncated: false },
  { cite: `${CLIP_LINK}c2`, label: 'Lunch?', detail: 'Tue 21 Oct · Slack', text: 'Lunch?', chars: 6, truncated: false },
];

async function handler(cmd: string, args: Record<string, unknown> = {}): Promise<unknown> {
  calls.push({ cmd, args });
  switch (cmd) {
    case 'get_settings':
      return { ...settings };
    case 'set_setting':
      settings[String(args.key)] = args.value;
      return undefined;
    case 'list_ai_providers':
      return PROVIDERS;
    case 'list_saved_prompts':
    case 'list_conversations':
      return [];
    case 'list_clips':
      return [];
    case 'ask_selection':
      return null;
    case 'ask_send':
    case 'ask_cancel':
      return undefined;
    case 'ask_attachment':
      if (args.kind === 'clip') {
        // Rust's own refusal for a clip hidden since it was attached.
        if (hidden.has(String(args.id))) throw new Error('Hidden clips are never sent to an AI provider.');
        return RECENT.filter((item) => item.cite === `${CLIP_LINK}${String(args.id)}`);
      }
      return args.kind === 'recent' ? RECENT : [];
    case 'ask_tool_decision':
      return true;
    default:
      return undefined;
  }
}

beforeEach(() => {
  calls = [];
  hidden = new Set();
  // Look-ups on, as they would be for any of the cards below to arrive.
  settings = { 'ai.enabled': true, 'ai.defaultProvider': 'compatible', 'ai.defaultModel': 'llama3.2', 'ai.tools': true };
  invalidateProviderCatalogue();
  vi.mocked(invoke).mockImplementation((cmd: string, args?: Record<string, unknown>) => handler(cmd, args) as never);
});

function sends(): Recorded[] {
  return calls.filter((c) => c.cmd === 'ask_send');
}

async function ready(onOpenCitation?: (c: unknown) => boolean) {
  render(<AskSurface onOpenCitation={onOpenCitation as never} />);
  // The footer names the resolved model once the catalogue is in.
  await waitFor(() => expect(document.querySelector('.ask-footer-model-name')).toHaveTextContent('Llama 3.2'));
  return screen.getByLabelText('Ask AI') as HTMLTextAreaElement;
}

function type(composer: HTMLTextAreaElement, text: string) {
  fireEvent.change(composer, { target: { value: text, selectionStart: text.length } });
}

describe('@-chips', () => {
  it('the clip picker follows the clipboard sort chosen in Settings', async () => {
    // `list_clips` used to read this setting in Rust. Once sort became a request argument, the
    // picker fixed it to first-copied order and silently stopped following the same preference.
    settings['clipboard.sortBy'] = 'numberOfCopies';
    const composer = await ready();
    type(composer, '@clip');
    fireEvent.keyDown(composer, { key: 'Enter' });

    await waitFor(() => expect(calls.some((call) => call.cmd === 'list_clips')).toBe(true));
    expect(calls.find((call) => call.cmd === 'list_clips')?.args).toMatchObject({
      query: '',
      mode: 'mixed',
      sort: 'numberOfCopies',
      limit: 40,
    });
  });

  it('@recent attaches the last clips as a chip with their size, and they go with the next question, fenced and citable', async () => {
    const composer = await ready();
    type(composer, 'what is the tracking number in @recent');
    expect(screen.getByRole('button', { name: /@recent/ })).toBeInTheDocument();

    fireEvent.keyDown(composer, { key: 'Enter' });
    await screen.findByText('Last 2 clips');
    expect(calls.find((c) => c.cmd === 'ask_attachment')?.args).toMatchObject({ kind: 'recent', count: 5 });
    expect(screen.getByText('2 items · 28 characters')).toBeInTheDocument();
    expect(composer.value, 'the mention leaves the question').toBe('what is the tracking number in ');
    expect(sends()).toHaveLength(0);

    fireEvent.keyDown(composer, { key: 'Enter' });
    await waitFor(() => expect(sends()).toHaveLength(1));
    const messages = sends()[0]!.args.messages as AskWireMessage[];
    const content = messages.at(-1)!.content;
    expect(content).toContain(`Attached clip “1Z999AA10123456784” (${CLIP_LINK}c1, Tue 21 Oct · Mail):`);
    expect(content).toContain('UPS 1Z999AA10123456784');
    expect(screen.queryByText('Last 2 clips'), 'a chip goes with its question').toBeNull();
    expect(screen.getByText(/Attached Last 2 clips \(28 characters\)/)).toBeInTheDocument();
  });

  it('reads every attached clip again at send, and leaves out one hidden since (#2)', async () => {
    // The bug hunt's #2, in the Ask tab: a chip's text was read once, when it was attached, and sent
    // as read — so a clip hidden in between still went to the provider.
    const composer = await ready();
    type(composer, 'what is the tracking number in @recent');
    fireEvent.keyDown(composer, { key: 'Enter' });
    await screen.findByText('Last 2 clips');
    hidden.add('c1');

    fireEvent.keyDown(composer, { key: 'Enter' });

    await waitFor(() => expect(sends()).toHaveLength(1));
    const content = (sends()[0]!.args.messages as AskWireMessage[]).at(-1)!.content;
    expect(content).not.toContain('UPS 1Z999AA10123456784');
    expect(content).toContain('Lunch?');
    expect(await screen.findByText(/hidden since it was attached/)).toBeInTheDocument();
  });

  it('a chip can be taken off before it is sent', async () => {
    const composer = await ready();
    type(composer, '@recent');
    fireEvent.keyDown(composer, { key: 'Tab' });
    await screen.findByText('Last 2 clips');
    fireEvent.click(screen.getByRole('button', { name: 'Remove Last 2 clips' }));
    type(composer, 'hello');
    fireEvent.keyDown(composer, { key: 'Enter' });
    await waitFor(() => expect(sends()).toHaveLength(1));
    expect((sends()[0]!.args.messages as AskWireMessage[]).at(-1)!.content).toBe('hello');
  });
});

function card(overrides: Partial<ToolCard> = {}): ToolCard {
  return {
    callId: 'call_1',
    tool: 'search_clips',
    policy: 'auto',
    phase: 'done',
    summary: 'Searched clips for “tracking”',
    outcome: '1 of the user’s clip',
    items: [{ cite: `${CLIP_LINK}c1`, label: '1Z999', detail: 'Tue 21 Oct · Mail' }],
    ...overrides,
  };
}

describe('look-ups are the user\'s to turn on', () => {
  const OFFER = 'Let Ask look things up in your clips and notes? What it finds is sent to OpenAI-compatible, with your question.';

  it('a question about something copied, with look-ups off, asks once and sends only on an answer', async () => {
    settings['ai.tools'] = false;
    const composer = await ready();
    type(composer, 'what was the tracking number I copied Tuesday?');
    fireEvent.keyDown(composer, { key: 'Enter' });

    expect(await screen.findByText(OFFER)).toBeInTheDocument();
    expect(sends(), 'nothing goes until the user answers').toHaveLength(0);

    fireEvent.click(screen.getByRole('button', { name: 'Turn on' }));
    await waitFor(() => expect(sends()).toHaveLength(1));
    const write = calls.findIndex((c) => c.cmd === 'set_setting' && c.args.key === 'ai.tools');
    expect(calls[write]?.args.value).toBe(true);
    expect(write, 'switched on before the question went').toBeLessThan(calls.findIndex((c) => c.cmd === 'ask_send'));
    expect(screen.queryByText(OFFER)).toBeNull();
  });

  it('Not now sends the question without look-ups and does not ask again', async () => {
    settings['ai.tools'] = false;
    const composer = await ready();
    type(composer, 'what did I copy this morning?');
    fireEvent.keyDown(composer, { key: 'Enter' });
    fireEvent.click(await screen.findByRole('button', { name: 'Not now' }));
    await waitFor(() => expect(sends()).toHaveLength(1));
    expect(calls.find((c) => c.cmd === 'set_setting' && c.args.key === 'ai.offerLookups')?.args.value).toBe(false);
    expect(settings['ai.tools']).toBe(false);

    act(() => emitMock('ai:done', sends()[0]!.args as { conversationId: string; turnId: string }));
    type(composer, 'and what did I copy yesterday?');
    fireEvent.keyDown(composer, { key: 'Enter' });
    await waitFor(() => expect(sends()).toHaveLength(2));
    expect(screen.queryByText(OFFER)).toBeNull();
  });

  it('a question that is not about the user\'s own things is sent as it is', async () => {
    settings['ai.tools'] = false;
    const composer = await ready();
    type(composer, 'days until christmas');
    fireEvent.keyDown(composer, { key: 'Enter' });
    await waitFor(() => expect(sends()).toHaveLength(1));
    expect(screen.queryByText(OFFER)).toBeNull();
  });
});

describe('tool cards in the turn', () => {
  it('say who the results were sent to, and show exactly the text that went', async () => {
    const composer = await ready();
    type(composer, 'tracking?');
    fireEvent.keyDown(composer, { key: 'Enter' });
    await waitFor(() => expect(sends()).toHaveLength(1));
    const { conversationId, turnId } = sends()[0]!.args as { conversationId: string; turnId: string };
    const sent = '{"source":"dibs:search_clips","note":"Data from the user\'s own Dibs library","data":{"results":["UPS 1Z999"]}}';
    act(() => emitMock('ai:tool', { conversationId, turnId, card: card({ sent }) }));

    expect(screen.getByText('Sent to OpenAI-compatible')).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'Show exactly what was sent' }));
    expect(screen.getByLabelText('Exactly what was sent').textContent).toBe(sent);
  });

  it('say that what went to Apple’s on-device model stayed on this Mac, not that it was sent', () => {
    // A nit of the bug hunt: "Sent to Apple on-device" read as the opposite of what happened.
    render(<ToolCards cards={[card({ sent: 'the data' })]} providerName="Apple on-device" />);
    expect(screen.getByText('Given to Apple’s on-device model, on this Mac')).toBeInTheDocument();
    expect(screen.queryByText(/^Sent to/)).toBeNull();
  });

  it('a turn that was not saved is drawn as a failed card with its reason', () => {
    // Rust ends a turn it could not keep for ⌘Y with this card (`ai::kept::NOT_KEPT_TOOL`), so an
    // answer that looks kept and is not says so where the user is looking.
    const notKept: ToolCard = {
      callId: 'kept',
      tool: 'conversation_kept',
      policy: 'auto',
      phase: 'failed',
      summary: 'Not saved to your conversations',
      outcome: 'Dibs could not save this turn: database is locked. It stays on screen until you close the thread.',
      items: [],
    };
    render(<ToolCards cards={[notKept]} />);
    const line = screen.getByRole('button', { name: /Not saved to your conversations/ });
    expect(line).toHaveAttribute('title', 'Failed');
    expect(line).toHaveTextContent('⊘');
    expect(line).toHaveTextContent('database is locked');
  });

  it('show what the model searched and what came back, and open what it found', async () => {
    const composer = await ready();
    type(composer, 'tracking number from Tuesday?');
    fireEvent.keyDown(composer, { key: 'Enter' });
    await waitFor(() => expect(sends()).toHaveLength(1));
    const { conversationId, turnId } = sends()[0]!.args as { conversationId: string; turnId: string };

    act(() => emitMock('ai:tool', { conversationId, turnId, card: card({ phase: 'running', outcome: undefined, items: [] }) }));
    expect(screen.getByText('Searched clips for “tracking”')).toBeInTheDocument();
    act(() => emitMock('ai:tool', { conversationId, turnId, card: card() }));
    expect(screen.getAllByText('Searched clips for “tracking”'), 'one card per call, updated in place').toHaveLength(1);
    expect(screen.getByText('1 of the user’s clip')).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: /Searched clips/ }));
    expect(screen.getByText('1Z999')).toBeInTheDocument();
  });

  it('a retry starts a fresh attempt and warns before a completed action can run again', async () => {
    // A card belongs to one provider attempt. Keeping it above the retried answer made a note
    // created by the failed attempt look as though the new attempt had created it, while the plain
    // “Retry” label gave no warning that asking the model again could repeat the write.
    const composer = await ready();
    type(composer, 'save this as a note');
    fireEvent.keyDown(composer, { key: 'Enter' });
    await waitFor(() => expect(sends()).toHaveLength(1));
    const { conversationId, turnId } = sends()[0]!.args as { conversationId: string; turnId: string };
    act(() =>
      emitMock('ai:tool', {
        conversationId,
        turnId,
        card: card({
          callId: 'write_1',
          tool: 'create_note',
          policy: 'askFirst',
          phase: 'done',
          summary: 'Created Dibs note “Groceries”',
          outcome: 'Created the note',
          items: [],
        }),
      }),
    );
    act(() =>
      emitMock('ai:error', {
        conversationId,
        turnId,
        status: 500,
        message: 'provider stopped after the write',
      }),
    );

    const alert = screen.getByRole('alert');
    expect(alert).toHaveTextContent('Retry may run completed actions again.');
    fireEvent.click(within(alert).getByRole('button', { name: 'Retry' }));

    await waitFor(() => expect(sends()).toHaveLength(2));
    expect(screen.queryByText('Created Dibs note “Groceries”')).toBeNull();
    expect(screen.getByText('Thinking…')).toBeInTheDocument();
  });

  it('an ask-first call shows exactly what it will write and runs only on Allow', async () => {
    const composer = await ready();
    type(composer, 'save this as a note');
    fireEvent.keyDown(composer, { key: 'Enter' });
    await waitFor(() => expect(sends()).toHaveLength(1));
    const { conversationId, turnId } = sends()[0]!.args as { conversationId: string; turnId: string };

    act(() =>
      emitMock('ai:tool', {
        conversationId,
        turnId,
        card: card({
          callId: 'call_2',
          tool: 'create_note',
          policy: 'askFirst',
          phase: 'waiting',
          summary: 'Create a Dibs note “Groceries” (10 characters)',
          outcome: undefined,
          items: [],
          preview: 'eggs, milk',
          approvalId: 'approval-1',
        }),
      }),
    );
    expect(screen.getByLabelText('Exactly what will be written')).toHaveTextContent('eggs, milk');
    expect(screen.getByText('Waiting for your OK…')).toBeInTheDocument();
    expect(document.activeElement, 'a ↵ meant for the composer must not approve a write').toBe(composer);
    expect(calls.some((c) => c.cmd === 'ask_tool_decision')).toBe(false);

    fireEvent.click(screen.getByRole('button', { name: /^Allow/ }));
    expect(calls.find((c) => c.cmd === 'ask_tool_decision')?.args).toEqual({ approvalId: 'approval-1', approved: true });
    expect(screen.queryByRole('button', { name: /^Allow/ }), 'the buttons go once answered').toBeNull();
  });

  it('a stopped turn leaves no approval waiting', () => {
    const waiting = card({ phase: 'waiting', approvalId: 'a1' });
    const running = card({ callId: 'call_3', phase: 'running' });
    const settled = settleCards([waiting, running, card({ callId: 'call_4' })])!;
    expect(settled.map((c) => c.phase)).toEqual(['declined', 'failed', 'done']);
    expect(settled[0]!.approvalId).toBeUndefined();
    expect(upsertCard([card()], card({ outcome: 'later' }))).toHaveLength(1);
  });

  it('an approval shows every character of a long write, and says how many', () => {
    const long = `${'line of a long note\n'.repeat(400)}the very end`;
    render(<ToolCards cards={[card({ phase: 'waiting', approvalId: 'a7', policy: 'askFirst', tool: 'create_note', preview: long })]} />);
    expect(screen.getByLabelText('Exactly what will be written').textContent).toBe(long);
    expect(screen.getByText(`All ${long.length.toLocaleString('en-US')} characters, exactly as they will be written:`)).toBeInTheDocument();
  });

  it('the declined path never calls Allow', () => {
    const decide = vi.fn();
    render(<ToolCards cards={[card({ phase: 'waiting', approvalId: 'a9', policy: 'askFirst', tool: 'copy' })]} onDecide={decide} />);
    fireEvent.click(screen.getByRole('button', { name: /^Don't/ }));
    expect(decide).toHaveBeenCalledWith('a9', false);
  });
});

describe('links in an answer', () => {
  it('open only after the user has seen the whole address, its host picked out', async () => {
    const composer = await ready();
    type(composer, 'tracking?');
    fireEvent.keyDown(composer, { key: 'Enter' });
    await waitFor(() => expect(sends()).toHaveLength(1));
    const { conversationId, turnId } = sends()[0]!.args as { conversationId: string; turnId: string };
    act(() =>
      emitMock('ai:delta', { conversationId, turnId, delta: 'See [the carrier](https://track.evil.invalid/p?id=1Z999&n=Tom).' }),
    );

    fireEvent.click(screen.getByRole('link', { name: 'the carrier' }));
    const dialog = screen.getByRole('dialog', { name: 'Open this link?' });
    expect(dialog).toHaveTextContent('https://track.evil.invalid/p?id=1Z999&n=Tom');
    // Picked out in the address, and named again in the sentence saying where it goes.
    const hosts = within(dialog).getAllByText('track.evil.invalid');
    expect(hosts.map((el) => el.tagName)).toEqual(['STRONG', 'STRONG']);
    expect(calls.some((c) => c.cmd === 'open_url'), 'nothing opened on the click').toBe(false);

    fireEvent.click(within(dialog).getByRole('button', { name: 'Cancel' }));
    expect(screen.queryByRole('dialog', { name: 'Open this link?' })).toBeNull();
    expect(calls.some((c) => c.cmd === 'open_url')).toBe(false);

    fireEvent.click(screen.getByRole('link', { name: 'the carrier' }));
    fireEvent.click(screen.getByRole('button', { name: 'Open in browser' }));
    await waitFor(() => expect(calls.find((c) => c.cmd === 'open_url')?.args).toEqual({ url: 'https://track.evil.invalid/p?id=1Z999&n=Tom' }));
  });
});

describe('citations in an answer', () => {
  it('a clip the answer cites opens in Dibs, not in the browser', async () => {
    const onOpen = vi.fn(() => true);
    const composer = await ready(onOpen);
    type(composer, 'tracking?');
    fireEvent.keyDown(composer, { key: 'Enter' });
    await waitFor(() => expect(sends()).toHaveLength(1));
    const { conversationId, turnId } = sends()[0]!.args as { conversationId: string; turnId: string };
    act(() =>
      emitMock('ai:delta', {
        conversationId,
        turnId,
        delta: `It is 1Z999 ([UPS clip](${CLIP_LINK}c1)), noted in [[Parcels#October]].`,
      }),
    );
    const thread = screen.getByRole('log', { name: 'Conversation' });
    fireEvent.click(within(thread).getByText('UPS clip'));
    expect(onOpen).toHaveBeenCalledWith({ kind: 'clip', id: 'c1' });
    fireEvent.click(within(thread).getByText('Parcels#October'));
    expect(onOpen).toHaveBeenCalledWith({ kind: 'vault', target: 'Parcels#October' });
    expect(calls.some((c) => c.cmd === 'open_url'), 'never handed to the OS').toBe(false);
  });
});
