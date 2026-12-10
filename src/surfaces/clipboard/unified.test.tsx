/**
 * The single list, in the window — ⌘1, the default.
 *
 * `rows.test.ts` asserts the grouping rules without a DOM. This file asserts the things only
 * the assembled surface can show: that the default really is one mixed list, that one cursor
 * crosses the section boundaries, that ↵ does the right *different* thing per row type, and
 * that Ask is gone from the strip without becoming unreachable.
 */
import { act, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type { UserEvent } from '@testing-library/user-event';
import type { Clip } from '@dibs/api';
import { beforeEach, describe, expect, it } from 'vitest';

vi.mock('../../ipc/client', () => import('./testing'));

import { ClipboardSurface } from './ClipboardSurface';
import { DEBOUNCE_MS as CONVERSATION_DEBOUNCE_MS } from './useConversations';
import {
  callsTo,
  defaultFakeApps,
  defaultFakeSettings,
  emitMock,
  fake,
  makeClip,
  resetFake,
} from './testing';

const PINNED = makeClip({ id: 'p1', previewText: 'prod deploy token', pinned: true });
const RECENT = makeClip({ id: 'c1', previewText: 'slack webhook url' });

beforeEach(() => {
  resetFake();
  fake.settings = defaultFakeSettings();
});

async function renderAll(clips: Clip[] = [PINNED, RECENT]): Promise<UserEvent> {
  fake.clips = clips.map((clip) => ({ ...clip }));
  const user = userEvent.setup();
  render(<ClipboardSurface />);
  await waitFor(() => expect(callsTo('list_clips').length).toBeGreaterThan(0));
  return user;
}

function searchField(): HTMLInputElement {
  return screen.getByLabelText('Search everything') as HTMLInputElement;
}

function rows(): HTMLElement[] {
  return screen.queryAllByRole('option');
}

function selectedRow(): HTMLElement {
  const found = rows().find((row) => row.getAttribute('aria-selected') === 'true');
  if (!found) throw new Error('no row is selected');
  return found;
}

function groupTitles(): string[] {
  return Array.from(document.querySelectorAll('.dibs-hub-groupheader')).map(
    (el) => el.textContent ?? '',
  );
}

describe('the default surface', () => {
  it('is one mixed list, not a tab per kind of thing', async () => {
    await renderAll();
    expect(document.querySelector('.dibs-hub-root')!.getAttribute('data-mode')).toBe('all');
    expect(document.querySelector('.dibs-hub-unified')).not.toBeNull();
  });

  it('opens showing what you kept — which no competitor does', async () => {
    // Spotlight, Alfred and Raycast all show nothing until you type. Durable memory is
    // Dibs's claim, so the empty state is the strategy made visible.
    fake.notes = [
      {
        id: 'n1',
        title: 'Deploy runbook',
        body: 'drain the queue',
        createdAt: '2026-09-16T10:00:00.000Z',
        updatedAt: '2026-09-16T10:00:00.000Z',
        pinned: true,
        pinAlias: null,
      },
    ];
    await renderAll();

    await waitFor(() => expect(groupTitles()).toEqual(['Kept', 'Recent']));
    // A pinned clip and a pinned note under one header: the user pinned them for one reason.
    const kept = screen.getByRole('group', { name: 'Kept' });
    expect(within(kept).getAllByRole('option')).toHaveLength(2);
  });

  it('says what it is for when there is nothing at all', async () => {
    // The one place the window gets to explain itself, and it explains the *model* — things,
    // and what you can do with them — rather than listing features.
    await renderAll([]);
    expect(await screen.findByText('Dibs keeps what you copy')).toBeInTheDocument();
    expect(screen.getByText(/to see what you can do with it/)).toBeInTheDocument();
  });
});

describe('typing', () => {
  it('searches clips, notes and applications at once', async () => {
    fake.notes = [
      {
        id: 'n1',
        title: 'slack tokens',
        body: '',
        createdAt: '2026-09-16T10:00:00.000Z',
        updatedAt: '2026-09-16T10:00:00.000Z',
        pinned: false,
        pinAlias: null,
      },
    ];
    const user = await renderAll();

    await user.type(searchField(), 'sla');

    // `sla` is a prefix of "Slack", so this is a *launch* query and Applications lead — see
    // `looksLikeALaunch`. Ordering follows intent rather than a fixed rule, because
    // clips-always-first buries the app you were reaching for.
    await waitFor(() => expect(groupTitles()).toEqual(['Applications', 'Clips', 'Notes']));
    const apps = screen.getByRole('group', { name: 'Applications' });
    expect(within(apps).getByText('Slack')).toBeInTheDocument();
  });

  /**
   * The fuzzy fallback belongs to ⌘3 and must not reach this list.
   *
   * `useLauncher` is shared: ⌘1 and ⌘3 both draw application rows, so both hold the same
   * catalogue. Its fallback — show Rust's fuzzy answer when the six local tiers find
   * nothing — is sound in ⌘3, where applications *are* the list and the only thing a
   * fallback can replace is an empty one. It is not sound here. Here the empty slot it
   * fills is a whole **section** inside a list the user was reading for a clip, so a
   * clipboard search that happens to match no application by name would grow an
   * Applications section out of nowhere; and when the query matches no clip either, that
   * section is the only one, the cursor resets to row 0 (`setMixedSelected(0)` on every
   * query), and ↵ launches an application nobody named — and `latching.record` then
   * teaches the list to prefer it for that query next time.
   *
   * Not a hypothetical. Measured over this machine's real 139-bundle catalogue, 17,363 of
   * the 18,252 two- and three-letter queries match nothing locally and nucleo answers
   * 7,077 of them, so three quarters of three-letter clipboard searches would acquire an
   * Applications section. `ps` is the case in miniature on the default fixture: no title
   * contains it, but `app.safari` does as a subsequence, because `best_match` searches the
   * id too.
   *
   * So the fallback is gated on being the *dedicated* application list, which is the third
   * argument to `useLauncher`.
   */
  it('does not grow an Applications section out of Rust fuzzy matches', async () => {
    const user = await renderAll();
    await user.type(searchField(), 'ps');

    // The ranked call is the commands' call and still happens — the fallback rides it, so
    // the claim is about what is *shown*, never about what is asked. This is the positive
    // control: the reply carrying Safari has arrived.
    await waitFor(() => expect(callsTo('list_actions').length).toBeGreaterThan(0));
    await new Promise((resolve) => setTimeout(resolve, 150));

    expect(groupTitles()).not.toContain('Applications');
    expect(screen.queryByText('Safari')).toBeNull();
  });

  it('explains that narrowing exists when nothing matches', async () => {
    // A mixed search is capped, so someone whose note did not surface needs to know ⌘4 shows
    // all of them. Without that the cap reads as "Dibs cannot find my note".
    const user = await renderAll();
    await user.type(searchField(), 'zzzzz');

    expect(await screen.findByText(/Nothing matches/)).toBeInTheDocument();
    expect(screen.getByText(/narrow to one kind with/)).toBeInTheDocument();
  });
});

describe('one cursor across the sections', () => {
  it('walks out of one section and into the next with ↓', async () => {
    // The claim that makes sections a presentation detail rather than a navigation one.
    // `webhook` is not any app's prefix, so Clips lead and the app follows.
    const user = await renderAll([RECENT]);
    await user.type(searchField(), 'webhook');
    await waitFor(() => expect(groupTitles()).toEqual(['Clips']));

    expect(selectedRow()).toHaveTextContent('slack webhook url');

    // And with a launch query the order flips, so ↵ hits the app with no arrowing — which is
    // the whole point: "i type 'out' to open Outlook ... i have to move quite far down".
    await user.clear(searchField());
    await user.type(searchField(), 'sla');
    await waitFor(() => expect(groupTitles()).toEqual(['Applications', 'Clips']));
    expect(selectedRow()).toHaveTextContent('Slack');
  });

  it('clamps at the ends rather than wrapping', async () => {
    const user = await renderAll([RECENT]);
    await user.keyboard('{ArrowUp}{ArrowUp}');
    expect(selectedRow()).toHaveTextContent('slack webhook url');
  });
});

describe('rank stability', () => {
  it('keeps the cursor on the row it was on when the list is rebuilt above it', async () => {
    // The sources land at different times — clips are in memory, notes and applications arrive
    // after a debounce and a round trip, a copy lands as `clip:added` — so the list is rebuilt
    // while the user is looking at it, and a row inserted above the cursor moves whatever was
    // under it. Press ↵ in that window and you act on something you never chose.
    //
    // Tuna treats this as a bug class ("Results no longer reshuffle after first appearing").
    //
    // This test used to force its rebuild by retyping the last letter, and passed for the wrong
    // reason: the follow effect read a ref written *during render*, so it always re-found the row
    // already under the cursor — the cursor kept its row number — and the note it waited for was
    // added *below* the clip, at a number that did not change. A rebuild that inserts above the
    // row is the case the effect exists for, and a new query now starts at the top as it says.
    const user = await renderAll([RECENT]);

    // A query that matches the clip and nothing else at first.
    await user.type(searchField(), 'sla');
    await waitFor(() => expect(groupTitles()).toEqual(['Applications', 'Clips']));
    /**
     * Let the effects of that last commit flush before pressing a key.
     *
     * `waitFor` resolves from the MutationObserver that saw the commit, and `List`
     * re-binds its `document` keydown handler in a `useEffect` whose deps include
     * `items.length` (`src/ui/List.tsx:56-64`). So there is a window in which the
     * headers say two sections and the listener still closes over the one-row list —
     * and `{ArrowDown}` in that window clamps to 0 and then reads as "the cursor did
     * not move", which is precisely what this test is about and would be a false
     * positive. It failed that way once the suite's worker schedule shifted.
     */
    await act(async () => {});

    // Move onto the clip, which is below the applications.
    await user.keyboard('{ArrowDown}');
    const chosen = selectedRow().textContent;
    expect(chosen).toContain('slack webhook url');

    // Now a rebuild for the same query: a copy that matches it lands above the clip.
    fake.clips = [makeClip({ id: 'c2', previewText: 'slack bot token' }), ...fake.clips];
    act(() => emitMock('clip:added', fake.clips[0]!));
    await waitFor(() =>
      expect(rows().some((row) => row.textContent?.includes('slack bot token'))).toBe(true),
    );

    // Still on the clip — the cursor followed the row, not the row number.
    expect(selectedRow().textContent).toContain('slack webhook url');
    await user.keyboard('{Enter}');
    await waitFor(() => expect(callsTo('paste_clip')).toHaveLength(1));
    expect(callsTo('paste_clip')[0]!.args).toMatchObject({ id: 'c1' });
  });

  it('follows the clip when a copy lands above it in the opening view', async () => {
    const user = await renderAll([
      makeClip({ id: 'a', previewText: 'alpha' }),
      makeClip({ id: 'b', previewText: 'beta' }),
      makeClip({ id: 'c', previewText: 'gamma' }),
    ]);
    await waitFor(() => expect(rows()).toHaveLength(3));
    await user.keyboard('{ArrowDown}{ArrowDown}');
    expect(selectedRow()).toHaveTextContent('gamma');

    fake.clips = [makeClip({ id: 'new', previewText: 'just copied' }), ...fake.clips];
    act(() => emitMock('clip:added', fake.clips[0]!));
    await waitFor(() => expect(rows()).toHaveLength(4));

    expect(selectedRow()).toHaveTextContent('gamma');
  });

  it('follows the clip the user brought the cursor back to at the top', async () => {
    const user = await renderAll([
      makeClip({ id: 'a', previewText: 'alpha' }),
      makeClip({ id: 'b', previewText: 'beta' }),
    ]);
    await waitFor(() => expect(rows()).toHaveLength(2));
    await user.keyboard('{ArrowDown}{ArrowUp}');

    fake.clips = [makeClip({ id: 'new', previewText: 'just copied' }), ...fake.clips];
    act(() => emitMock('clip:added', fake.clips[0]!));
    await waitFor(() => expect(rows()).toHaveLength(3));

    expect(selectedRow()).toHaveTextContent('alpha');
  });

  it('starts a new query at the top of its answer, wherever the cursor was', async () => {
    // "A new query is a new answer; start at the top of it." The follow effect overrode that:
    // it re-found the row under the old cursor position, so typing after ↓↓ left the cursor on
    // the third row of a list the user had not looked at yet.
    const user = await renderAll([
      makeClip({ id: 'a', previewText: 'alpha' }),
      makeClip({ id: 'b', previewText: 'beta' }),
      makeClip({ id: 'c', previewText: 'gamma' }),
    ]);
    await waitFor(() => expect(rows()).toHaveLength(3));
    await user.keyboard('{ArrowDown}{ArrowDown}');

    await user.type(searchField(), 'a');

    await waitFor(() => expect(rows()[0]).toHaveAttribute('aria-selected', 'true'));
  });
});

describe('↵ means whatever the row means', () => {
  it('pastes a clip', async () => {
    const user = await renderAll([RECENT]);
    await user.keyboard('{Enter}');
    await waitFor(() => expect(callsTo('paste_clip')).toHaveLength(1));
    expect(callsTo('paste_clip')[0]!.args).toMatchObject({ id: 'c1' });
  });

  it('launches an application', async () => {
    // Per type, because "the obvious thing" genuinely differs — and pretending otherwise
    // would be the incoherence this whole redesign removes.
    const user = await renderAll([]);
    await user.type(searchField(), 'saf');
    await waitFor(() => expect(rows().length).toBeGreaterThan(0));

    await user.keyboard('{Enter}');
    await waitFor(() => expect(callsTo('run_action').length).toBeGreaterThan(0));
    expect(callsTo('run_action').at(-1)!.args).toMatchObject({ id: 'app.safari' });
  });

  it('opens a note for editing', async () => {
    fake.notes = [
      {
        id: 'n1',
        title: 'zebra note',
        body: 'the body',
        createdAt: '2026-09-16T10:00:00.000Z',
        updatedAt: '2026-09-16T10:00:00.000Z',
        pinned: false,
        pinAlias: null,
      },
    ];
    const user = await renderAll([]);
    await user.type(searchField(), 'zebra');
    await waitFor(() => expect(rows().length).toBeGreaterThan(0));

    await user.keyboard('{Enter}');
    await waitFor(() => expect(callsTo('get_note').length).toBeGreaterThan(0));
  });
});

describe('Ask', () => {
  it('is the fifth tab, after the four scopes over one list', async () => {
    // A tab again, at ⌘5 — "as right now it seems very disconnected from the rest of Dibs".
    // Still not a scope: the four before it filter one list, and Ask does not. The strip is
    // behind `ui.showTabs` now (design G8) — the chip in the field says the same thing.
    fake.settings['ui.showTabs'] = true;
    await renderAll();
    expect(screen.getAllByRole('tab').map((t) => t.textContent?.replace(/⌘\d/, ''))).toEqual([
      'All',
      'Clips',
      'Launcher',
      'Notes',
      'Ask',
    ]);
  });

  it('is still reachable, so a bound hotkey keeps working', async () => {
    // ⌥Space is a global shortcut someone may rely on, and it still lands in the Ask tab.
    // Premise: Ask AI is on; with it off Rust does not register ⌥Space at all.
    fake.settings['ai.enabled'] = true;
    await renderAll();
    act(() => {
      emitMock('surface:shown', { surface: 'clipboard', mode: 'ask' });
    });
    expect(await screen.findByLabelText('Ask AI')).toBeInTheDocument();
  });
});

describe('the actions gesture, on an application', () => {
  /**
   * "the applications show in the list, when i hover over them i am not able to press
   * right key to get to their actions.... actions appear for the clips, but not for the
   * apps.. the hotkey is shown however."
   *
   * The hint was the tell: the footer advertised `→` on every row and the handler took
   * clips only. These tests are at the surface because that is the only level where the
   * gesture, the row type and the panel meet — `rows.test.ts` cannot see a keystroke and
   * `ActionsPanel.test.tsx` cannot see which row the cursor was on.
   */
  async function selectSlack(user: UserEvent): Promise<void> {
    await user.type(searchField(), 'sla');
    // `sla` is a launch query, so Applications lead and Slack is the first row.
    await waitFor(() => expect(groupTitles()[0]).toBe('Applications'));
    await waitFor(() => expect(selectedRow().textContent).toContain('Slack'));
  }

  it('opens the verbs for the application under the cursor', async () => {
    const user = await renderAll();
    await selectSlack(user);

    await user.keyboard('{ArrowRight}');

    // Scoped to the panel: the row behind it is also labelled "Application", and a
    // document-wide query would pass on the row alone — which is the state before this
    // change.
    await waitFor(() => expect(document.querySelector('.dibs-actions-root')).not.toBeNull());
    const panel = document.querySelector('.dibs-actions-root') as HTMLElement;
    expect(within(panel).getByText('Application')).toBeInTheDocument();
    expect(within(panel).getByText('Slack')).toBeInTheDocument();
    expect(within(panel).getByText('Reveal in Finder')).toBeInTheDocument();
  });

  it('does not offer a clip verb on an application', async () => {
    // The kind gate, seen from the surface. *UPPERCASE* on Slack is the failure that
    // faking an application as a clip would have produced.
    const user = await renderAll();
    await selectSlack(user);

    await user.keyboard('{ArrowRight}');
    await screen.findByText('Reveal in Finder');

    expect(screen.queryByText('UPPERCASE')).not.toBeInTheDocument();
    expect(screen.queryByText('Trim whitespace')).not.toBeInTheDocument();
  });

  it('runs a verb against the application id', async () => {
    const user = await renderAll();
    await selectSlack(user);
    await user.keyboard('{ArrowRight}');
    await screen.findByText('Reveal in Finder');

    await user.type(screen.getByLabelText('Search actions'), 'reveal');
    await user.keyboard('{Enter}');

    await waitFor(() => expect(callsTo('run_action').length).toBe(1));
    expect(callsTo('run_action')[0]?.args).toMatchObject({
      id: 'app.reveal',
      appId: 'app.slack',
      clipId: null,
    });
  });

  it('leaves a note row alone, and says so by not advertising the gesture', async () => {
    // There is no `ActionKind::Note` yet. Rather than opening a panel reading "no actions
    // apply", `→` does nothing on a note — and the footer hides the hint, because the
    // complaint above was caused by a hint that was not true.
    fake.notes = [
      {
        id: 'n1',
        title: 'slack tokens',
        body: '',
        createdAt: '2026-09-16T10:00:00.000Z',
        updatedAt: '2026-09-16T10:00:00.000Z',
        pinned: false,
        pinAlias: null,
      },
    ];
    const user = await renderAll([]);
    await user.type(searchField(), 'slack tokens');

    await waitFor(() => expect(selectedRow().textContent).toContain('slack tokens'));
    expect(screen.queryByText('actions')).not.toBeInTheDocument();

    await user.keyboard('{ArrowRight}');

    expect(document.querySelector('.dibs-actions-root')).toBeNull();
  });
});

describe('pins collapsed in ⌘2', () => {
  /**
   * Collapsing the pinned section is a Clips-tab choice about room, and it took the pins out of
   * `flat` — the list every clip verb looked its row up in. All still draws them, so on a pinned
   * row in All ↵, ⌥⌫ and the pin's own ⌥<letter> did nothing, and ⌥R's field closed the moment it
   * opened (the rename effect saw its clip "gone").
   */
  const pinned = () =>
    makeClip({ id: 'p1', previewText: 'prod deploy token', pinned: true, pinAlias: 'd' });
  const recent = () => makeClip({ id: 'c1', previewText: 'slack webhook url' });

  async function collapsedInClips(): Promise<UserEvent> {
    const user = await renderAll([pinned(), recent()]);
    await user.keyboard('{Meta>}2{/Meta}');
    await user.click(await screen.findByRole('button', { name: /Pinned/ }));
    await waitFor(() =>
      expect(screen.getByRole('button', { name: /Pinned/ })).toHaveAttribute('aria-expanded', 'false'),
    );
    await user.keyboard('{Meta>}1{/Meta}');
    await waitFor(() => expect(selectedRow()).toHaveTextContent('prod deploy token'));
    return user;
  }

  it('still pastes a pinned row on ↵', async () => {
    const user = await collapsedInClips();
    await user.keyboard('{Enter}');
    await waitFor(() => expect(callsTo('paste_clip')).toHaveLength(1));
    expect(callsTo('paste_clip')[0]!.args).toMatchObject({ id: 'p1' });
  });

  it('still deletes a pinned row on ⌥⌫', async () => {
    const user = await collapsedInClips();
    await user.keyboard('{Alt>}[Backspace]{/Alt}');
    await waitFor(() => expect(callsTo('delete_clip')).toHaveLength(1));
    expect(callsTo('delete_clip')[0]!.args).toMatchObject({ clipId: 'p1' });
  });

  it('still reaches a pin by its ⌥<letter>', async () => {
    const user = await collapsedInClips();
    await user.keyboard('{ArrowDown}');
    await user.keyboard('{Alt>}[KeyD]{/Alt}');
    await waitFor(() => expect(callsTo('paste_clip')).toHaveLength(1));
    expect(callsTo('paste_clip')[0]!.args).toMatchObject({ id: 'p1' });
  });

  it('keeps the name field open on a pinned row', async () => {
    const user = await collapsedInClips();
    await user.keyboard('{Alt>}[KeyR]{/Alt}');
    const field = await screen.findByLabelText('Name this clip');
    await act(async () => {});
    expect(field).toBeInTheDocument();
    expect(document.activeElement).toBe(field);
  });
});

describe('getting back to a conversation', () => {
  /**
   * "so i have 'asked AI about something' and it has gone to the Ask panel, then i can get
   * back to the standard [Dibs] window by pressing cmd+1.. but how do i ever get back to
   * that specific Ask AI?"
   *
   * The archive at ⌘Y could always resume one — from inside Ask, which is the surface you
   * have just left. So a conversation is now a row in the one list, findable by typing a
   * word from the question.
   */
  const CHAT = {
    id: 'conv-1',
    title: 'Kubernetes rollout strategy',
    provider: 'anthropic',
    model: 'claude-opus-5',
    createdAt: '2026-09-17T09:00:00.000Z',
    updatedAt: '2026-09-17T09:05:00.000Z',
    messageCount: 4,
    preview: 'how do I drain a node without downtime',
  };

  beforeEach(() => {
    fake.conversations = [CHAT];
    // Premise: a user who has turned Ask AI on (`ai.enabled` ships off).
    fake.settings['ai.enabled'] = true;
  });

  it('is not searched for while Ask AI is off, because the row could only open Ask', async () => {
    // AGENTS.md §1.1. A conversation row's ↵ resumes it in Ask; with the switch off that
    // is a row that does nothing, so the list neither asks for conversations nor draws one.
    fake.settings['ai.enabled'] = false;
    const user = await renderAll();
    await user.type(searchField(), 'drain');

    // Past the hook's debounce, with margin: asserting before it could fire would pass
    // whether or not the switch is honoured — which is what this test first did.
    await act(() => new Promise((resolve) => setTimeout(resolve, CONVERSATION_DEBOUNCE_MS * 4)));
    expect(searchField().value).toBe('drain');
    expect(groupTitles()).not.toContain('Conversations');
    expect(callsTo('list_conversations')).toHaveLength(0);
  });

  it('finds a conversation by a word from the question', async () => {
    const user = await renderAll();
    await user.type(searchField(), 'drain');

    await waitFor(() => expect(groupTitles()).toContain('Conversations'));
    const section = screen.getByRole('group', { name: 'Conversations' });
    expect(within(section).getByText('Kubernetes rollout strategy')).toBeInTheDocument();
    // The model and the message count, so two threads about the same subject are
    // distinguishable without opening either.
    expect(within(section).getByText(/4 messages/)).toBeInTheDocument();
  });

  it('searches the questions only, leaving the answers to ⌘Y', async () => {
    // All searches on every keystroke, on the store's one lock; the answers are the longest
    // text in the archive and not what a row here is labelled by (`conversations::Within`).
    const user = await renderAll();
    await user.type(searchField(), 'drain');

    await waitFor(() => expect(callsTo('list_conversations').length).toBeGreaterThan(0));
    for (const call of callsTo('list_conversations')) expect(call.args).toMatchObject({ questionsOnly: true });
  });

  it('drops a chat row at once when hiding a clip took its text out of that conversation', async () => {
    // REREVIEW N3: the toast said the conversation no longer kept the clip's text while its row
    // went on showing the opening that quoted it, until the next keystroke.
    const user = await renderAll([makeClip({ id: 'c9', previewText: 'kubectl drain node-7' })]);
    await user.type(searchField(), 'drain');
    await waitFor(() => expect(groupTitles()).toContain('Conversations'));
    const asked = callsTo('list_conversations').length;

    // What Rust's hide does to the archive: the question that quoted the clip no longer matches.
    fake.conversationsCitingClip = { c9: 1 };
    fake.conversations = [];
    await user.keyboard('{Alt>}s{/Alt}');

    await waitFor(() => expect(callsTo('set_clip_secret').map((c) => c.args)).toEqual([expect.objectContaining({ clipId: 'c9', secret: true })]));
    await waitFor(() => expect(groupTitles()).not.toContain('Conversations'));
    expect(callsTo('list_conversations').length).toBeGreaterThan(asked);
  });

  it('drops the chat rows when Erase everything erases the conversations, and not on a Clear', async () => {
    // The owner's decision (2026-11-05): Rust erases every kept conversation and says so with
    // `conversations:erased`; the rows went on showing threads that were gone until the next key.
    const user = await renderAll();
    await user.type(searchField(), 'drain');
    // Counted once the whole word has been asked, not once the group shows: 'd' finds the
    // same conversation, and where a loaded runner lets the debounce fire between keystrokes
    // the 'drain' request came after the count and read as a Clear re-asking (forced in the
    // follow-up to the 0.5.1 release gate's record-step failures, 2026-12-10).
    await waitFor(() => expect(callsTo('list_conversations').at(-1)?.args.query).toBe('drain'));
    await waitFor(() => expect(groupTitles()).toContain('Conversations'));
    const asked = callsTo('list_conversations').length;

    fake.conversations = [];
    act(() => emitMock('history:cleared', null));
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, CONVERSATION_DEBOUNCE_MS * 3));
    });
    expect(callsTo('list_conversations')).toHaveLength(asked);

    act(() => emitMock('conversations:erased', null));
    await waitFor(() => expect(groupTitles()).not.toContain('Conversations'));
    expect(callsTo('list_conversations').length).toBeGreaterThan(asked);
  });

  it('puts conversations last, because a query is rarely aiming at one', async () => {
    // Ordering is a claim about intent. `drain` is far more likely to be a clip search
    // than a request for a chat transcript — and the latch is what overrides that once
    // the user has chosen otherwise for this query.
    const user = await renderAll([makeClip({ id: 'c9', previewText: 'kubectl drain node-7' })]);
    await user.type(searchField(), 'drain');

    await waitFor(() => expect(groupTitles()).toContain('Conversations'));
    expect(groupTitles().indexOf('Conversations')).toBe(groupTitles().length - 1);
  });

  it('shows none of them until something is typed', async () => {
    // The opening view is what you *kept*. A conversation is not something you pinned, and
    // three of them on every launch would push the clipboard history down for a question
    // nobody asked yet.
    await renderAll();
    await waitFor(() => expect(callsTo('list_clips').length).toBeGreaterThan(0));

    expect(groupTitles()).not.toContain('Conversations');
    expect(callsTo('list_conversations')).toHaveLength(0);
  });

  it('resumes the thread in Ask when you press ↵ on it', async () => {
    const user = await renderAll();
    await user.type(searchField(), 'drain');
    await waitFor(() => expect(groupTitles()).toContain('Conversations'));

    // Walk to the conversation row — it is last — and open it.
    const chatRow = rows().findIndex((row) => row.textContent?.includes('Kubernetes'));
    expect(chatRow).toBeGreaterThanOrEqual(0);
    for (let i = 0; i < chatRow; i += 1) await user.keyboard('{ArrowDown}');
    await user.keyboard('{Enter}');

    // Ask is on screen, and it asked for *that* conversation.
    await waitFor(() => expect(callsTo('get_conversation')).toHaveLength(1));
    expect(callsTo('get_conversation')[0]?.args).toEqual({ id: 'conv-1' });
    expect(document.querySelector('.dibs-hub-root')!.getAttribute('data-mode')).toBe('ask');
  });

  it('opens the thread again when it is chosen a second time, after ⌘N', async () => {
    // The id stayed set after use and Ask keyed its effect on the value, so choosing the same
    // conversation again was the same value: nothing was fetched, and Ask went on showing the
    // empty thread ⌘N had started.
    const user = await renderAll();
    const thread = () => screen.queryByRole('log', { name: 'Conversation' });
    async function openTheChat(): Promise<void> {
      await user.type(searchField(), 'drain');
      await waitFor(() => expect(groupTitles()).toContain('Conversations'));
      const chatRow = rows().findIndex((row) => row.textContent?.includes('Kubernetes'));
      for (let i = 0; i < chatRow; i += 1) await user.keyboard('{ArrowDown}');
      await user.keyboard('{Enter}');
    }

    await openTheChat();
    await waitFor(() => expect(thread()).not.toBeNull());
    await user.keyboard('{Meta>}n{/Meta}');
    await waitFor(() => expect(thread()).toBeNull());
    await user.keyboard('{Meta>}1{/Meta}');
    await openTheChat();

    await waitFor(() => expect(callsTo('get_conversation')).toHaveLength(2));
    await waitFor(() => expect(thread()).toHaveTextContent('how do I drain a node without downtime'));
  });

  it('teaches the query what it meant, like any other row', async () => {
    // A conversation is latchable because it is an ordinary thing in the list. Choosing it
    // for `drain` twice is what makes `drain` mean the thread rather than the clip.
    const user = await renderAll();
    await user.type(searchField(), 'drain');
    await waitFor(() => expect(groupTitles()).toContain('Conversations'));

    const chatRow = rows().findIndex((row) => row.textContent?.includes('Kubernetes'));
    for (let i = 0; i < chatRow; i += 1) await user.keyboard('{ArrowDown}');
    await user.keyboard('{Enter}');

    await waitFor(() => expect(callsTo('record_query_choice')).toHaveLength(1));
    expect(callsTo('record_query_choice')[0]?.args).toEqual({
      query: 'drain',
      kind: 'chat',
      id: 'conv-1',
    });
  });
});

describe('machine commands, from the primary window', () => {
  /**
   * "the actions for the Application type are for the System as a whole, for e.g. Restart,
   * Screenshot etc.. should these not be from the primary window rather? so if i wanted to
   * 'restart' or 'screenshot' or whatever, should that not be from the primary window, not
   * from the action of a 'application'?"
   *
   * Yes. The 28 system and window verbs are `ActionKind::Global` and the ⌘K panel offered
   * globals on every target, so they showed up under Safari. They are named in the main field
   * now, which is both where the user looked and where a launcher puts them.
   *
   * `list_actions` has always returned them — `appsOnly` threw them away — so this is keeping
   * what was already on the wire rather than a new fetch.
   */
  beforeEach(() => {
    fake.apps = [
      ...defaultFakeApps(),
      { id: 'system.restart', title: 'Restart', icon: '↻', source: 'registry', keywords: [] },
      {
        id: 'system.screenshot',
        title: 'Screenshot Region',
        icon: '⌗',
        source: 'registry',
        keywords: [],
      },
      { id: 'window.left', title: 'Left Half', icon: '◧', source: 'registry', keywords: [] },
      // A clip transform, which must **not** become a row: `case.upper` needs a clip, so a row
      // offering it with nothing selected would be a row that cannot run.
      { id: 'case.upper', title: 'UPPERCASE', icon: null, source: 'registry', keywords: [] },
    ];
  });

  it('finds a system command by name', async () => {
    const user = await renderAll([]);
    await user.type(searchField(), 'restart');

    await waitFor(() => expect(groupTitles()).toContain('Commands'));
    const section = screen.getByRole('group', { name: 'Commands' });
    expect(within(section).getByText('Restart')).toBeInTheDocument();
  });

  it('finds a window command too', async () => {
    const user = await renderAll([]);
    await user.type(searchField(), 'left');

    await waitFor(() => expect(groupTitles()).toContain('Commands'));
    expect(screen.getByText('Left Half')).toBeInTheDocument();
  });

  it('does not offer a clip transform as a command row', async () => {
    // The one filter that matters: a row is a promise about what ↵ will do, and `case.upper`
    // with nothing selected cannot keep it.
    const user = await renderAll([]);
    await user.type(searchField(), 'upper');

    await waitFor(() => expect(callsTo('list_actions').length).toBeGreaterThan(0));
    expect(screen.queryByText('UPPERCASE')).not.toBeInTheDocument();
  });

  it('runs it on ↵, with no noun', async () => {
    const user = await renderAll([]);
    await user.type(searchField(), 'restart');
    await waitFor(() => expect(groupTitles()).toContain('Commands'));
    await waitFor(() => expect(selectedRow().textContent).toContain('Restart'));

    await user.keyboard('{Enter}');

    await waitFor(() => expect(callsTo('run_action').length).toBe(1));
    expect(callsTo('run_action')[0]?.args).toEqual({
      id: 'system.restart',
      clipId: null,
      appId: null,
      query: '',
    });
  });

  it('says ↵ runs it, and offers no → on it', async () => {
    const user = await renderAll([]);
    await user.type(searchField(), 'restart');
    await waitFor(() => expect(selectedRow().textContent).toContain('Restart'));

    expect(await screen.findByText('run')).toBeInTheDocument();
    expect(screen.queryByText('actions')).not.toBeInTheDocument();
  });

  it('sits beside Applications, not among the clips', async () => {
    // `resta` and `outl` are the same kind of intent — naming a thing to run — so commands
    // belong on the same side of the list as applications.
    const user = await renderAll([makeClip({ id: 'c1', previewText: 'restart the deploy' })]);
    await user.type(searchField(), 'restart');

    await waitFor(() => expect(groupTitles()).toContain('Commands'));
    const titles = groupTitles();
    expect(titles.indexOf('Commands')).toBeLessThan(titles.indexOf('Clips'));
  });
});

describe('the list scrolls with the selection', () => {
  /**
   * "if i press up or down to move to the next or last item in the list, then when i get to the
   * bottom/or_top, then the list should scroll with it, otherwise i can't see the next items."
   *
   * `UnifiedList` had **no** scroll-following at all — `ui/List` and `VirtualList` both do it,
   * and the mixed list was the one that never got it, which is why it only showed up in All.
   * The cursor walked off the visible area and kept going, so ↵ acted on a row nobody could
   * see.
   *
   * jsdom does not implement `scrollIntoView`, so these assert the *call* — which is the whole
   * of the behaviour, since the browser does the scrolling. Asserting a pixel offset instead
   * would be asserting jsdom's layout, which has none.
   */
  function scrollSpy(): { calls: { block?: string }[] } {
    const calls: { block?: string }[] = [];
    // Defined on the prototype, because the rows are created by React after this runs.
    (Element.prototype as unknown as { scrollIntoView: unknown }).scrollIntoView = function (
      opts?: { block?: string },
    ) {
      calls.push(opts ?? {});
    };
    return { calls };
  }

  it('scrolls the newly selected row into view on ↓', async () => {
    const spy = scrollSpy();
    const user = await renderAll([
      makeClip({ id: 'c1', previewText: 'one' }),
      makeClip({ id: 'c2', previewText: 'two' }),
      makeClip({ id: 'c3', previewText: 'three' }),
    ]);
    const before = spy.calls.length;

    await user.keyboard('{ArrowDown}');

    expect(spy.calls.length).toBeGreaterThan(before);
  });

  it('asks for the smallest scroll that works, not a jump to the centre', async () => {
    // `block: 'nearest'` does nothing while the row is visible and moves by one row at an
    // edge. Centring would re-lay the whole list on every arrow press, which reads as the
    // list fighting the user.
    const spy = scrollSpy();
    const user = await renderAll([
      makeClip({ id: 'c1', previewText: 'one' }),
      makeClip({ id: 'c2', previewText: 'two' }),
    ]);

    await user.keyboard('{ArrowDown}');

    expect(spy.calls.at(-1)?.block).toBe('nearest');
  });

  it('scrolls on ↑ as well as ↓', async () => {
    const spy = scrollSpy();
    const user = await renderAll([
      makeClip({ id: 'c1', previewText: 'one' }),
      makeClip({ id: 'c2', previewText: 'two' }),
    ]);
    await user.keyboard('{ArrowDown}');
    const afterDown = spy.calls.length;

    await user.keyboard('{ArrowUp}');

    expect(spy.calls.length).toBeGreaterThan(afterDown);
  });

});

/**
 * The panel is **hidden, not unmounted** — `close` calls `hide_surface` and nothing else
 * (`ClipboardSurface.tsx`), so every piece of React state survives a hide. Three effects reset the
 * three cursors, and all three key on the *query* changing. Reopening with the same query — which
 * is what the empty field always is — therefore restored wherever the cursor was left.
 *
 * Reported on the first signed run: *"on a new/fresh search, the selected item should be the first
 * in the list, at the moment the index stays where it was the last time."* DIBS-048 enumerates three
 * pieces of reopen state and the cursor is not one of them, so this is a fourth. Since 2026-10-26 the
 * query is emptied too, on the hide, along with the overlays that sit over the list.
 */
describe('reopening the panel', () => {
  it('puts the cursor back at the top of the mixed list', async () => {
    const user = await renderAll();
    // The list first: ↓ pressed before it renders moves nothing, which on a loaded host read
    // as this test failing (2026-10-26, EC2, several agents' runs at once).
    await waitFor(() => expect(selectedRow()).toHaveTextContent('prod deploy token'));
    await user.keyboard('{ArrowDown}');
    await waitFor(() => expect(selectedRow()).toHaveTextContent('slack webhook url'));

    act(() => {
      emitMock('surface:shown', { surface: 'clipboard' });
    });

    await waitFor(() => expect(selectedRow()).toHaveTextContent('prod deploy token'));
  });

  it('puts the cursor back at the top in Apps mode, where the report came from', async () => {
    fake.apps = defaultFakeApps();
    const user = await renderAll([]);
    await user.keyboard('{Meta>}3{/Meta}');
    await screen.findByLabelText('Search applications');
    // No query, on purpose: the reset effects that key on the query cannot fire, so only the
    // reshow's own `setAppSelected(0)` can put the cursor back.
    await waitFor(() => expect(rows().length).toBeGreaterThan(1));
    const first = rows()[0]!.textContent;
    await user.keyboard('{ArrowDown}');
    expect(selectedRow().textContent).not.toBe(first);

    act(() => {
      emitMock('surface:shown', { surface: 'clipboard' });
    });

    await waitFor(() => expect(selectedRow().textContent).toBe(first));
  });

  it('puts the cursor back at the top in Notes mode', async () => {
    fake.notes = ['first note', 'second note'].map((title, i) => ({
      id: `n${i}`,
      title,
      body: '',
      createdAt: '2026-09-16T10:00:00.000Z',
      updatedAt: `2026-09-16T10:0${9 - i}:00.000Z`,
      pinned: false,
      pinAlias: null,
    }));
    const user = await renderAll([]);
    await user.keyboard('{Meta>}4{/Meta}');
    await screen.findByLabelText('Search notes');
    await waitFor(() => expect(rows().length).toBe(2));
    const first = rows()[0]!.textContent;
    await user.keyboard('{ArrowDown}');
    expect(selectedRow().textContent).not.toBe(first);

    act(() => {
      emitMock('surface:shown', { surface: 'clipboard' });
    });

    await waitFor(() => expect(selectedRow().textContent).toBe(first));
  });

  /**
   * *"everytime we reopen the [Dibs] popup, it should be fresh without showing anything we typed
   * in last time"* (2026-10-26) — DIBS-048's open row, the query across a hide, answered. Emptied
   * on `surface:hidden`, which Rust sends from every route that hides the panel.
   */
  it('empties the query when the panel is hidden, and keeps the mode', async () => {
    fake.apps = defaultFakeApps();
    const user = await renderAll([]);
    await user.keyboard('{Meta>}3{/Meta}');
    const field = (await screen.findByLabelText('Search applications')) as HTMLInputElement;
    await user.type(field, 'a');
    // The control: the text really is in the field before the hide.
    expect(field.value).toBe('a');

    act(() => {
      emitMock('surface:hidden', { surface: 'clipboard' });
      emitMock('surface:shown', { surface: 'clipboard' });
    });

    await waitFor(() => expect(field.value).toBe(''));
    // A payload with no `mode` still means leave the scope alone.
    expect(document.querySelector('.dibs-hub-root')).toHaveAttribute('data-mode', 'apps');
  });

  /**
   * `surface:shown` also reaches a panel that never went away — Settings… in the menu bar sends
   * it to an open hub. A reset there emptied the field mid-typing; the review that found it is
   * why the reset is on the hide.
   */
  it('keeps the query when the panel is shown without having been hidden', async () => {
    const user = await renderAll();
    await user.type(searchField(), 'webhook');

    act(() => {
      emitMock('surface:shown', { surface: 'clipboard' });
    });

    // Given time to be wrong: the reshow's other resets have run by the time the cursor is back.
    await waitFor(() => expect(selectedRow()).toBeInTheDocument());
    expect(searchField().value).toBe('webhook');
  });

  it('keeps the query when a different window is hidden', async () => {
    const user = await renderAll();
    await user.type(searchField(), 'webhook');

    act(() => {
      emitMock('surface:hidden', { surface: 'ask' });
    });

    expect(searchField().value).toBe('webhook');
  });

  it('closes the actions overlay and the text typed into it', async () => {
    const user = await renderAll();
    await user.type(searchField(), 'sla');
    await waitFor(() => expect(selectedRow().textContent).toContain('Slack'));
    await user.keyboard('{ArrowRight}');
    await screen.findByText('Reveal in Finder');
    await user.type(screen.getByLabelText('Search actions'), 'rev');

    act(() => {
      emitMock('surface:hidden', { surface: 'clipboard' });
      emitMock('surface:shown', { surface: 'clipboard' });
    });

    await waitFor(() => expect(document.querySelector('.dibs-actions-root')).toBeNull());
    expect(screen.queryByLabelText('Search actions')).not.toBeInTheDocument();
    expect(searchField().value).toBe('');
  });
});
