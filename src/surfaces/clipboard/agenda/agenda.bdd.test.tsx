/**
 * Calendar & Reminders in the field, as scenarios — over the browser harness's backend
 * (`src/ipc/mockAgenda.ts`, a clock stopped at Tuesday 27 October 2026, 10:00) through the real
 * hook and card.
 *
 * What Rust decides — the grammar's corpora, the permission flow, the one EventKit thread, the
 * revocations and hangs — is asserted in `src-tauri/src/agenda/` and `tests/chaos_eventkit.rs`.
 * These hold what the field does: that typing never reads, asks or writes; that ↵ sends the text
 * and nothing else; and that each key on the card does what its hint says, and only while it can.
 */
import { act, render, screen, waitFor } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';

const calls: { cmd: string; args: Record<string, unknown> }[] = [];
const settings = { enabled: true, asYouType: false };
/** While set, `agenda_run` waits for it: a write still in flight. */
const held: { agendaRun: Promise<void> | null } = { agendaRun: null };

vi.mock('../../../ipc/client', async () => {
  const { mockAgenda } = await import('../../../ipc/mockAgenda');
  return {
    isTauri: false,
    invoke: async (cmd: string, args: Record<string, unknown> = {}) => {
      calls.push({ cmd, args });
      if (cmd === 'open_privacy_pane') return null;
      if (cmd === 'agenda_run' && held.agendaRun !== null) await held.agendaRun;
      return mockAgenda(cmd, args, settings);
    },
    onEvent: async () => () => {},
    emitMock: () => {},
  };
});

import { answerMockAgendaPrompt, mockAgendaState, resetMockAgenda, setMockAgendaAccess } from '../../../ipc/mockAgenda';
import { AgendaCard, AgendaRowBody } from './AgendaViews';
import { useAgenda, useAgendaPreview } from './useAgenda';

const callsTo = (cmd: string) => calls.filter((c) => c.cmd === cmd).map((c) => c.args);
const key = (init: KeyboardEventInit & { key: string }) => new KeyboardEvent('keydown', { cancelable: true, ...init });
const settle = () => act(async () => new Promise((r) => setTimeout(r, 120)));
/** Click a row found outside `act`: awaiting a query inside `act` holds React's commit until it ends. */
const press = (element: HTMLElement) => act(async () => element.click());

beforeEach(() => {
  calls.length = 0;
  settings.enabled = true;
  settings.asYouType = false;
  held.agendaRun = null;
  resetMockAgenda();
});

let clock = 1_000_000;
const now = () => clock;
const notified = vi.fn();

/** As the surface wires it: the page's own clock, read at render for the card's hints. */
function SurfaceClockHarness({ query }: { readonly query: string }) {
  const preview = useAgendaPreview(query, true);
  const agenda = useAgenda(query, true, { notify: vi.fn(), readAsYouType: false });
  return (
    <>
      {preview && (
        <button onClick={() => agenda.run(preview)}>
          <AgendaRowBody agenda={preview} />
        </button>
      )}
      {agenda.card && <AgendaCard card={agenda.card} now={Date.now()} />}
    </>
  );
}

function Harness({ query }: { readonly query: string }) {
  const preview = useAgendaPreview(query, true);
  const agenda = useAgenda(query, true, { notify: notified, readAsYouType: settings.asYouType, now });
  (globalThis as { __agenda?: typeof agenda; __preview?: typeof preview }).__agenda = agenda;
  (globalThis as { __preview?: typeof preview }).__preview = preview;
  return (
    <>
      {preview && (
        <button onClick={() => agenda.run(preview)}>
          <AgendaRowBody agenda={preview} />
        </button>
      )}
      {agenda.card && <AgendaCard card={agenda.card} now={clock} />}
    </>
  );
}
const agenda = () => (globalThis as unknown as { __agenda: ReturnType<typeof useAgenda> }).__agenda;

describe('Scenario: the row says what ↵ will do, and when — and typing touches nothing', () => {
  it('When I type "remind me at 5 to call Sam", Then the row says the moment it read and that ↵ adds a reminder, and nothing was read, asked or written', async () => {
    render(<Harness query="remind me at 5 to call Sam" />);
    await screen.findByText('Remind me: call Sam');
    expect(screen.getByText('Today, 5:00 PM · adds to Reminders')).toBeTruthy();
    expect(mockAgendaState()).toEqual({ prompts: 0, reminders: [] });
    expect(callsTo('agenda_run')).toHaveLength(0);
    expect(callsTo('agenda_peek')).toHaveLength(0);
  });

  it('When I type "remind me in 20 minutes to stretch", Then the row reads it relative to now, with the clock time', async () => {
    render(<Harness query="remind me in 20 minutes to stretch" />);
    await screen.findByText('In 20 minutes · 10:20 AM · adds to Reminders');
  });

  it('When I type "tomorrow", Then the row is tomorrow’s agenda with its date', async () => {
    render(<Harness query="tomorrow" />);
    await screen.findByText("Tomorrow's agenda");
    expect(screen.getByText('Wed 28 Oct')).toBeTruthy();
  });

  it('When I type "meeting notes", "calendar app" or "remind me", Then there is no calendar row — they are searches', async () => {
    for (const query of ['meeting notes', 'calendar app', 'remind me']) {
      const { unmount } = render(<Harness query={query} />);
      await settle();
      expect(screen.queryByRole('button')).toBeNull();
      unmount();
    }
  });
});

describe('Scenario: ↵ asks macOS once, then reads or writes what the text says', () => {
  it('Given macOS never asked, When I press ↵ on "agenda", Then it asks once and shows today’s events', async () => {
    render(<Harness query="agenda" />);
    await press(await screen.findByRole('button'));
    await screen.findByText('Standup');
    expect(screen.getByText('Today, Tue 27 Oct')).toBeTruthy();
    expect(mockAgendaState().prompts).toBe(1);
  });

  it('When I press ↵ on a reminder, Then only the field’s text and its row’s own stamp are sent — never a title or a time of the page’s', async () => {
    render(<Harness query="remind me at 5 to call Sam" />);
    await press(await screen.findByRole('button'));
    await screen.findByText(/Added to Reminders/);
    expect(Object.keys(callsTo('agenda_run')[0]!).sort()).toEqual(['hour12', 'locale', 'stamp', 'text']);
    // The stamp is the row's, handed back untouched: Rust made it and checks it (`PreviewStamp`).
    const row = (await import('../../../ipc/mockAgenda')).mockAgenda('agenda_preview', { text: 'remind me at 5 to call Sam' }, settings) as { stamp: unknown };
    expect(callsTo('agenda_run')[0]!.stamp).toEqual(row.stamp);
    expect(mockAgendaState().reminders).toEqual([{ title: 'call Sam', when: 'Today, 5:00 PM' }]);
  });

  it('When I press ⌘Z within the window, Then the reminder is taken back; after it, ⌘Z is still the card’s, says it is too late, and undoes nothing', async () => {
    clock = 1_000_000;
    render(<Harness query="remind me to call Sam" />);
    await press(await screen.findByRole('button'));
    await screen.findByText(/Added to Reminders/);
    expect(screen.getByText('undo')).toBeTruthy();
    await act(async () => {
      expect(agenda().onKeyDown(key({ key: 'z', code: 'KeyZ', metaKey: true }))).toBe(true);
    });
    await screen.findByText('Removed “call Sam” from Reminders.');
    expect(mockAgendaState().reminders).toEqual([]);

    // A second reminder, and the window let pass.
    calls.length = 0;
    notified.mockClear();
    await act(async () => agenda().run((globalThis as unknown as { __preview: NonNullable<ReturnType<typeof useAgendaPreview>> }).__preview));
    await screen.findByText(/Added to Reminders/);
    clock += 31_000;
    // Claimed, not passed on: the card is still up and still about the reminder, and an unclaimed
    // ⌘Z reaches the list's own — which puts back the last *deleted clip* (`undoDelete`) while the
    // card goes on saying "Added to Reminders". So the card says why nothing was undone.
    expect(agenda().onKeyDown(key({ key: 'z', code: 'KeyZ', metaKey: true }))).toBe(true);
    expect(callsTo('agenda_undo')).toHaveLength(0);
    expect(notified).toHaveBeenCalledWith('It is too late to undo that here — remove it in Reminders.');
    expect(mockAgendaState().reminders).toEqual([{ title: 'call Sam', when: 'No date' }]);
  });

  it('When the 30 seconds pass with the card up, Then its ⌘Z hint goes — nothing has to be pressed for it to stop promising', async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      // The surface draws the hints with the page's clock at render (`AgendaCardHints … now={Date.now()}`),
      // so only a render at the window's end can take the hint away.
      render(<SurfaceClockHarness query="remind me to call Sam" />);
      await press(await screen.findByRole('button'));
      await screen.findByText(/Added to Reminders/);
      expect(screen.getByText('undo')).toBeTruthy();
      await act(async () => {
        vi.advanceTimersByTime(31_000);
      });
      expect(screen.queryByText('undo')).toBeNull();
    } finally {
      vi.useRealTimers();
    }
  });

  it('Given I said no to macOS, When I press ↵, Then the card says how to change it, and ↵ opens System Settings there', async () => {
    answerMockAgendaPrompt('events', false);
    render(<Harness query="next meeting" />);
    await press(await screen.findByRole('button'));
    await screen.findByText(/Dibs may not use Calendars/);
    expect(screen.getByText('open System Settings')).toBeTruthy();
    await act(async () => {
      expect(agenda().onKeyDown(key({ key: 'Enter', code: 'Enter' }))).toBe(true);
    });
    expect(callsTo('open_privacy_pane')).toEqual([{ pane: 'calendars' }]);
  });

  it('When I press ↵ on "next meeting", Then the card names the next event and when it starts', async () => {
    setMockAgendaAccess('events', 'fullAccess');
    render(<Harness query="next meeting" />);
    await press(await screen.findByRole('button'));
    await screen.findByText('Standup');
    expect(screen.getByText('Next · In 1 hour · 11:00 AM')).toBeTruthy();
  });
});

describe('Scenario: one ↵ is one reminder', () => {
  const preview = () => (globalThis as unknown as { __preview: NonNullable<ReturnType<typeof useAgendaPreview>> }).__preview;

  it('When ↵ is pressed twice on a reminder, Then one is added — and once the card says it was added, another ↵ adds nothing', async () => {
    render(<Harness query="remind me at 5 to call Sam" />);
    await screen.findByRole('button');
    const row = preview();
    await act(async () => {
      agenda().run(row);
      agenda().run(row);
    });
    await screen.findByText(/Added to Reminders/);
    await act(async () => agenda().run(row));
    await settle();
    expect(mockAgendaState().reminders).toHaveLength(1);
    expect(callsTo('agenda_run')).toHaveLength(1);
  });

  it('While a reminder is still being written, ↵ on another calendar row waits — the reminder’s card, and its ⌘Z, are not replaced', async () => {
    // ↵ on a second row replaced the card of a reminder still being written: the reminder landed
    // with no card and no ⌘Z — or, the EventKit thread taken by the second row, was refused with
    // nothing on screen to say so.
    setMockAgendaAccess('events', 'fullAccess');
    let release: () => void = () => {};
    held.agendaRun = new Promise<void>((resolve) => {
      release = resolve;
    });
    const { rerender } = render(<Harness query="remind me at 5 to call Sam" />);
    await press(await screen.findByRole('button'));
    expect(screen.getByText(/Asking your calendar/)).toBeTruthy();
    rerender(<Harness query="agenda" />);
    await screen.findByText("Today's agenda");
    notified.mockClear();
    await press(screen.getByRole('button'));
    expect(callsTo('agenda_run'), 'a second row was asked while a reminder was being written').toHaveLength(1);
    expect(notified).toHaveBeenCalledTimes(1);
    expect(notified.mock.calls[0]![0]).toMatch(/Still adding/);
    await act(async () => release());
    await screen.findByText(/Added to Reminders/);
    expect(mockAgendaState().reminders).toHaveLength(1);
  });

  it('While the card is still asking, ↵ and ⌘Z are the card’s, and neither does anything twice', async () => {
    render(<Harness query="remind me at 5 to call Sam" />);
    await screen.findByRole('button');
    const row = preview();
    act(() => agenda().run(row));
    expect(screen.getByText(/Asking your calendar/)).toBeTruthy();
    expect(agenda().onKeyDown(key({ key: 'Enter', code: 'Enter' }))).toBe(true);
    expect(agenda().onKeyDown(key({ key: 'z', code: 'KeyZ', metaKey: true }))).toBe(true);
    await screen.findByText(/Added to Reminders/);
    expect(callsTo('agenda_run')).toHaveLength(1);
    expect(callsTo('agenda_undo')).toHaveLength(0);
  });

  it('When ↵ is pressed on a card that has nothing for ↵ — today’s events — Then it says what to press instead, and asks nothing again', async () => {
    // ↵ is the card's once ↵ made it, so it never reaches a row behind the card. A key the card
    // takes and does nothing with must still say so (AGENTS.md §1.1): the cursor may be on a clip
    // the user means to paste, and a silent ↵ reads as a broken panel.
    setMockAgendaAccess('events', 'fullAccess');
    render(<Harness query="agenda" />);
    await press(await screen.findByRole('button'));
    await screen.findByText('Standup');
    notified.mockClear();
    expect(agenda().onKeyDown(key({ key: 'Enter', code: 'Enter' }))).toBe(true);
    expect(notified).toHaveBeenCalledTimes(1);
    expect(notified.mock.calls[0]![0]).toMatch(/esc/);
    expect(callsTo('agenda_run')).toHaveLength(1);
  });

  it('Once the 30 seconds to undo have passed, ↵ on the "Added" card still adds nothing — and no longer promises that ⌘Z takes it back', async () => {
    // ⌘Z past the window says it is too late; a sentence that still names ⌘Z sends the user to a
    // key that will refuse them (AGENTS.md §1.1: a hint naming a chord that cannot work).
    clock = 1_000_000;
    render(<Harness query="remind me to call Sam" />);
    const button = await screen.findByRole('button');
    const row = preview();
    await press(button);
    await screen.findByText(/Added to Reminders/);
    clock += 31_000;
    notified.mockClear();
    expect(agenda().onKeyDown(key({ key: 'Enter', code: 'Enter' }))).toBe(true);
    await act(async () => agenda().run(row));
    expect(notified).toHaveBeenCalledTimes(2);
    for (const [message] of notified.mock.calls) {
      expect(message).toMatch(/already in Reminders/);
      expect(message).not.toMatch(/⌘Z/);
    }
    expect(callsTo('agenda_run')).toHaveLength(1);
    expect(mockAgendaState().reminders).toHaveLength(1);
  });
});

describe('Scenario: reading as you type, when it is switched on', () => {
  it('Given the setting is off, When I type "agenda" and wait, Then nothing is read', async () => {
    setMockAgendaAccess('events', 'fullAccess');
    render(<Harness query="agenda" />);
    await act(async () => new Promise((r) => setTimeout(r, 600)));
    expect(callsTo('agenda_peek')).toHaveLength(0);
    expect(screen.queryByText('Standup')).toBeNull();
  });

  it('Given the setting is on but macOS never asked, When I type "agenda", Then nothing is read and macOS is not asked', async () => {
    settings.asYouType = true;
    render(<Harness query="agenda" />);
    await act(async () => new Promise((r) => setTimeout(r, 600)));
    expect(screen.queryByText('Standup')).toBeNull();
    expect(mockAgendaState().prompts).toBe(0);
  });

  it('Given the setting is on and access was granted, When I type "agenda" and wait, Then today’s events show without ↵ — and a reminder is still only a row', async () => {
    settings.asYouType = true;
    setMockAgendaAccess('events', 'fullAccess');
    setMockAgendaAccess('reminders', 'fullAccess');
    const { rerender } = render(<Harness query="agenda" />);
    await screen.findByText('Standup');
    expect(screen.getByText('as you type')).toBeTruthy();
    rerender(<Harness query="remind me to call Sam" />);
    await act(async () => new Promise((r) => setTimeout(r, 600)));
    expect(mockAgendaState().reminders).toEqual([]);
    expect(callsTo('agenda_run')).toHaveLength(0);
  });
});

describe('Scenario: switched off', () => {
  it('Given Calendar & Reminders are off, When I type "agenda", Then there is no row', async () => {
    settings.enabled = false;
    render(<Harness query="agenda" />);
    await settle();
    expect(screen.queryByRole('button')).toBeNull();
    await waitFor(() => expect(callsTo('agenda_preview').length).toBeGreaterThan(0));
  });
});
