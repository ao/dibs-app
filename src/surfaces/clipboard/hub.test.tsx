/**
 * The hub: one window, three modes.
 *
 * Separate from `ClipboardSurface.test.tsx` because these are assertions about
 * the *container* — which mode is showing, which keymap is live, and what a hidden
 * `AskSurface` is and is not allowed to do — rather than about clips. The file it
 * is separated from is 2,100 lines of the latter.
 *
 * ## What most of this file is for
 *
 * Three keymaps now live in one document: this surface's, `AskSurface`'s, and
 * `ActionsPanel`'s. Two of them running over one keystroke is the failure mode
 * that is invisible in a screenshot — ⎋ dismissing Ask *and* hiding the window
 * looks like one press doing one thing until you notice the app has gone, and
 * ⌘N resetting a conversation nobody is looking at leaves no trace at all.
 *
 * So the tests below are written as "one press, one effect, and here is the proof
 * the other keymap did nothing": the second half of each assertion is usually
 * that Ask's composer still holds the text it held, because Ask's own ⎋ and ⌘N
 * both clear it.
 */
import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type { UserEvent } from '@testing-library/user-event';
import type { Clip } from '@dibs/api';
import { beforeEach, describe, expect, it } from 'vitest';

vi.mock('../../ipc/client', () => import('./testing'));

import { ClipboardSurface } from './ClipboardSurface';
import { invalidateProviderCatalogue } from '../ask/providerCatalogue';
import { callsTo, defaultFakeSettings, emitMock, fake, makeClip, resetFake, withAiProvider } from './testing';

beforeEach(() => {
  resetFake();
  fake.settings = defaultFakeSettings();
  // This file is about the strip and the modes behind it, so it draws the strip — which is
  // behind `ui.showTabs` now (design G8). `prefixes.test.tsx` holds the panel without it.
  fake.settings['ui.showTabs'] = true;
});

const CLIPS: Clip[] = [
  makeClip({ id: 'one', previewText: 'first clip' }),
  makeClip({ id: 'two', previewText: 'second clip' }),
  makeClip({ id: 'three', previewText: 'third clip' }),
];

async function renderHub(clips: Clip[] = CLIPS): Promise<UserEvent> {
  fake.clips = clips.map((clip) => ({ ...clip }));
  const user = userEvent.setup();
  render(<ClipboardSurface />);
  await waitFor(() => expect(callsTo('list_clips').length).toBeGreaterThan(0));
  if (clips.length > 0) await screen.findAllByRole('option');
  return user;
}

function tab(name: 'All' | 'Clips' | 'Launcher' | 'Notes' | 'Ask'): HTMLElement {
  return screen.getByRole('tab', { name: new RegExp(`^${name}`) });
}

function currentMode(): string {
  return document.querySelector('.dibs-hub-root')!.getAttribute('data-mode')!;
}

function searchField(): HTMLInputElement {
  return screen.getByLabelText(
    /^Search (everything|clipboard history|applications|notes)$/,
  ) as HTMLInputElement;
}

/**
 * Ask's composer, hidden or not.
 *
 * `*ByLabelText` does not filter on visibility, which is the point: "the text
 * survived a trip through another mode" can only be asserted on an element that
 * is off screen.
 */
function composer(): HTMLTextAreaElement {
  return screen.getByLabelText('Ask AI') as HTMLTextAreaElement;
}

function askIsMounted(): boolean {
  return document.querySelector('.dibs-hub-askpane') !== null;
}

function askIsShowing(): boolean {
  const pane = document.querySelector('.dibs-hub-askpane');
  return pane !== null && !pane.hasAttribute('hidden');
}

/** Enter Ask mode and put something in the composer, which is the tell-tale. */
/**
 * Enter Ask, and put something in the composer — the tell-tale for every "the other keymap
 * did nothing" assertion below.
 *
 * Through `surface:shown` rather than ⌘5, because that is the route the ⌥Space global
 * hotkey, the status item and the `ai.ask` verb's reveal all share — ⌘5 has tests of its own
 * in "the modes".
 */
async function enterAskWithText(user: UserEvent, text = 'why is the sky blue'): Promise<void> {
  act(() => {
    emitMock('surface:shown', { surface: 'clipboard', mode: 'ask' });
  });
  await screen.findByLabelText('Ask AI');
  await user.type(composer(), text);
  expect(composer().value).toBe(text);
}

/** Answer the turn Ask sent last with `text`, then end it — the way Rust streams one. */
function answer(text: string): void {
  const sent = callsTo('ask_send').at(-1)!.args;
  const conversationId = String(sent.conversationId);
  // Rust echoes the turn `ask_send` named on every event of it, and Ask matches on it.
  const turnId = typeof sent.turnId === 'string' ? sent.turnId : undefined;
  act(() => {
    emitMock('ai:delta', { conversationId, turnId, delta: text });
    emitMock('ai:done', { conversationId, turnId });
  });
}

/**
 * Whether *any* keymap claimed this chord.
 *
 * Dispatched rather than typed, because what matters is `preventDefault`: that is
 * both the signal a chord was handled and the signal `AskSurface` reads to stand
 * down. `act` because several of these chords change state.
 */
function claims(init: KeyboardEventInit): boolean {
  const event = new KeyboardEvent('keydown', { bubbles: true, cancelable: true, ...init });
  const target = document.activeElement ?? document.body;
  act(() => {
    target.dispatchEvent(event);
  });
  return event.defaultPrevented;
}

// ───────────────────────────────────────────────────────────────────────────
describe('the modes', () => {
  it('opens on All — one list, not four apps', async () => {
    // The default is the mixed single list. That is the redesign: "we should move to the
    // SINGLE tab approach discussed."
    await renderHub();

    expect(currentMode()).toBe('all');
    expect(tab('All')).toHaveAttribute('aria-selected', 'true');
    // The chord is printed on the tab, which is how the keyboard route teaches itself.
    // Nothing else on screen would say the scopes are there.
    for (const [name, chord] of [
      ['All', '⌘1'],
      ['Clips', '⌘2'],
      ['Launcher', '⌘3'],
      ['Notes', '⌘4'],
    ] as const) {
      expect(tab(name)).toHaveTextContent(chord);
    }
  });

  it('offers Ask as the fifth tab, at ⌘5, after a divider', async () => {
    // "cmd+5 should be where we put the AI pane, as right now it seems very disconnected from
    // the rest of Dibs." Drawn whether or not Ask AI is on — "otherwise users don't know
    // it's an option" — and after a divider, because the four before it are filters on one
    // list and Ask is not.
    await renderHub();
    expect(screen.getAllByRole('tab').map((t) => t.textContent)).toEqual([
      'All⌘1',
      'Clips⌘2',
      'Launcher⌘3',
      'Notes⌘4',
      'Ask⌘5',
    ]);
    const divider = document.querySelector('.dibs-hub-modes .dibs-hub-modesep');
    expect(divider).not.toBeNull();
    expect(divider!.nextElementSibling).toBe(tab('Ask'));
  });

  it('keeps the strip on screen in Ask, with Ask selected', async () => {
    // The breadcrumb that used to replace the strip ("← Back ⌘1 · Ask") is what made Ask
    // feel like somewhere else: the rest of Dibs disappeared while it was open.
    fake.settings['ai.enabled'] = true;
    const user = await renderHub();

    await user.keyboard('{Meta>}5{/Meta}');
    await waitFor(() => expect(currentMode()).toBe('ask'));
    expect(tab('Ask')).toHaveAttribute('aria-selected', 'true');
    expect(tab('All')).toHaveAttribute('aria-selected', 'false');
    expect(document.querySelector('.dibs-hub-crumbs')).toBeNull();

    await user.keyboard('{Meta>}1{/Meta}');
    await waitFor(() => expect(currentMode()).toBe('all'));
  });

  it('opens Ask on a click on its tab, and gives the composer the keyboard', async () => {
    fake.settings['ai.enabled'] = true;
    const user = await renderHub();

    await user.click(tab('Ask'));
    await waitFor(() => expect(currentMode()).toBe('ask'));
    await waitFor(() => expect(document.activeElement).toBe(composer()));
  });

  it('does not paste the fifth clip on ⌘5', async () => {
    fake.settings['ai.enabled'] = true;
    const clips = Array.from({ length: 6 }, (_, i) => makeClip({ id: `c${i}`, previewText: `clip ${i}` }));
    const user = await renderHub(clips);

    await user.keyboard('{Meta>}5{/Meta}');
    await waitFor(() => expect(currentMode()).toBe('ask'));
    expect(callsTo('paste_clip')).toHaveLength(0);
  });

  it('switches on ⌘1 / ⌘2 / ⌘3 / ⌘4', async () => {
    const user = await renderHub();

    await user.keyboard('{Meta>}3{/Meta}');
    await waitFor(() => expect(currentMode()).toBe('apps'));
    expect(tab('Launcher')).toHaveAttribute('aria-selected', 'true');

    await user.keyboard('{Meta>}4{/Meta}');
    await waitFor(() => expect(currentMode()).toBe('notes'));

    await user.keyboard('{Meta>}2{/Meta}');
    await waitFor(() => expect(currentMode()).toBe('clips'));

    await user.keyboard('{Meta>}1{/Meta}');
    await waitFor(() => expect(currentMode()).toBe('all'));
  });

  it('switches on a click, and hands the keyboard on with it', async () => {
    const user = await renderHub();

    await user.click(tab('Launcher'));
    await waitFor(() => expect(currentMode()).toBe('apps'));
    // A click leaves focus on the button; a panel whose keymap works and whose
    // typing goes nowhere is the bug this prevents.
    expect(document.activeElement).toBe(searchField());
  });

  /**
   * ⌘2 used to paste the second clip. It cannot do both — see `modes.ts` — and
   * the half that must not happen silently is the paste.
   */
  it('does not also paste the clip at that position', async () => {
    const user = await renderHub();

    await user.keyboard('{Meta>}3{/Meta}');
    await waitFor(() => expect(currentMode()).toBe('apps'));
    expect(callsTo('paste_clip')).toHaveLength(0);
  });

  // `behavior.numericShortcutsEnabled` is about pasting clips (#1392). The mode
  // chords are how the user gets back to the list, so they are not part of it.
  it('keeps working when the numeric paste shortcuts are switched off', async () => {
    fake.settings['behavior.numericShortcutsEnabled'] = false;
    const user = await renderHub();

    await user.keyboard('{Meta>}3{/Meta}');
    await waitFor(() => expect(currentMode()).toBe('apps'));
  });

  // The footer bar is the hub's, not Clips'. It is also the only mouse route to
  // Settings and to Quit, and "I cannot reach Settings" is the bug it exists for.
  it('keeps the action bar in every mode', async () => {
    const user = await renderHub();

    for (const mode of ['apps', 'notes', 'clips', 'all'] as const) {
      await user.click(
        tab(
          mode === 'clips'
            ? 'Clips'
            : mode === 'apps'
              ? 'Launcher'
              : mode === 'notes'
                ? 'Notes'
                : 'All',
        ),
      );
      await waitFor(() => expect(currentMode()).toBe(mode));
      expect(screen.getByRole('button', { name: /^Settings/ })).toBeInTheDocument();
      expect(screen.getByRole('button', { name: /^Quit/ })).toBeInTheDocument();
    }
  });

  it('opens in the mode a dev route asked for', async () => {
    fake.clips = [...CLIPS];
    render(<ClipboardSurface initialMode="apps" />);
    await waitFor(() => expect(currentMode()).toBe('apps'));
  });
});

// ───────────────────────────────────────────────────────────────────────────
describe('the mode a hotkey asks for', () => {
  it('follows surface:shown — ⌥Space asks for Ask', async () => {
    // Premise: a user who has turned Ask AI on (`ai.enabled` ships off).
    fake.settings['ai.enabled'] = true;
    await renderHub();

    act(() => emitMock('surface:shown', { surface: 'clipboard', mode: 'ask' }));
    await waitFor(() => expect(currentMode()).toBe('ask'));

    act(() => emitMock('surface:shown', { surface: 'clipboard', mode: 'clips' }));
    await waitFor(() => expect(currentMode()).toBe('clips'));
  });

  /**
   * A plain re-show carries no mode. Resetting to Clips there would throw away
   * where the user was every time the window came back.
   */
  it('leaves the mode alone when the payload names none', async () => {
    const user = await renderHub();
    await user.keyboard('{Meta>}3{/Meta}');
    await waitFor(() => expect(currentMode()).toBe('apps'));

    act(() => emitMock('surface:shown', { surface: 'clipboard' }));
    await waitFor(() => expect(document.activeElement).toBe(searchField()));
    expect(currentMode()).toBe('apps');
  });

  it('ignores a surface:shown that is about another window', async () => {
    await renderHub();
    act(() => emitMock('surface:shown', { surface: 'settings', mode: 'ask' }));
    expect(currentMode()).toBe('all');
  });
});

describe('going back to Ask', () => {
  // Premise: Ask AI is on.
  beforeEach(() => {
    fake.settings['ai.enabled'] = true;
  });

  /** The attached-context chip. Absent once the seeded clip is gone: the fake has no selection. */
  const chip = () => screen.queryByTitle('Show exactly what will be sent');

  /** "Ask AI about this" on the first clip — the verb, which reveals Ask with the clip. */
  async function askAboutFirstClip(user: UserEvent) {
    fake.actionResult = { type: 'reveal', view: 'ask' };
    await user.keyboard('{ArrowRight}');
    await user.click(await screen.findByText('Ask AI about this'));
    await waitFor(() => expect(currentMode()).toBe('ask'));
    await waitFor(() => expect(chip()).not.toBeNull());
  }

  it('through its tab keeps the clip the question is about', async () => {
    // The tab is now the way back, so it must not behave like a fresh ⌘⇧A: clearing the
    // seeded clip made Ask fall back to the frontmost app's selection, and the next question
    // in the same thread asked about something else.
    const user = await renderHub();
    await askAboutFirstClip(user);
    const selections = callsTo('ask_selection').length;

    await user.keyboard('{Meta>}2{/Meta}');
    await waitFor(() => expect(currentMode()).toBe('clips'));
    await user.click(tab('Ask'));

    await waitFor(() => expect(currentMode()).toBe('ask'));
    expect(chip()).not.toBeNull();
    expect(callsTo('ask_selection')).toHaveLength(selections);
  });

  it('lets go of the clip when the window is hidden, so it is not attached hours later', async () => {
    // A clip handed over by "Ask AI about this" and never sent stayed attached across every
    // hide, and Ask will not read the live selection over a subject the host settled — so
    // nothing ever replaced it, and it went out with whatever was asked next.
    const user = await renderHub();
    await askAboutFirstClip(user);

    act(() => emitMock('surface:hidden', { surface: 'clipboard' }));
    act(() => emitMock('surface:shown', { surface: 'clipboard' }));

    await waitFor(() => expect(chip()).toBeNull());
    expect(currentMode()).toBe('ask');
  });

  it('by ⌘5 from Ask itself goes back to All, and keeps what Ask holds', async () => {
    // The active scope's own digit returns to All (design G8). Ask stays mounted with the clip
    // it is about, and nothing is read again on the way out — or on the way back.
    const user = await renderHub();
    await askAboutFirstClip(user);
    const selections = callsTo('ask_selection').length;

    await user.keyboard('{Meta>}5{/Meta}');
    expect(currentMode()).toBe('all');

    await user.keyboard('{Meta>}5{/Meta}');
    expect(currentMode()).toBe('ask');
    expect(chip()).not.toBeNull();
    expect(callsTo('ask_selection')).toHaveLength(selections);
  });

  it('does not take a question from a search field that is not on screen', async () => {
    // Opening a note keeps the Notes query (the field is hidden behind the editor), so a ⌘5
    // from the editor used to send that query as the question.
    fake.notes = [
      {
        id: 'n1',
        title: 'Groceries',
        body: 'oat milk',
        createdAt: '2026-09-16T10:00:00.000Z',
        updatedAt: '2026-09-16T10:00:00.000Z',
        pinned: false,
        pinAlias: null,
      },
    ];
    const user = await renderHub();
    await user.keyboard('{Meta>}4{/Meta}');
    await waitFor(() => expect(currentMode()).toBe('notes'));
    await user.type(searchField(), 'groc');
    await screen.findByText('Groceries');
    await user.keyboard('{Enter}');
    await waitFor(() => expect(screen.queryByLabelText('Search notes')).toBeNull());

    await user.keyboard('{Meta>}5{/Meta}');

    await waitFor(() => expect(currentMode()).toBe('ask'));
    expect(((await screen.findByLabelText('Ask AI')) as HTMLTextAreaElement).value).toBe('');
  });
});

describe('the selection Ask offers to attach', () => {
  // Premise: Ask AI is on and a provider is set up, so Ask draws its composer and its chip.
  //
  // From 0.3.0 the capture is the hub's: Rust reads the frontmost application's selection once per
  // opening of the panel, when the hub asks with `fresh: true` on `surface:shown`
  // (`useSelection`), and the hub hands that capture to Ask. Ask reads none of its own — a read
  // of its own could reach Rust before the hub's and find nothing, or make two. So each test
  // below opens the panel as Rust does, with `surface:shown`.
  beforeEach(() => {
    fake.settings['ai.enabled'] = true;
    withAiProvider();
  });

  /** The chip's count — what will be sent — or `null` when nothing is attached. */
  const attached = (): string | null =>
    document.querySelector('.ask-chip-count')?.textContent ?? null;

  /** The panel shown, as Rust shows it: the opening's one read is the hub's. */
  function opening(): void {
    act(() => emitMock('surface:shown', { surface: 'clipboard' }));
  }

  /** Every `ask_selection` that was not the hub's fresh one — Ask's, which there must not be. */
  const asksOwn = () => callsTo('ask_selection').filter((call) => call.args.fresh !== true);

  it('attaches the frontmost selection, as ask_selection sends it', async () => {
    // Ask once read `get_selected_text`'s bare string as an object with a `text` field, so the
    // first real selection threw while the chip was being drawn — and with no error boundary
    // above it, the whole window went blank. The capture is an object now; the fake builds it
    // from `fake.selectedText` with no application named.
    fake.selectedText = 'The selected paragraph.';
    const user = await renderHub();
    opening();

    await user.keyboard('{Meta>}5{/Meta}');

    await waitFor(() => expect(attached()).toBe('23 characters'));
    // No application is named here, so the chip says what it does know.
    expect(screen.getByText('Selected text')).toBeInTheDocument();
    expect(asksOwn()).toEqual([]);
  });

  it('shows the selection of this opening each time the Ask tab is entered, and a new one on the next', async () => {
    // Ask stays mounted behind the other tabs, so entering it is not a mount — and the chip it
    // drew the first time stayed attached to every question after it. Now the chip is this
    // opening's capture: the same while the panel is up, and the next opening's after a hide.
    fake.selectedText = 'alpha';
    const user = await renderHub();
    opening();
    await user.keyboard('{Meta>}5{/Meta}');
    await waitFor(() => expect(attached()).toBe('5 characters'));

    await user.keyboard('{Meta>}1{/Meta}');
    await waitFor(() => expect(currentMode()).toBe('all'));
    await user.keyboard('{Meta>}5{/Meta}');
    await waitFor(() => expect(attached()).toBe('5 characters'));

    act(() => emitMock('surface:hidden', { surface: 'clipboard' }));
    fake.selectedText = 'something else entirely';
    opening();
    await waitFor(() => expect(attached()).toBe('23 characters'));
    expect(asksOwn()).toEqual([]);
  });

  it('drops a selection that is gone when the window comes back on the Ask tab', async () => {
    // The privacy half. The hub is hidden and shown, not remounted, and Rust says
    // `surface: 'clipboard'` on every show — so Ask's own `surface === 'ask'` listener never
    // fired, and a paragraph selected hours ago went out with an unrelated question.
    fake.selectedText = 'yesterday’s contract clause';
    const user = await renderHub();
    opening();
    await user.keyboard('{Meta>}5{/Meta}');
    await waitFor(() => expect(attached()).not.toBeNull());

    act(() => emitMock('surface:hidden', { surface: 'clipboard' }));
    fake.selectedText = null;
    opening();

    await waitFor(() => expect(attached()).toBeNull());
    expect(currentMode()).toBe('ask');
  });

  it('re-reads the recent conversations on the way back in', async () => {
    const user = await renderHub();
    await user.keyboard('{Meta>}5{/Meta}');
    await screen.findByLabelText('Ask AI');
    const before = callsTo('list_conversations').length;

    await user.keyboard('{Meta>}2{/Meta}');
    await waitFor(() => expect(currentMode()).toBe('clips'));
    await user.keyboard('{Meta>}5{/Meta}');

    await waitFor(() => expect(callsTo('list_conversations').length).toBeGreaterThan(before));
  });

  it('does not attach again a selection the user detached, until it changes', async () => {
    // Re-reading on every arrival re-attached what ⌘⇧↵ had just detached: detach, ⌘2, ⌘5,
    // and the chip was back — attached — for the next ↵ to send.
    fake.selectedText = 'a private paragraph';
    const user = await renderHub();
    opening();
    await user.keyboard('{Meta>}5{/Meta}');
    await waitFor(() => expect(attached()).not.toBeNull());
    await user.keyboard('{Meta>}{Shift>}{Enter}{/Shift}{/Meta}');
    await waitFor(() => expect(attached()).toBeNull());

    await user.keyboard('{Meta>}2{/Meta}');
    await user.keyboard('{Meta>}5{/Meta}');
    await waitFor(() => expect(currentMode()).toBe('ask'));
    await act(async () => {});
    expect(attached()).toBeNull();
    // Nor on the next opening, while it is the same text…
    act(() => emitMock('surface:hidden', { surface: 'clipboard' }));
    opening();
    await waitFor(() => expect(callsTo('ask_selection').length).toBeGreaterThanOrEqual(2));
    await act(async () => {});
    expect(attached()).toBeNull();

    // …and again once it is a different one.
    act(() => emitMock('surface:hidden', { surface: 'clipboard' }));
    fake.selectedText = 'a different one';
    opening();
    await waitFor(() => expect(attached()).toBe('15 characters'));
    expect(asksOwn()).toEqual([]);
  });

  it('reads nothing while Ask is behind another tab', async () => {
    // A re-show onto Clips is not a reason for Ask to read the selection. From 0.3.0 the opening
    // has exactly one read, and it is the hub's — `fresh: true`, which starts Rust's capture for
    // the Selection row and for every reader after it (`useSelection`). Ask, out of sight, adds
    // none: its reads would be the ones without `fresh`.
    const user = await renderHub();
    await user.keyboard('{Meta>}5{/Meta}');
    await screen.findByLabelText('Ask AI');
    await user.keyboard('{Meta>}2{/Meta}');
    await waitFor(() => expect(currentMode()).toBe('clips'));
    const opened = callsTo('ask_selection').length;

    act(() => emitMock('surface:hidden', { surface: 'clipboard' }));
    opening();
    await waitFor(() => expect(document.activeElement).toBe(searchField()));

    expect(asksOwn()).toEqual([]);
    expect(callsTo('ask_selection').slice(opened).map((call) => call.args)).toEqual([{ fresh: true }]);
  });
});

describe('Ask AI switched on again from Settings', () => {
  it('does not mount Ask behind another tab — only when Ask is shown', async () => {
    // Before the tab, mounting only ever followed opening Ask. Turning the switch back on
    // from Settings while on Clips must not start reading the selection and the provider
    // catalogue behind the user's back.
    fake.settings['ai.enabled'] = true;
    const user = await renderHub();
    act(() => emitMock('surface:shown', { surface: 'clipboard', mode: 'ask' }));
    await waitFor(() => expect(askIsMounted()).toBe(true));
    await user.keyboard('{Meta>}2{/Meta}');
    await waitFor(() => expect(currentMode()).toBe('clips'));

    act(() => emitMock('settings:changed', { key: 'ai.enabled', value: false }));
    await waitFor(() => expect(askIsMounted()).toBe(false));
    act(() => emitMock('settings:changed', { key: 'ai.enabled', value: true }));

    expect(askIsMounted()).toBe(false);
    await user.keyboard('{Meta>}5{/Meta}');
    await waitFor(() => expect(askIsMounted()).toBe(true));
  });
});

describe('Ask AI about a clip longer than its preview', () => {
  beforeEach(() => {
    fake.settings['ai.enabled'] = true;
    fake.actionResult = { type: 'reveal', view: 'ask' };
  });

  async function askAbout(clip: Clip): Promise<void> {
    const user = await renderHub([clip]);
    await user.keyboard('{ArrowRight}');
    await user.click(await screen.findByText('Ask AI about this'));
    await waitFor(() => expect(currentMode()).toBe('ask'));
    await screen.findByTitle('Show exactly what will be sent');
  }

  it('says the attachment was cut short when the clip is longer than what the panel holds', async () => {
    // The verb hands Ask `previewText`, which Rust caps at 4 KiB (`PREVIEW_TEXT_MAX_BYTES`),
    // and marked it `truncated: false` — so a 50 KB log went out as its first 4 KB under a chip
    // promising the whole thing.
    await askAbout(
      makeClip({
        id: 'log',
        previewText: 'x'.repeat(4096),
        flavors: [
          { uti: 'public.utf8-plain-text', byteSize: 50_000 as unknown as bigint, inline: false },
        ],
      }),
    );

    expect(screen.getByText('truncated')).toBeInTheDocument();
    // And the count is what is sent — not "4,096 of 4,096", a total the panel does not know.
    expect(document.querySelector('.ask-chip-count')?.textContent).toBe('4,096 characters');
  });

  it('does not call a clip that is all there truncated', async () => {
    await askAbout(makeClip({ id: 'short', previewText: 'a short clip' }));
    expect(screen.queryByText('truncated')).toBeNull();
  });

  it('counts bytes, not characters, against the flavour', async () => {
    // `byteSize` is the flavour's UTF-8 length, so a whole clip of multi-byte text must not
    // read as cut short because its character count is smaller.
    const text = 'é'.repeat(100);
    await askAbout(
      makeClip({
        id: 'accents',
        previewText: text,
        flavors: [{ uti: 'public.utf8-plain-text', byteSize: 200 as unknown as bigint, inline: true }],
      }),
    );
    expect(screen.queryByText('truncated')).toBeNull();
  });
});

describe('before the settings have loaded', () => {
  it('draws neither the off card nor Ask', () => {
    // The fallback reads `ai.enabled` false for every install until `get_settings` answers,
    // so a window opened straight into Ask would flash "Ask AI is off" at someone who has it
    // on.
    fake.settings['ai.enabled'] = true;
    render(<ClipboardSurface initialMode="ask" />);
    expect(screen.queryByRole('region', { name: 'Ask AI is off' })).toBeNull();
    expect(askIsMounted()).toBe(false);
  });

  it('then draws Ask for someone who has it on', async () => {
    fake.settings['ai.enabled'] = true;
    render(<ClipboardSurface initialMode="ask" />);
    expect(await screen.findByLabelText('Ask AI')).toBeInTheDocument();
    expect(screen.queryByRole('region', { name: 'Ask AI is off' })).toBeNull();
  });
});

describe('Ask, while Ask AI is switched off — as Dibs ships', () => {
  /**
   * `ai.enabled` is false, so Rust registers no ⌥Space, offers no `ai.ask`, builds no
   * provider and reads no key. The tab is still there — a door nobody can see is a feature
   * nobody has — and behind it is a card that says what Ask does and turns it on. The card
   * is the whole of Ask while the switch is off: nothing behind it may reach for a provider,
   * the network or the Keychain.
   *
   * One read is allowed, and it is named rather than matched loosely: `ask_on_device_status`,
   * which asks macOS whether Apple's on-device model is here and switched on — no provider, no
   * network, no key, and answered by Rust with Ask off by design. From 0.3.0 the card says how
   * Ask stands on this Mac (`AskOff`), and the hub takes Ask's one-time notice on a show.
   */
  function aiCalls() {
    return fake.calls.filter(
      (call) =>
        call.cmd !== 'ask_on_device_status' &&
        /(^|_)ai(_|$)|provider|conversation|api_key|saved_prompts|ask/.test(call.cmd),
    );
  }

  function offCard(): HTMLElement {
    return screen.getByRole('region', { name: 'Ask AI is off' });
  }

  it('opens the card on ⌘5, and contacts nothing', async () => {
    const user = await renderHub();
    await waitFor(() => expect(callsTo('get_settings').length).toBeGreaterThan(0));

    await user.keyboard('{Meta>}5{/Meta}');

    await waitFor(() => expect(currentMode()).toBe('ask'));
    // What being off guarantees — no provider contacted, no key read — and no promise about what
    // you copy, which sync, not this switch, decides (final hunt 040, upgrade #8).
    expect(offCard()).toHaveTextContent(/no AI provider is contacted and no API key is read/i);
    expect(offCard()).not.toHaveTextContent(/nothing you copy is sent anywhere/i);
    expect(tab('Ask')).toHaveAttribute('aria-selected', 'true');
    expect(askIsMounted()).toBe(false);
    expect(aiCalls()).toEqual([]);
    // The keyboard lands on the card, not on its switch — see the next test for why.
    await waitFor(() => expect(document.activeElement).toBe(offCard()));
  });

  it('does not turn Ask AI on by a stray ↵ or space', async () => {
    // The mode survives a hide, so the next clipboard hotkey can open straight onto this
    // card — and with the switch focused, the reflex ↵ that pastes, or the first space of a
    // query, would press it. Turning on the one feature that sends things off the machine
    // must take a deliberate click (or ⇥ to the button, then ↵).
    const user = await renderHub();
    await user.keyboard('{Meta>}5{/Meta}');
    await waitFor(() => expect(document.activeElement).toBe(offCard()));

    await user.keyboard('{Enter}');
    await user.keyboard(' ');
    act(() => emitMock('surface:shown', { surface: 'clipboard' }));
    await user.keyboard('{Enter}');

    expect(callsTo('set_setting').filter((call) => call.args.key === 'ai.enabled')).toEqual([]);
    expect(askIsMounted()).toBe(false);
  });

  it('opens the card on a click on the Ask tab, too', async () => {
    const user = await renderHub();
    await user.click(tab('Ask'));
    await waitFor(() => expect(currentMode()).toBe('ask'));
    expect(offCard()).toBeInTheDocument();
    expect(askIsMounted()).toBe(false);
  });

  it('opens the card for a surface:shown that asks for Ask', async () => {
    // A payload already in flight when the switch moved, or a backend that has not caught up.
    // Showing the card is safe; mounting Ask would not be.
    await renderHub();
    await waitFor(() => expect(callsTo('get_settings').length).toBeGreaterThan(0));

    act(() => emitMock('surface:shown', { surface: 'clipboard', mode: 'ask' }));

    await waitFor(() => expect(currentMode()).toBe('ask'));
    expect(offCard()).toBeInTheDocument();
    expect(askIsMounted()).toBe(false);
    expect(aiCalls()).toEqual([]);
  });

  it('turns Ask AI on from the card, and then shows Ask itself', async () => {
    const user = await renderHub();
    await user.keyboard('{Meta>}5{/Meta}');
    await waitFor(() => expect(currentMode()).toBe('ask'));

    await user.click(screen.getByRole('button', { name: /^Turn on Ask AI/ }));

    expect(callsTo('set_setting').map((call) => call.args)).toContainEqual({ key: 'ai.enabled', value: true });
    await screen.findByLabelText('Ask AI');
    expect(askIsMounted()).toBe(true);
    expect(currentMode()).toBe('ask');
  });

  it('keeps what you typed for the question when ⌘5 opens the card', async () => {
    // The field empties on the way into Ask, so the card must not be where a query goes to
    // die: once Ask is on, the question is waiting in the composer.
    const user = await renderHub();
    await user.type(searchField(), 'what is a monad');

    await user.keyboard('{Meta>}5{/Meta}');
    await waitFor(() => expect(currentMode()).toBe('ask'));
    await user.click(screen.getByRole('button', { name: /^Turn on Ask AI/ }));

    await waitFor(() => expect(composer().value).toBe('what is a monad'));
  });

  it('goes back to All on ⎋, like every other scope — and the next ⎋ hides the window', async () => {
    // Ask's own keymap layers ⎋ (an overlay, a stream, the composer, then the chip), but the
    // card has none of those layers — and with no Ask mounted there would otherwise be nothing
    // at all listening for ⎋ in this tab.
    const user = await renderHub();
    await user.keyboard('{Meta>}5{/Meta}');
    await waitFor(() => expect(currentMode()).toBe('ask'));

    await user.keyboard('{Escape}');
    expect(currentMode()).toBe('all');
    expect(callsTo('hide_surface')).toHaveLength(0);

    await user.keyboard('{Escape}');
    await waitFor(() => expect(callsTo('hide_surface')).toHaveLength(1));
  });

  it('stays on the Ask tab, showing the card, when the switch is turned off', async () => {
    // Settings is a pane of this window, so the switch can be turned off with Ask underneath
    // it. Ask is unmounted — nothing behind the card may stay subscribed to a provider — but
    // the user is left where they were rather than thrown back to a list.
    fake.settings['ai.enabled'] = true;
    await renderHub();
    act(() => emitMock('surface:shown', { surface: 'clipboard', mode: 'ask' }));
    await waitFor(() => expect(askIsMounted()).toBe(true));

    act(() => emitMock('settings:changed', { key: 'ai.enabled', value: false }));

    await waitFor(() => expect(askIsMounted()).toBe(false));
    expect(currentMode()).toBe('ask');
    expect(offCard()).toBeInTheDocument();
  });
});

// ───────────────────────────────────────────────────────────────────────────
/**
 * Exactly one keymap acts per chord.
 *
 * Two mechanisms, and they are different in kind:
 *
 * - **This surface's own keymaps are unsubscribed**, from a single
 *   `addEventListener` whose handler is chosen by mode. Two of them cannot be
 *   live because there is only ever one subscription.
 * - **`AskSurface` unsubscribes its own**, whenever it is not frontmost — behind
 *   another tab, or under Settings or a footer sheet (`active`). It used to stay
 *   subscribed, and the hub claimed its chords by marking them `defaultPrevented`
 *   instead — which took ⌘C from the search field and from every Settings field
 *   while Ask was mounted. So the claims below are now *absent*: nothing is
 *   prevented, and the proof that Ask did nothing is its own state.
 */
describe('one keymap at a time', () => {
  // Premise: a user who has turned Ask AI on. Every case here is about Ask being mounted,
  // and with `ai.enabled` off — the shipped default — it never is.
  beforeEach(() => {
    fake.settings['ai.enabled'] = true;
  });

  it('gives Ask mode the keyboard, and takes the clipboard keymap away', async () => {
    const user = await renderHub();
    await enterAskWithText(user);

    // Ask's ⎋ clears its composer. If the clipboard keymap were still live, this
    // one press would also have hidden the window.
    await user.keyboard('{Escape}');
    await waitFor(() => expect(composer().value).toBe(''));
    expect(callsTo('hide_surface').filter((c) => c.args.surface === 'clipboard')).toHaveLength(0);
  });

  it('does not let a clip chord reach the list from Ask mode', async () => {
    const user = await renderHub();
    await enterAskWithText(user);

    // ⇥ is `hotkey.stack.mark`, ↵ pastes, ⌥P pins, ⌥⌫ deletes, ⌘Y previews.
    // In Ask mode ⇥ is a saved-prompt completion and ↵ sends.
    await user.keyboard('{Tab}');
    await user.keyboard('{Alt>}[KeyP]{/Alt}');
    await user.keyboard('{Alt>}[Backspace]{/Alt}');
    await user.keyboard('{Control>}[Space]{/Control}');

    expect(callsTo('stack_mark')).toHaveLength(0);
    expect(callsTo('toggle_pin')).toHaveLength(0);
    expect(callsTo('delete_clip')).toHaveLength(0);
    expect(callsTo('paste_clip')).toHaveLength(0);
    expect(document.querySelector('.dibs-hub-preview')).toBeNull();
  });

  it('gives the clipboard keymap back — and only it — on the way out', async () => {
    const user = await renderHub();
    await enterAskWithText(user);

    await user.keyboard('{Meta>}2{/Meta}');
    await waitFor(() => expect(currentMode()).toBe('clips'));
    expect(document.activeElement).toBe(searchField());

    // ⎋ drops the Clips chip and the next hides the window, which is Clips' meaning for it
    // (design G8)…
    await user.keyboard('{Escape}');
    await waitFor(() => expect(currentMode()).toBe('all'));
    expect(callsTo('hide_surface')).toHaveLength(0);
    await user.keyboard('{Escape}');
    await waitFor(() => expect(callsTo('hide_surface')).toHaveLength(1));
    expect(callsTo('hide_surface')[0]!.args).toEqual({ surface: 'clipboard' });
    // …and the hidden Ask surface did not also act on it. Its ⎋ clears the
    // composer, so the text still being there is the proof.
    expect(composer().value).toBe('why is the sky blue');
  });

  /**
   * ⌘N is the dangerous one: nothing in Clips mode claims it, so once it reached a
   * hidden `AskSurface` and reset the conversation — no toast, no visible change, an
   * answer gone. Nothing claims it now either; Ask is simply not listening.
   */
  it('does not let ⌘N reset a hidden conversation', async () => {
    const user = await renderHub();
    await enterAskWithText(user);
    await user.keyboard('{Meta>}2{/Meta}');
    await waitFor(() => expect(currentMode()).toBe('clips'));

    const before = callsTo('list_conversations').length;
    expect(claims({ key: 'n', code: 'KeyN', metaKey: true })).toBe(false);

    expect(composer().value).toBe('why is the sky blue');
    // `newConversation` also re-reads the recents, so an unchanged count is a
    // second, independent signal that Ask did not run.
    expect(callsTo('list_conversations')).toHaveLength(before);
  });

  /**
   * ⌘C, which was the ugly one.
   *
   * A hidden Ask copies its last answer onto the clipboard on ⌘C — a real write,
   * captured as a new clip — and its own guard only consults `window.getSelection()`,
   * which never reports a selection inside an `<input>`. So the hub used to claim ⌘C
   * while Ask was mounted, and ⌘C in the search field copied nothing at all. Ask is
   * unsubscribed while hidden now: ⌘C is the field's, unclaimed, so the browser's own
   * copy runs — and still nothing of Ask's is written.
   */
  it('leaves ⌘C to the search field while Ask is hidden, and copies no answer', async () => {
    const user = await renderHub();
    await enterAskWithText(user);
    await user.keyboard('{Meta>}2{/Meta}');
    await waitFor(() => expect(currentMode()).toBe('clips'));

    await user.type(searchField(), 'first');
    expect(claims({ key: 'c', code: 'KeyC', metaKey: true })).toBe(false);
    expect(callsTo('copy_text')).toHaveLength(0);
  });

  /**
   * Ask's chords stand down under anything drawn over Ask, not only behind another tab.
   *
   * With Ask on screen and Settings or a footer sheet covering it, Ask's document keymap was
   * live: ⌘C in a Settings field copied the last answer over the clipboard (Ask's guard reads
   * `window.getSelection()`, which never sees a selection inside an `<input>`), and ⌘N threw the
   * conversation away out of sight. Ask is not frontmost then (`active`), so it is unsubscribed.
   */
  it('keeps Ask’s chords off a Settings pane drawn over it', async () => {
    withAiProvider();
    // The catalogue is cached for the module's life, and an earlier test in this file read it
    // with no provider; this one needs its provider seen, to send a question and get an answer.
    invalidateProviderCatalogue();
    const user = await renderHub();
    await enterAskWithText(user, 'first question');
    await user.keyboard('{Enter}');
    await waitFor(() => expect(callsTo('ask_send')).toHaveLength(1));
    answer('The answer.');
    await screen.findByText('The answer.');
    await user.type(composer(), 'a draft');

    await user.keyboard('{Meta>},{/Meta}');
    await user.click(await screen.findByLabelText('Search settings'));
    const conversations = callsTo('list_conversations').length;

    // Unclaimed — a Settings field's own ⌘C is the browser's copy — and Ask did nothing.
    expect(claims({ key: 'c', code: 'KeyC', metaKey: true })).toBe(false);
    expect(claims({ key: 'n', code: 'KeyN', metaKey: true })).toBe(false);

    expect(callsTo('copy_text')).toHaveLength(0);
    expect(composer().value).toBe('a draft');
    expect(screen.getByText('The answer.')).toBeInTheDocument();
    expect(callsTo('list_conversations')).toHaveLength(conversations);
  });

  it('keeps Ask’s chords off a footer sheet drawn over it', async () => {
    const user = await renderHub();
    await enterAskWithText(user);
    await user.click(screen.getByRole('button', { name: /^About/ }));
    await screen.findByRole('dialog');
    const conversations = callsTo('list_conversations').length;

    // Focus is not always inside the sheet — a click on its text leaves it on <body>, where
    // the sheet's own `stopPropagation` cannot reach.
    (document.activeElement as HTMLElement | null)?.blur();
    expect(claims({ key: 'n', code: 'KeyN', metaKey: true })).toBe(false);

    expect(composer().value).toBe('why is the sky blue');
    expect(callsTo('list_conversations')).toHaveLength(conversations);
  });

  it('does not let ⇥ mark a clip twice, or clear a hidden composer', async () => {
    const user = await renderHub();
    await enterAskWithText(user);
    await user.keyboard('{Meta>}2{/Meta}');
    await waitFor(() => expect(currentMode()).toBe('clips'));

    await user.keyboard('{Tab}');
    await waitFor(() => expect(callsTo('stack_mark')).toHaveLength(1));
    expect(callsTo('stack_mark')[0]!.args).toEqual({ clipId: 'one' });
    expect(composer().value).toBe('why is the sky blue');
  });

  /**
   * The gate marks chords as handled rather than stopping their propagation, and
   * this is the test that says why: `ActionsPanel` and `List` also listen on the
   * document, and neither consults `defaultPrevented`. Stopping propagation would
   * have starved the ⌘K overlay of the ⎋ that closes it.
   */
  it('leaves the ⌘K overlay its own ⎋ while Ask is mounted', async () => {
    const user = await renderHub();
    await enterAskWithText(user);
    await user.keyboard('{Meta>}2{/Meta}');
    await waitFor(() => expect(currentMode()).toBe('clips'));

    await user.keyboard('{ArrowRight}');
    await screen.findByLabelText('Search actions');

    await user.keyboard('{Escape}');
    await waitFor(() =>
      expect(document.querySelector('.dibs-actions-root[data-variant="overlay"]')).toBeNull(),
    );
    // One press, one effect: the overlay closed, the window did not hide, and the
    // hidden composer kept its text.
    expect(callsTo('hide_surface')).toHaveLength(0);
    expect(composer().value).toBe('why is the sky blue');
  });

  // A mode chord must not be a way out of a modal either — and a modal left
  // behind by one would hold the keyboard with nothing on screen to type into.
  it('suspends the mode chords while the ⌘K overlay owns the keyboard', async () => {
    const user = await renderHub();
    await user.keyboard('{ArrowRight}');
    await screen.findByLabelText('Search actions');

    await user.keyboard('{Meta>}2{/Meta}');
    expect(currentMode()).toBe('all');
    expect(document.querySelector('.dibs-actions-root[data-variant="overlay"]')).not.toBeNull();
  });

  // ⌥Space can arrive while a sheet is up, and that request wins — so the sheet
  // has to go, rather than stay set and keep the mode keymap unsubscribed.
  it('closes anything modal when a hotkey changes the mode', async () => {
    const user = await renderHub();
    await user.click(screen.getByRole('button', { name: /^About/ }));
    await screen.findByRole('dialog');

    act(() => emitMock('surface:shown', { surface: 'clipboard', mode: 'apps' }));
    await waitFor(() => expect(currentMode()).toBe('apps'));
    expect(screen.queryByRole('dialog')).toBeNull();

    // And the mode's keymap is live again, rather than still suspended by a sheet
    // nobody can see: its ⎋ drops the Apps chip (design G8), and the next hides the window.
    await user.keyboard('{Escape}');
    await waitFor(() => expect(currentMode()).toBe('all'));
    await user.keyboard('{Escape}');
    await waitFor(() => expect(callsTo('hide_surface')).toHaveLength(1));
  });
});

// ───────────────────────────────────────────────────────────────────────────
/** Ask, the way Rust asks for it — no chord, because Ask is not a scope. */
function showAsk(): void {
  act(() => {
    emitMock('surface:shown', { surface: 'clipboard', mode: 'ask' });
  });
}

describe('Ask mode', () => {
  // Premise: a user who has turned Ask AI on (`ai.enabled` ships off).
  beforeEach(() => {
    fake.settings['ai.enabled'] = true;
  });

  /**
   * Ask's first paint costs four IPC calls. A user who only pastes clips should
   * not pay them, so it is mounted on first use — which is also why the gate above
   * costs nothing until Ask has been opened once.
   */
  it('is not mounted until it is first shown', async () => {
    await renderHub();
    expect(askIsMounted()).toBe(false);
    expect(callsTo('list_ai_providers')).toHaveLength(0);

    showAsk();
    await screen.findByLabelText('Ask AI');
    expect(askIsMounted()).toBe(true);
  });

  /**
   * The constraint that shaped this whole file: Ask holds a conversation and, mid
   * answer, a streaming turn. Remounting on a mode switch would drop it.
   */
  it('stays mounted across mode switches rather than remounting', async () => {
    const user = await renderHub();
    await enterAskWithText(user);
    const mounted = callsTo('list_ai_providers').length;

    await user.keyboard('{Meta>}2{/Meta}');
    await waitFor(() => expect(currentMode()).toBe('clips'));
    // Hidden, not gone.
    expect(askIsMounted()).toBe(true);
    expect(askIsShowing()).toBe(false);

    showAsk();
    await waitFor(() => expect(askIsShowing()).toBe(true));
    // A remount would have re-read the provider catalogue and emptied the
    // composer. Neither happened, which is the same thing as "the stream would
    // have survived".
    expect(callsTo('list_ai_providers')).toHaveLength(mounted);
    expect(composer().value).toBe('why is the sky blue');
  });

  it('hands the composer the keyboard on the way in, and the search field on the way out', async () => {
    const user = await renderHub();

    showAsk();
    await screen.findByLabelText('Ask AI');
    await waitFor(() => expect(document.activeElement).toBe(composer()));

    await user.keyboard('{Meta>}1{/Meta}');
    await waitFor(() => expect(document.activeElement).toBe(searchField()));
  });

  it('gives the composer the keyboard back when Settings closes over Ask', async () => {
    // Closing Settings focused the search field — which Ask does not render — so focus fell to
    // <body> and the next keystroke went nowhere.
    const user = await renderHub();
    showAsk();
    await screen.findByLabelText('Ask AI');
    await user.keyboard('{Meta>},{/Meta}');
    await screen.findByLabelText('Search settings');

    await user.keyboard('{Escape}');

    await waitFor(() => expect(screen.queryByLabelText('Search settings')).toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(composer()));
  });

  it('gives the composer the keyboard back when a footer sheet closes over Ask', async () => {
    const user = await renderHub();
    showAsk();
    await screen.findByLabelText('Ask AI');
    await user.click(screen.getByRole('button', { name: /^About/ }));
    await screen.findByRole('dialog');

    await user.keyboard('{Escape}');

    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(composer()));
  });

  it('leaves the keyboard in Settings when the window is shown again under it', async () => {
    // A re-show refocused the mode's own field — under the Settings pane still on screen, so
    // what the user typed next went into a search box they could not see.
    const user = await renderHub();
    await user.keyboard('{Meta>},{/Meta}');
    const settingsSearch = await screen.findByLabelText('Search settings');
    await waitFor(() => expect(document.activeElement).toBe(settingsSearch));

    act(() => emitMock('surface:shown', { surface: 'clipboard' }));

    expect(document.activeElement).toBe(settingsSearch);
  });

  // Two text fields, one of them autofocused by another component, is a surface
  // where nobody can say where a keystroke went.
  it('shows one search field at a time', async () => {
    await renderHub();
    showAsk();
    await screen.findByLabelText('Ask AI');

    expect(screen.queryByLabelText(/^Search /)).toBeNull();
    // Ask brings its own footer, so the counts row stands down too.
    expect(screen.queryByText('3 items')).toBeNull();
  });
});

// ───────────────────────────────────────────────────────────────────────────
describe('Apps mode', () => {
  async function enterApps(user: UserEvent): Promise<void> {
    await user.keyboard('{Meta>}3{/Meta}');
    await waitFor(() => expect(currentMode()).toBe('apps'));
  }

  function appRows(): HTMLElement[] {
    return screen.queryAllByRole('option');
  }

  /**
   * This used to assert the opposite — *"asks for nothing until something is typed"*,
   * with `Type to find an application` on screen and zero calls — and the user said
   * so: "the launcher panel should show all the applications and then when you search
   * it should filter them instead of showing nothing first."
   *
   * The old behaviour was not a bug in this surface; it was the ⌘K palette's
   * membership rule reaching a mode it was not written for. That rule is intact and
   * `appsBrowse.test.tsx` holds it. What changed is which command the Launcher asks:
   * `list_apps`, whose empty-filter answer is everything.
   */
  it('lists every application before anything is typed', async () => {
    const user = await renderHub();
    await enterApps(user);

    await waitFor(() => expect(appRows()).toHaveLength(3));
    expect(screen.queryByText('Type to find an application')).toBeNull();
    expect(callsTo('list_apps')).toHaveLength(1);
  });

  it('narrows to the applications the query names, and shows no verbs', async () => {
    const user = await renderHub();
    await enterApps(user);
    await waitFor(() => expect(appRows()).toHaveLength(3));

    await user.type(searchField(), 'sl');
    await waitFor(() => expect(appRows()).toHaveLength(1));
    expect(appRows()[0]).toHaveTextContent('Slack');
    // An action is not an application, and `source` — not the id prefix — is what
    // tells them apart (`appsOnly`).
    expect(screen.queryByText('UPPERCASE')).toBeNull();
    // The commands are still a ranked call per settled keystroke, and it is now
    // *behind* the rows rather than in front of them: the list narrowed from memory
    // before this reply existed, which is the whole point and is why this needs a
    // `waitFor` where it used to need none. The last call, not the only one: how many
    // keystrokes settle is the runner's to decide, and on a loaded one 's' can settle
    // first, so "one call, for 'sl'" failed with `{ filter: 's' }` once the debounce was
    // made to fire between keystrokes (forced in the follow-up to the 0.5.1 release
    // gate's record-step failures, 2026-12-10).
    await waitFor(() => expect(callsTo('list_actions').at(-1)?.args).toEqual({ filter: 'sl' }));
  });

  it('walks the list with the arrows and launches on ↵', async () => {
    const user = await renderHub();
    await enterApps(user);

    // Two hits: Safari and Slack. The second one is the point — ↵ has to launch
    // what the cursor is on, not the best match.
    await user.type(searchField(), 'a');
    await waitFor(() => expect(appRows()).toHaveLength(2));

    await user.keyboard('{ArrowDown}');
    await waitFor(() =>
      expect(appRows()[1]).toHaveAttribute('aria-selected', 'true'),
    );
    expect(appRows()[1]).toHaveTextContent('Slack');

    fake.actionResult = { type: 'close' };
    await user.keyboard('{Enter}');
    await waitFor(() => expect(callsTo('run_action')).toHaveLength(1));
    expect(callsTo('run_action')[0]!.args).toEqual({
      id: 'app.slack',
      clipId: null,
      query: '',
    });
    // A launch closes the window: leaving the hub floating over the application it
    // just started is the one outcome nobody wants.
    await waitFor(() => expect(callsTo('hide_surface')).toHaveLength(1));
    expect(callsTo('paste_clip')).toHaveLength(0);
  });

  /**
   * `list_apps`, not `list_actions`, and the swap is the point. The Launcher's own
   * backend call is the browse; a broken `list_actions` now costs this mode its
   * command rows and nothing else, and is already reported in the backend's own words
   * by the surface it belongs to — the ⌘K panel (`ClipboardSurface.test.tsx`, "opens
   * and stays usable when the action registry command is missing"). Reporting it here
   * as well would put a message about verbs over a list of applications that works.
   *
   * Failed before the surface is **rendered**, not merely before ⌘3. The hub opens in
   * ⌘1, which also draws application rows, so the browse has already happened by the
   * time ⌘3 is pressed — and `useLauncher`'s fetch keys on "a mode that shows
   * applications", which All and Launcher both are. Switching between them is not a
   * refetch, which is the right behaviour and was found by this test failing.
   */
  it('reports a launcher the backend could not answer, in its own words', async () => {
    fake.failures.set('list_apps', 'launcher is not in this build');
    const user = await renderHub();
    await enterApps(user);

    expect(await screen.findByText(/launcher is not in this build/)).toBeInTheDocument();
    expect(screen.getByText('Could not search your applications.')).toBeInTheDocument();
  });

  it('says so when nothing matches, which is not the same as nothing typed', async () => {
    const user = await renderHub();
    await enterApps(user);

    await user.type(searchField(), 'zzz');
    // An empty scope, in the words every scope uses (design G8).
    expect(await screen.findByText(/Nothing in Apps for 'zzz'/)).toBeInTheDocument();
  });

  /**
   * The query does **not** carry over. It used to, and the argument for that was real —
   * typing `sla` and pressing ⌘2 finds Slack, which is what Spotlight's scope bar does
   * with the text you have already typed. It was still the wrong default:
   *
   * > "as i switch between Clips, Apps and Notes, the search field at the top should
   * > clear, obviously"
   *
   * The common case is not re-scoping one query, it is going somewhere else — and a
   * stale filter makes the new mode look empty, which reads as "Notes is broken" rather
   * than "there is a filter on". One field is still one field; it just starts blank.
   */
  it('clears the query on a mode switch, so the new mode is not silently filtered', async () => {
    const user = await renderHub();
    await user.type(searchField(), 'sla');
    await enterApps(user);

    expect(searchField().value).toBe('');
    // And nothing is being filtered by it. The proof of that used to be an empty list,
    // which was only proof while an empty query meant an empty list; now it is the
    // *whole* list — three applications, not the one `sla` would have left.
    await waitFor(() => expect(appRows()).toHaveLength(3));
  });

  it('hides the clip list rather than showing two lists at once', async () => {
    const user = await renderHub();
    await enterApps(user);
    await waitFor(() => expect(appRows()).toHaveLength(3));

    // No clip is reachable: `*ByRole` skips what is hidden from the accessibility
    // tree, which is exactly what a user (and a screen reader) can get at. The rows
    // that *are* reachable are the Launcher's — asserted by name, because "there are
    // three options" stopped distinguishing the two lists the moment Apps mode had
    // rows of its own with nothing typed.
    expect(screen.queryByRole('listbox', { name: 'Clipboard history' })).toBeNull();
    expect(screen.getByRole('listbox', { name: 'Applications' })).toBeInTheDocument();
    // `some(includes)` and not `expect(titles).not.toContain('first clip')`, which was
    // the first version and could not fail: `toContain` on an **array** asks for an
    // element equal to the whole string, and a row's `textContent` concatenates the kind
    // glyph and the metadata either side of the preview, so it is never exactly that.
    // The assertion read as a second guard and was none.
    expect(appRows().some((row) => row.textContent?.includes('first clip'))).toBe(false);

    // Hidden, not unmounted: the list keeps its scroll position and its selection
    // for the trip back.
    const main = document.querySelector('.dibs-hub-main[hidden]');
    expect(main).not.toBeNull();
    expect(within(main as HTMLElement).getByText('first clip')).toBeInTheDocument();
  });

  it('counts what it is showing in the footer', async () => {
    const user = await renderHub();
    await enterApps(user);
    await user.type(searchField(), 'a');

    expect(await screen.findByText('2 applications')).toBeInTheDocument();
  });
});

// ───────────────────────────────────────────────────────────────────────────
describe('the app-level chords', () => {
  // ⌘, and ⌘Q are about the application, not about a clip. They moved to the
  // hub's keymap so they keep working in the modes that have no clip list.
  it('reach Settings and Quit from every mode', async () => {
    // Premise: Ask AI is on, because Ask is the hardest mode to reach them from.
    fake.settings['ai.enabled'] = true;
    await renderHub();
    // From Ask, which is the hardest case: it brings its own document keymap, so a chord
    // that works here works everywhere. No chord to get in — Ask is a verb now.
    act(() => {
      emitMock('surface:shown', { surface: 'clipboard', mode: 'ask' });
    });
    await screen.findByLabelText('Ask AI');

    // ⌘, opens the Settings *pane* in this window. Asserted from Ask mode, because
    // "from every mode" is the claim — the pane belongs to the hub, not to a mode.
    fireEvent.keyDown(document.body, { key: ',', code: 'Comma', metaKey: true });
    expect(await screen.findByRole('heading', { name: 'Settings' })).toBeInTheDocument();

    // Out again, so ⌘Q is tested against the hub rather than against the pane —
    // `modalOpen` suspends the app chords while a pane is up, deliberately.
    fireEvent.keyDown(document.body, { key: 'Escape', code: 'Escape' });
    await waitFor(() =>
      expect(screen.queryByRole('heading', { name: 'Settings' })).not.toBeInTheDocument(),
    );

    fireEvent.keyDown(composer(), { key: 'q', code: 'KeyQ', metaKey: true });
    await waitFor(() => expect(callsTo('quit_app')).toHaveLength(1));
  });

  it('does not let ⌘2 teleport out of the Settings pane', async () => {
    // A pane is modal over the modes: switching mode underneath it would leave the user
    // reading Settings over a list they did not choose, and closing it would then
    // reveal a surprise. ⎋ is the way out, and it is one key.
    const user = await renderHub();
    fireEvent.keyDown(document.body, { key: ',', code: 'Comma', metaKey: true });
    await screen.findByRole('heading', { name: 'Settings' });

    await user.keyboard('{Meta>}2{/Meta}');

    expect(currentMode()).toBe('all');
    expect(screen.getByRole('heading', { name: 'Settings' })).toBeInTheDocument();
  });
});

/**
 * ⎋ inside Settings › Ask's provider list belongs to what is open there.
 *
 * The hub takes ⎋ on the document's capture phase to close Settings — so a key field or a
 * "Remove the key?" confirmation that waited for its own ⎋ in the bubble phase never saw one,
 * and the press meant to close the field closed the whole pane. Only the real hub shows it:
 * the provider list on its own has no capture listener above it.
 */
describe('Settings › Ask’s About me', () => {
  /**
   * A multi-line field in a window full of keymaps: ↵ is a new line in it and ⌘↵ is the field's,
   * so nothing above it — the hub's capture listener, a mode keymap, Ask's — may claim either.
   */
  it('keeps ↵ and ⌘↵ for the field, with Settings open over the panel', async () => {
    fake.settings['ai.enabled'] = true;
    withAiProvider();
    invalidateProviderCatalogue();
    await renderHub();
    act(() => {
      emitMock('surface:shown', { surface: 'clipboard', pane: 'Ask' });
    });
    const about = (await screen.findByRole('textbox', { name: 'About me' })) as HTMLTextAreaElement;
    about.focus();
    const press = (init: KeyboardEventInit) => {
      const event = new KeyboardEvent('keydown', { bubbles: true, cancelable: true, ...init });
      act(() => {
        about.dispatchEvent(event);
      });
      return event.defaultPrevented;
    };
    expect(press({ key: 'Enter', code: 'Enter' })).toBe(false);
    expect(press({ key: 'Enter', code: 'Enter', metaKey: true })).toBe(false);
    expect(press({ key: 'Enter', code: 'Enter', shiftKey: true })).toBe(false);
    expect(screen.getByRole('heading', { name: 'Settings' })).toBeInTheDocument();
    expect(callsTo('hide_surface')).toHaveLength(0);
    expect(callsTo('paste_clip')).toHaveLength(0);
  });
});

describe('⎋ in Settings › Ask’s provider list', () => {
  async function openAskSettings(): Promise<UserEvent> {
    fake.settings['ai.enabled'] = true;
    withAiProvider();
    // Module state, by design shared by every surface in the window — and so by every test in
    // this file: one that read an empty catalogue earlier would otherwise be served it here.
    invalidateProviderCatalogue();
    const user = await renderHub();
    act(() => {
      emitMock('surface:shown', { surface: 'clipboard', pane: 'Ask' });
    });
    await screen.findByRole('heading', { name: 'Settings' });
    // The list reads the catalogue after it is drawn; the rows are what the tests press.
    await screen.findByRole('button', { name: 'Remove key for Anthropic' });
    return user;
  }

  it('closes the key field and leaves Settings open', async () => {
    const user = await openAskSettings();
    await user.click(screen.getByRole('button', { name: 'Replace key for Anthropic' }));
    expect(screen.getByLabelText('Anthropic API key')).toHaveFocus();

    await user.keyboard('{Escape}');

    expect(screen.queryByLabelText('Anthropic API key')).toBeNull();
    expect(screen.getByRole('heading', { name: 'Settings' })).toBeInTheDocument();
    expect(callsTo('hide_surface')).toHaveLength(0);

    // The control: with nothing open in the list, ⎋ is the hub's again.
    await user.keyboard('{Escape}');
    await waitFor(() => expect(screen.queryByRole('heading', { name: 'Settings' })).not.toBeInTheDocument());
  });

  it('closes the remove confirmation without removing anything, and leaves Settings open', async () => {
    const user = await openAskSettings();
    await user.click(screen.getByRole('button', { name: 'Remove key for Anthropic' }));
    expect(screen.getByRole('button', { name: 'Remove' })).toBeInTheDocument();

    await user.keyboard('{Escape}');

    expect(screen.queryByRole('button', { name: 'Remove' })).toBeNull();
    expect(screen.getByRole('button', { name: 'Remove key for Anthropic' })).toBeInTheDocument();
    expect(screen.getByRole('heading', { name: 'Settings' })).toBeInTheDocument();
    expect(callsTo('delete_ai_key')).toHaveLength(0);
  });
});

describe('the first-run Tour', () => {
  /**
   * Setup asked for the Tour by emitting `surface:shown` with `pane: "tour"` — before this page
   * had subscribed to anything, so the event reached no listener. And the flag that decides it
   * was spent at the same moment, so the Tour never opened on any launch. Rust holds the pane
   * now, and the window asks for it once it is mounted.
   */
  it('asks Rust on mount for a pane it held back, and opens it', async () => {
    fake.pendingPane = 'tour';
    await renderHub();

    expect(await screen.findByRole('heading', { name: 'Tour' })).toBeInTheDocument();
    expect(callsTo('take_pending_pane')).toHaveLength(1);
  });

  it('acknowledges the Tour once it is on screen, which is what spends the first-run flag', async () => {
    // Spending the flag when the page *took* the request would lose the Tour to one that then
    // failed to draw (`crashContainment.test.tsx` has that case). So the ack waits for the pane.
    fake.pendingPane = 'tour';
    await renderHub();

    await screen.findByRole('heading', { name: 'Tour' });
    await waitFor(() => expect(callsTo('tour_shown')).toHaveLength(1));
  });

  it('does not acknowledge a Tour opened any other way', async () => {
    // From General, or from the menu bar: the user may have just switched the launch Tour back
    // on, and opening it to look must not switch it off again.
    await renderHub();
    act(() => emitMock('surface:shown', { surface: 'clipboard', pane: 'tour' }));

    await screen.findByRole('heading', { name: 'Tour' });
    await act(async () => {});
    expect(callsTo('tour_shown')).toHaveLength(0);
  });

  it('opens nothing when nothing was held', async () => {
    await renderHub();
    await waitFor(() => expect(callsTo('take_pending_pane')).toHaveLength(1));
    expect(screen.queryByLabelText('Search settings')).toBeNull();
  });
});
