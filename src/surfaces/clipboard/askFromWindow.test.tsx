/**
 * Reaching Ask from inside the window.
 *
 * "there should be a shortcut/hotkey shown to 'Ask AI' directly from the main Dibs
 * Window.. right now you can only get to it from the alt+space hotkey."
 *
 * Ask stopped being a tab when it became a verb, which was right — three of the four old tabs
 * were nouns and Ask was the odd one out. But the redesign left it reachable only by a
 * *global* chord or by running `ai.ask` on a clip, so from inside the window there was no
 * door and nothing on screen said there was one. A verb still needs a door, and the door has
 * to be visible.
 */
import { render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { beforeEach, describe, expect, it } from 'vitest';

vi.mock('../../ipc/client', () => import('./testing'));

import { ClipboardSurface } from './ClipboardSurface';
import {
  callsTo,
  defaultFakeSettings,
  fake,
  makeClip,
  resetFake,
  withAiProvider,
} from './testing';
import { formatAccelerator } from './accelerator';

beforeEach(() => {
  resetFake();
  fake.settings = defaultFakeSettings();
  fake.clips = [makeClip({ id: 'c1', previewText: 'a clip' })];
  // Ask draws a key prompt with nothing configured, and a composer with something. The
  // question-carrying assertions are about the composer.
  withAiProvider();
});

async function renderHub() {
  const user = userEvent.setup();
  render(<ClipboardSurface />);
  await waitFor(() => expect(callsTo('list_clips').length).toBeGreaterThan(0));
  return user;
}

function mode(): string | null {
  return document.querySelector('.dibs-hub-root')!.getAttribute('data-mode');
}

function searchField(): HTMLInputElement {
  return screen.getByLabelText('Search everything') as HTMLInputElement;
}

/**
 * The Ask chord as this environment resolves it.
 *
 * jsdom reports a non-Apple platform, so `CmdOrCtrl` becomes Control here. Derived rather
 * than written as a literal, so the test stays about the binding and not about the runner.
 */
const ASK_CHORD = '{Control>}{Shift>}A{/Shift}{/Control}';

describe('the Ask chord, while Ask AI is off — as Dibs ships', () => {
  it('opens the Ask card, keeping what you typed for the question', async () => {
    // ⌘⇧A and ⌘5 are one door now. With Ask AI off the door leads to the card that turns it
    // on, and the question the user typed waits for them rather than being thrown away.
    const user = await renderHub();
    await waitFor(() => expect(callsTo('get_settings').length).toBeGreaterThan(0));
    await user.type(searchField(), 'why is the sky blue');

    await user.keyboard(ASK_CHORD);

    await waitFor(() => expect(mode()).toBe('ask'));
    expect(screen.getByRole('region', { name: 'Ask AI is off' })).toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: /^Turn on Ask AI/ }));
    const composer = await screen.findByLabelText('Ask AI');
    await waitFor(() => expect((composer as HTMLTextAreaElement).value).toBe('why is the sky blue'));
  });

  it('is named in the footer as ⌘5, because the tab is there either way', async () => {
    await renderHub();
    await waitFor(() => expect(callsTo('get_settings').length).toBeGreaterThan(0));

    const hint = await screen.findByText('ask AI');
    expect(hint.parentElement?.textContent).toContain('⌘5');
  });
});

describe('the Ask chord', () => {
  // Premise: a user who has turned Ask AI on (`ai.enabled` ships off).
  beforeEach(() => {
    fake.settings['ai.enabled'] = true;
  });

  it('opens Ask from the list', async () => {
    const user = await renderHub();
    expect(mode()).toBe('all');

    await user.keyboard(ASK_CHORD);

    await waitFor(() => expect(mode()).toBe('ask'));
  });

  it('is named in the footer as ⌘5, the chord the tab prints', async () => {
    // ⌘⇧A still opens Ask, but one door is named, and it is the one on the tab.
    await renderHub();

    const hint = await screen.findByText('ask AI');
    expect(hint.parentElement?.textContent).toContain('⌘5');
    expect(hint.parentElement?.textContent).not.toContain(formatAccelerator('CmdOrCtrl+Shift+A'));
  });

  it('carries what you have typed into the question on ⌘5 as well', async () => {
    const user = await renderHub();
    await user.type(searchField(), 'why is the sky blue');

    await user.keyboard('{Meta>}5{/Meta}');

    await waitFor(() => expect(mode()).toBe('ask'));
    const composer = await screen.findByLabelText('Ask AI');
    await waitFor(() => expect((composer as HTMLTextAreaElement).value).toBe('why is the sky blue'));
  });

  it('carries the same question a second time', async () => {
    // The question was handed over as a bare string and Ask keyed its effect on the value, so
    // asking "hi" again was the same value: the effect did not run and the composer stayed
    // empty, with the question gone from the field it was typed in.
    const user = await renderHub();
    await user.type(searchField(), 'hi');
    await user.keyboard('{Meta>}5{/Meta}');
    const composer = (await screen.findByLabelText('Ask AI')) as HTMLTextAreaElement;
    await waitFor(() => expect(composer.value).toBe('hi'));
    // Ask's ⎋ empties a composer before it does anything else.
    await user.keyboard('{Escape}');
    await waitFor(() => expect(composer.value).toBe(''));

    await user.keyboard('{Meta>}1{/Meta}');
    await waitFor(() => expect(mode()).toBe('all'));
    await user.type(searchField(), 'hi');
    await user.keyboard('{Meta>}5{/Meta}');

    await waitFor(() => expect(composer.value).toBe('hi'));
  });

  it('carries what you have typed into the question', async () => {
    // The point of an in-window door rather than just the global one: you have already typed
    // the question into the field in front of you. Making the user retype it would be a chord
    // nobody presses twice.
    const user = await renderHub();
    await user.type(searchField(), 'why is the sky blue');

    await user.keyboard(ASK_CHORD);

    await waitFor(() => expect(mode()).toBe('ask'));
    const composer = await screen.findByRole('textbox', { name: /ask|message|question/i });
    await waitFor(() => expect((composer as HTMLTextAreaElement).value).toContain('why is the sky'));
  });

  it('names ⌘↵ once something is typed, which asks it right here', async () => {
    // ⌘5 still carries the question (above); the footer names the door that answers in the
    // field, because that is the one a question typed into All is one keystroke from.
    const user = await renderHub();
    expect(await screen.findByText('ask AI')).toBeInTheDocument();

    await user.type(searchField(), 'why is the sky blue');

    const hints = () =>
      Array.from(document.querySelectorAll('.dibs-hub-footer .dibs-hub-hints:not([hidden]) .dibs-hub-hint')).map((hint) =>
        (hint.textContent ?? '').replace(/\s+/g, ' ').trim(),
      );
    // Exactly one Ask hint, and exactly this one: ⌘5 is no longer named once there is a question.
    await waitFor(() => expect(hints().filter((hint) => hint.endsWith('ask AI'))).toEqual(['⌘↵ ask AI']));
  });

  it('clears the field it took the question from', async () => {
    // Otherwise coming back from Ask lands on a list still filtered by a sentence the user
    // has since sent as a question. Asserted after returning, because Ask replaces the
    // window's search field with its own composer while it is showing.
    const user = await renderHub();
    await user.type(searchField(), 'why is the sky blue');
    await user.keyboard(ASK_CHORD);
    await waitFor(() => expect(mode()).toBe('ask'));

    // ⌘1, printed on the All tab, which stays on screen in Ask. Literally Meta, unlike the
    // Ask chord above: `numericShortcutIndex` checks `metaKey` directly rather than
    // resolving `CmdOrCtrl`, so the tab digits are Command even under jsdom.
    await user.keyboard('{Meta>}1{/Meta}');

    await waitFor(() => expect(mode()).toBe('all'));
    expect(searchField().value).toBe('');
  });

  it('does not send the question — the composer is where it is reviewed', async () => {
    // A chord that fired a request the user had not finished writing is a chord that costs a
    // token for a half-formed question.
    const user = await renderHub();
    await user.type(searchField(), 'why is the sky blue');

    await user.keyboard(ASK_CHORD);

    await waitFor(() => expect(mode()).toBe('ask'));
    expect(callsTo('ask_send')).toHaveLength(0);
  });

  it('leaves the field alone when there is nothing typed', async () => {
    const user = await renderHub();

    await user.keyboard(ASK_CHORD);

    await waitFor(() => expect(mode()).toBe('ask'));
    expect(callsTo('get_conversation')).toHaveLength(0);
  });
});
