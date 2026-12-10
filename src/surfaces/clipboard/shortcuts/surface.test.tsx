/**
 * Shortcuts and the calendar in the assembled window — what only the whole surface can show: that
 * the rows land in All where `placeMiniApps` says, that the `@shortcuts` and `@calendar` chips are
 * real scopes, that ↵ on each row does its own thing and the cards hold the keys, and that the
 * footer names what ↵ will do.
 *
 * Over `testing.ts`, which is inert for both unless a test fills `fake.miniApps`: what Rust decides
 * is its own tests'; the hooks' behaviour over the harness's backends is `shortcuts.bdd.test.tsx`
 * and `agenda.bdd.test.tsx`.
 */
import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type { UserEvent } from '@testing-library/user-event';
import { beforeEach, describe, expect, it } from 'vitest';

vi.mock('../../../ipc/client', () => import('../testing'));

import { ClipboardSurface } from '../ClipboardSurface';
import { callsTo, defaultFakeSettings, emitMock, fake, holdCommand, makeClip, resetFake } from '../testing';

const TRANSLATE = { id: '6BD27B46-3F85-4A42-B8B1-04781446C6A7', name: 'Translate', input: null };
const REMIND_ROW = {
  query: 'remind me at 5 to call Sam',
  kind: 'remind',
  title: 'Remind me: call Sam',
  when: 'Today, 5:00 PM',
  entity: 'reminders',
  writes: true,
  stamp: { asOf: '2026-10-27T06:00:00Z', check: 'fake' },
} as const;

beforeEach(() => {
  resetFake();
  fake.settings = defaultFakeSettings();
});

async function renderHub(): Promise<UserEvent> {
  const user = userEvent.setup();
  render(<ClipboardSurface />);
  await waitFor(() => expect(callsTo('list_clips').length).toBeGreaterThan(0));
  return user;
}

function searchField(): HTMLInputElement {
  return screen.getByLabelText('Search everything') as HTMLInputElement;
}

function selectedRow(): HTMLElement {
  const found = screen.queryAllByRole('option').find((row) => row.getAttribute('aria-selected') === 'true');
  if (!found) throw new Error('no row is selected');
  return found;
}

describe('Shortcuts in the window', () => {
  it('a name’s start is a Shortcuts row in All, and ↵ runs it and its output lands in the card, which ↵ pastes by run id', async () => {
    fake.miniApps.shortcuts = [TRANSLATE];
    fake.miniApps.output = 'bonjour';
    const user = await renderHub();
    await user.type(searchField(), 'trans');
    const group = await screen.findByRole('group', { name: 'Shortcuts' });
    expect(within(group).getByRole('option')).toHaveTextContent('Translate');
    // Asked by its status once on mount — never by a keystroke.
    expect(callsTo('shortcuts_status')).toHaveLength(1);
    await waitFor(() => expect(selectedRow().getAttribute('data-type')).toBe('shortcut'));
    expect(screen.getByText('run')).toBeInTheDocument();
    await user.keyboard('{Enter}');
    expect(callsTo('shortcuts_run').at(-1)!.args).toMatchObject({ request: { shortcutId: TRANSLATE.id, input: { kind: 'none' } } });
    const card = await screen.findByRole('region', { name: 'Shortcut: Translate' });
    await within(card).findByText('bonjour');
    await user.keyboard('{Enter}');
    await waitFor(() => expect(fake.miniApps.pasted).toEqual([{ cmd: 'shortcuts_paste', runId: 'fake-shortcut-run-1' }]));
  });

  it('typing again takes the card away, as it does the answer card', async () => {
    fake.miniApps.shortcuts = [TRANSLATE];
    fake.miniApps.output = 'bonjour';
    const user = await renderHub();
    await user.type(searchField(), 'trans');
    await screen.findByRole('group', { name: 'Shortcuts' });
    await waitFor(() => expect(selectedRow().getAttribute('data-type')).toBe('shortcut'));
    await user.keyboard('{Enter}');
    await screen.findByRole('region', { name: 'Shortcut: Translate' });
    await user.type(searchField(), 'l');
    await waitFor(() => expect(screen.queryByRole('region', { name: 'Shortcut: Translate' })).toBeNull());
  });

  it('a running shortcut’s card stays, with its Stop, when the text changes or the panel hides — and ⌘. stops it', async () => {
    // A shortcut can wait on its own question for as long as the user takes. Dropping its card
    // left a run with no deadline and nothing on screen to stop it; four of those and no shortcut
    // could run until Dibs quit.
    fake.miniApps.shortcuts = [TRANSLATE];
    fake.miniApps.hold = true;
    const user = await renderHub();
    await user.type(searchField(), 'trans');
    await waitFor(() => expect(selectedRow().getAttribute('data-type')).toBe('shortcut'));
    await user.keyboard('{Enter}');
    await screen.findByRole('region', { name: 'Shortcut: Translate' });
    await user.type(searchField(), 'l');
    await act(() => new Promise((r) => setTimeout(r, 120)));
    expect(screen.getByRole('region', { name: 'Shortcut: Translate' })).toBeInTheDocument();
    act(() => emitMock('surface:hidden', { surface: 'clipboard' }));
    act(() => emitMock('surface:shown', { surface: 'clipboard' }));
    await act(() => new Promise((r) => setTimeout(r, 120)));
    expect(screen.getByRole('region', { name: 'Shortcut: Translate' })).toBeInTheDocument();
    expect(callsTo('shortcuts_cancel')).toHaveLength(0);
    await user.keyboard('{Meta>}.{/Meta}');
    await waitFor(() => expect(callsTo('shortcuts_cancel')).toHaveLength(1));
    // Once it has ended, the card goes the way any card does.
    const card = await screen.findByRole('region', { name: 'Shortcut: Translate' });
    await within(card).findByText(/Stopped/);
    await user.type(searchField(), 'a');
    await waitFor(() => expect(screen.queryByRole('region', { name: 'Shortcut: Translate' })).toBeNull());
  });

  it('while a shortcut runs, ↵ and ⎋ keep their meaning — ⌘. is its stop, and the card says so', async () => {
    // ↵ said "Still running" and ⎋ stopped the run, for as long as it ran — and a run has no
    // deadline. So neither is the card's while it runs; ⌘., the Mac's own cancel key, is.
    fake.miniApps.shortcuts = [TRANSLATE];
    fake.miniApps.hold = true;
    fake.clips = [makeClip({ id: 'c-transfer', previewText: 'transfer notes' })];
    const user = await renderHub();
    await user.type(searchField(), 'trans');
    const group = await screen.findByRole('group', { name: 'Shortcuts' });
    await user.click(within(group).getByRole('option'));
    const card = await screen.findByRole('region', { name: 'Shortcut: Translate' });
    expect(within(card).getByText('⌘.')).toBeInTheDocument();
    // The text moves on to a clip: ↵ pastes it, as with no card up.
    await user.type(searchField(), 'f');
    await waitFor(() => expect(selectedRow().getAttribute('data-type')).toBe('clip'));
    await user.keyboard('{Enter}');
    await waitFor(() => expect(callsTo('paste_clip')).toHaveLength(1));
    // ⎋ takes the text away, as ⎋ does; the run goes on.
    await user.keyboard('{Escape}');
    await waitFor(() => expect(searchField().value).toBe(''));
    expect(callsTo('shortcuts_cancel')).toHaveLength(0);
    expect(screen.getByRole('region', { name: 'Shortcut: Translate' })).toBeInTheDocument();
    await user.keyboard('{Meta>}.{/Meta}');
    await waitFor(() => expect(callsTo('shortcuts_cancel')).toHaveLength(1));
    await within(await screen.findByRole('region', { name: 'Shortcut: Translate' })).findByText(/Stopped/);
    expect(callsTo('shortcuts_run')).toHaveLength(1);
  });

  it('with no run on a card, ⌘. stops the shortcuts running on clips, and says which — or that nothing is running', async () => {
    fake.miniApps.verbsRunning = ['Translate'];
    const user = await renderHub();
    await user.keyboard('{Meta>}.{/Meta}');
    await waitFor(() => expect(callsTo('shortcuts_stop_verbs')).toHaveLength(1));
    await screen.findByText(/Stopped “Translate”/);
    await user.keyboard('{Meta>}.{/Meta}');
    await screen.findByText('No shortcut is running.');
  });

  it('⌘V on a Dvorak keyboard — whose V is on the key a US full stop is — stays the field’s paste; Dvorak’s own ⌘. stops', async () => {
    // ⌘. was matched by its key's code alone. On Dvorak that key types "v", so the field's ⌘V was
    // taken by the panel, cancelled before WebKit could paste, and answered "No shortcut is running."
    fake.miniApps.verbsRunning = ['Translate'];
    await renderHub();
    const notCancelled = fireEvent.keyDown(searchField(), { key: 'v', code: 'Period', metaKey: true });
    expect(notCancelled, 'the panel cancelled ⌘V').toBe(true);
    expect(callsTo('shortcuts_stop_verbs')).toHaveLength(0);
    // Dvorak's full stop is on the key a US E is: ⌘ with it is the cancel key.
    fireEvent.keyDown(searchField(), { key: '.', code: 'KeyE', metaKey: true });
    await waitFor(() => expect(callsTo('shortcuts_stop_verbs')).toHaveLength(1));
  });

  /** A shortcut run, left running across a hide, that ends while the panel is away. */
  async function endedAcrossAReopen(clips = [makeClip({ id: 'c-hello', previewText: 'hello world' })]): Promise<UserEvent> {
    fake.miniApps.shortcuts = [TRANSLATE];
    fake.miniApps.output = 'bonjour';
    fake.miniApps.hold = true;
    fake.clips = clips;
    const user = await renderHub();
    await user.type(searchField(), 'trans');
    await waitFor(() => expect(selectedRow().getAttribute('data-type')).toBe('shortcut'));
    await user.keyboard('{Enter}');
    await screen.findByRole('region', { name: 'Shortcut: Translate' });
    act(() => emitMock('surface:hidden', { surface: 'clipboard' }));
    act(() => fake.miniApps.finishAll());
    act(() => emitMock('surface:shown', { surface: 'clipboard' }));
    await within(await screen.findByRole('region', { name: 'Shortcut: Translate' })).findByText('bonjour');
    await waitFor(() => expect(selectedRow().getAttribute('data-type')).toBe('clip'));
    return user;
  }

  it('after a reopen the finished card is still there, and ↵ pastes the top clip, as on every fresh open', async () => {
    const user = await endedAcrossAReopen();
    await user.keyboard('{Enter}');
    await waitFor(() => expect(callsTo('paste_clip')).toHaveLength(1));
    expect(fake.miniApps.pasted, 'the fresh open pasted the shortcut’s output, not the top clip').toEqual([]);
  });

  it('after a reopen, ↑ from the top row selects the finished card, and its ↵ pastes what the shortcut gave back', async () => {
    const user = await endedAcrossAReopen();
    await user.keyboard('{ArrowUp}');
    const card = screen.getByRole('region', { name: 'Shortcut: Translate' });
    await waitFor(() => expect(card.getAttribute('data-selected')).toBe('true'));
    await user.keyboard('{Enter}');
    await waitFor(() => expect(fake.miniApps.pasted).toEqual([{ cmd: 'shortcuts_paste', runId: 'fake-shortcut-run-1' }]));
    expect(callsTo('paste_clip')).toHaveLength(0);
  });

  it('a card chosen with ↑ is the one thing drawn as chosen — the top row is not, while ↵ is the card’s', async () => {
    // The list went on drawing its top row as chosen beside the chosen card, and ↵ pasted the
    // card's output: two things drawn as chosen, and ↵ acting on the one the user may not mean.
    const user = await endedAcrossAReopen();
    await user.keyboard('{ArrowUp}');
    const card = screen.getByRole('region', { name: 'Shortcut: Translate' });
    await waitFor(() => expect(card.getAttribute('data-selected')).toBe('true'));
    const chosen = screen.queryAllByRole('option').filter((row) => row.getAttribute('aria-selected') === 'true');
    expect(chosen.map((row) => row.textContent), 'a row is drawn as chosen beside the card').toEqual([]);
    // ↓ gives the cursor back to the top row, drawn again.
    await user.keyboard('{ArrowDown}');
    await waitFor(() => expect(selectedRow().getAttribute('data-type')).toBe('clip'));
  });

  it('a selected card gives ↵ back once the list’s cursor moves — ⇟ there, and ↵ pastes the row it moved to', async () => {
    // Chosen with ↑, the card kept ↵ however the list's cursor moved after: ⇟ put the cursor on a
    // clip, drawn as chosen, and ↵ pasted the shortcut's output instead.
    const user = await endedAcrossAReopen([
      makeClip({ id: 'c-hello', previewText: 'hello world' }),
      makeClip({ id: 'c-later', previewText: 'later notes' }),
    ]);
    await user.keyboard('{ArrowUp}');
    const card = screen.getByRole('region', { name: 'Shortcut: Translate' });
    await waitFor(() => expect(card.getAttribute('data-selected')).toBe('true'));
    await user.keyboard('{PageDown}');
    await waitFor(() => expect(selectedRow()).toHaveTextContent('later notes'));
    await waitFor(() => expect(card.getAttribute('data-selected')).toBeNull());
    await user.keyboard('{Enter}');
    await waitFor(() => expect(callsTo('paste_clip')).toHaveLength(1));
    expect(callsTo('paste_clip')[0]!.args).toMatchObject({ id: 'c-later' });
    expect(fake.miniApps.pasted, 'the shortcut’s output was pasted with the cursor on a clip').toEqual([]);
  });

  it('a double-click on a shortcut row runs it once', async () => {
    fake.miniApps.shortcuts = [TRANSLATE];
    fake.miniApps.hold = true;
    const user = await renderHub();
    await user.type(searchField(), 'trans');
    const group = await screen.findByRole('group', { name: 'Shortcuts' });
    await user.dblClick(within(group).getByRole('option'));
    await act(() => new Promise((r) => setTimeout(r, 50)));
    expect(callsTo('shortcuts_run')).toHaveLength(1);
  });

  it('a double-click as WebKit sends it — the second click on whatever slid under it — activates nothing more', async () => {
    fake.miniApps.shortcuts = [TRANSLATE];
    fake.miniApps.hold = true;
    fake.clips = [makeClip({ id: 'c-trans', previewText: 'transfer notes' })];
    const user = await renderHub();
    await user.type(searchField(), 'trans');
    const group = await screen.findByRole('group', { name: 'Shortcuts' });
    const row = within(group).getByRole('option');
    fireEvent.mouseDown(row, { detail: 1 });
    fireEvent.click(row, { detail: 1 });
    await screen.findByRole('region', { name: 'Shortcut: Translate' });
    // The card moved the list; the second click of the same double-click lands on a clip.
    const clip = screen.getAllByRole('option').find((o) => o.getAttribute('data-type') === 'clip')!;
    fireEvent.mouseDown(clip, { detail: 2 });
    fireEvent.click(clip, { detail: 2 });
    fireEvent.doubleClick(clip, { detail: 2 });
    await act(() => new Promise((r) => setTimeout(r, 50)));
    expect(callsTo('shortcuts_run')).toHaveLength(1);
    expect(callsTo('paste_clip')).toHaveLength(0);
  });

  it('`@shortcuts` and a space make its chip, which lists the library before anything is typed', async () => {
    fake.miniApps.shortcuts = [TRANSLATE, { id: 'BEF2B5E2-B6A2-4A97-8E08-5ECAA8726E94', name: 'Take a Break', input: null }];
    const user = await renderHub();
    await user.type(searchField(), '@shortcuts ');
    await waitFor(() => expect(screen.getAllByRole('option').map((o) => o.textContent)).toEqual(expect.arrayContaining([expect.stringContaining('Translate'), expect.stringContaining('Take a Break')])));
    expect(callsTo('shortcuts_search').at(-1)!.args).toMatchObject({ query: '', scoped: true });
  });

  it('with Shortcuts switched off, `@shortcuts` says they are off — never that the library is empty', async () => {
    // §1.1: the chip is still offered, so what it shows has to be the truth about why it is empty.
    fake.miniApps.shortcuts = [TRANSLATE];
    fake.settings = { ...defaultFakeSettings(), 'shortcuts.enabled': false };
    const user = await renderHub();
    await user.type(searchField(), '@shortcuts ');
    await screen.findByText(/Shortcuts are switched off in Settings › Shortcuts/);
    expect(screen.queryByText(/Nothing in Shortcuts/)).toBeNull();
  });

  it('when the listing failed and nothing was ever listed, `@shortcuts` says why, in the tool’s words', async () => {
    // As Rust says it after a first listing that failed: never listed, and why (`Catalog::status`).
    fake.miniApps.status = { unlisted: true, error: 'Shortcuts did not list your shortcuts within 10 seconds.' };
    const user = await renderHub();
    await user.type(searchField(), '@shortcuts ');
    await screen.findByText(/Shortcuts did not list your shortcuts within 10 seconds\./);
    expect(screen.queryByText(/Nothing in Shortcuts/)).toBeNull();
  });

  it('while the first listing is still running, `@shortcuts` says so rather than that there are none', async () => {
    fake.miniApps.status = { unlisted: true, refreshing: true };
    const user = await renderHub();
    await user.type(searchField(), '@shortcuts ');
    await screen.findByText(/Listing your shortcuts/);
    expect(screen.queryByText(/Nothing in Shortcuts/)).toBeNull();
  });

  it('with Shortcuts switched off, a name’s start is no row', async () => {
    fake.miniApps.shortcuts = [TRANSLATE];
    fake.settings = { ...defaultFakeSettings(), 'shortcuts.enabled': false };
    const user = await renderHub();
    await user.type(searchField(), 'trans');
    await act(() => new Promise((r) => setTimeout(r, 150)));
    expect(screen.queryByRole('group', { name: 'Shortcuts' })).toBeNull();
    expect(callsTo('shortcuts_search')).toHaveLength(0);
  });
});

describe('the calendar in the window', () => {
  it('"agenda" is a Calendar row first in All, the footer says ↵ reads, and ↵ sends the text and shows the day', async () => {
    fake.miniApps.agenda = { query: 'agenda', kind: 'day', title: "Today's agenda", when: 'Tue 27 Oct', entity: 'events', writes: false, stamp: { asOf: '2026-10-27T06:00:00Z', check: 'fake' } };
    fake.miniApps.answer = {
      type: 'day',
      query: 'agenda',
      title: 'Today, Tue 27 Oct',
      events: [{ title: 'Standup', time: '11:00 AM – 11:15 AM', calendar: 'Work', location: null, now: false }],
      more: 0,
    };
    const user = await renderHub();
    await user.type(searchField(), 'agenda');
    const group = await screen.findByRole('group', { name: 'Calendar' });
    expect(within(group).getByRole('option')).toHaveTextContent("Today's agenda");
    await waitFor(() => expect(selectedRow().getAttribute('data-type')).toBe('agenda'));
    expect(screen.getByText('read')).toBeInTheDocument();
    await user.keyboard('{Enter}');
    // The text, and the row's own stamp handed back untouched — so Rust reads it as the row did.
    expect(Object.keys(callsTo('agenda_run').at(-1)!.args).sort()).toEqual(['hour12', 'locale', 'stamp', 'text']);
    expect(callsTo('agenda_run').at(-1)!.args.stamp).toEqual({ asOf: '2026-10-27T06:00:00Z', check: 'fake' });
    const card = await screen.findByRole('region', { name: 'Calendar' });
    await within(card).findByText('Standup');
  });

  it('a second ↵ on the "Added" card writes nothing more: the card has the key', async () => {
    fake.miniApps.agenda = REMIND_ROW;
    fake.miniApps.answer = { type: 'added', query: REMIND_ROW.query, title: 'call Sam', when: 'Today, 5:00 PM', undoToken: 'tok-1', undoSeconds: 30 };
    const user = await renderHub();
    await user.type(searchField(), REMIND_ROW.query);
    await waitFor(() => expect(selectedRow().getAttribute('data-type')).toBe('agenda'));
    await user.keyboard('{Enter}');
    const card = await screen.findByRole('region', { name: 'Calendar' });
    await within(card).findByText(/Added to Reminders/);
    await user.keyboard('{Enter}');
    await act(() => new Promise((r) => setTimeout(r, 50)));
    expect(callsTo('agenda_run')).toHaveLength(1);
  });

  it('↵ and ⌘Z while the card is still asking are the card’s — no second reminder, no clip put back', async () => {
    fake.miniApps.agenda = REMIND_ROW;
    fake.miniApps.answer = { type: 'added', query: REMIND_ROW.query, title: 'call Sam', when: 'Today, 5:00 PM', undoToken: 'tok-1', undoSeconds: 30 };
    const release = holdCommand('agenda_run');
    const user = await renderHub();
    await user.type(searchField(), REMIND_ROW.query);
    await waitFor(() => expect(selectedRow().getAttribute('data-type')).toBe('agenda'));
    await user.keyboard('{Enter}');
    await screen.findByRole('region', { name: 'Calendar' });
    await user.keyboard('{Enter}');
    await user.keyboard('{Meta>}z{/Meta}');
    release();
    await act(() => new Promise((r) => setTimeout(r, 50)));
    expect(callsTo('agenda_run')).toHaveLength(1);
    expect(callsTo('agenda_undo')).toHaveLength(0);
    expect(callsTo('undo_delete')).toHaveLength(0);
  });

  it('a reminder still being written survives typing, and lands as "Added" with its ⌘Z', async () => {
    // Typing while it said "Asking…" dropped the card: the reminder was written with no card and
    // no ⌘Z, and the same text ↵'d again wrote it twice.
    fake.miniApps.agenda = REMIND_ROW;
    fake.miniApps.answer = { type: 'added', query: REMIND_ROW.query, title: 'call Sam', when: 'Today, 5:00 PM', undoToken: 'tok-1', undoSeconds: 30 };
    const release = holdCommand('agenda_run');
    const user = await renderHub();
    await user.type(searchField(), REMIND_ROW.query);
    await waitFor(() => expect(selectedRow().getAttribute('data-type')).toBe('agenda'));
    await user.keyboard('{Enter}');
    await screen.findByRole('region', { name: 'Calendar' });
    await user.type(searchField(), ' x');
    await act(() => new Promise((r) => setTimeout(r, 120)));
    expect(screen.getByRole('region', { name: 'Calendar' }), 'the card of a write in flight went with a keystroke').toBeInTheDocument();
    release();
    const card = await screen.findByRole('region', { name: 'Calendar' });
    await within(card).findByText(/Added to Reminders/);
    await user.keyboard('{Meta>}z{/Meta}');
    await waitFor(() => expect(callsTo('agenda_undo')).toHaveLength(1));
  });

  it('a reminder answered "needs access" across a hide leaves ↵ to the list, as the footer says', async () => {
    // A card kept through a hide is detached: ↵ is the list's, and the footer shows the list's ↵.
    // But a needs-access answer took ↵ for System Settings before the card looked at that — so on
    // the fresh open ↵ opened System Settings instead of pasting the top clip.
    fake.clips = [makeClip({ id: 'c-move', previewText: 'the move on Friday' })];
    fake.miniApps.agenda = REMIND_ROW;
    fake.miniApps.answer = {
      type: 'needsAccess',
      query: REMIND_ROW.query,
      entity: 'reminders',
      denied: true,
      restricted: false,
      message: 'Dibs may not use Reminders.',
    };
    const release = holdCommand('agenda_run');
    const user = await renderHub();
    await user.type(searchField(), REMIND_ROW.query);
    await waitFor(() => expect(selectedRow().getAttribute('data-type')).toBe('agenda'));
    await user.keyboard('{Enter}');
    await screen.findByRole('region', { name: 'Calendar' });
    act(() => emitMock('surface:hidden', { surface: 'clipboard' }));
    act(() => emitMock('surface:shown', { surface: 'clipboard' }));
    release();
    await within(await screen.findByRole('region', { name: 'Calendar' })).findByText('Dibs may not use Reminders.');
    await waitFor(() => expect(selectedRow().getAttribute('data-type')).toBe('clip'));
    await user.keyboard('{Enter}');
    await waitFor(() => expect(callsTo('paste_clip')).toHaveLength(1));
    expect(callsTo('open_privacy_pane'), '↵ on a fresh open went to System Settings').toHaveLength(0);
  });

  it('while its undo window is open, ↵ on the same text adds no second reminder — even once its card is gone — and brings the card back', async () => {
    fake.miniApps.agenda = REMIND_ROW;
    fake.miniApps.answer = { type: 'added', query: REMIND_ROW.query, title: 'call Sam', when: 'Today, 5:00 PM', undoToken: 'tok-1', undoSeconds: 30 };
    const user = await renderHub();
    await user.type(searchField(), REMIND_ROW.query);
    await waitFor(() => expect(selectedRow().getAttribute('data-type')).toBe('agenda'));
    await user.keyboard('{Enter}');
    await within(await screen.findByRole('region', { name: 'Calendar' })).findByText(/Added to Reminders/);
    // The text changes and comes back: the card went with the change.
    await user.type(searchField(), 'x');
    await waitFor(() => expect(screen.queryByRole('region', { name: 'Calendar' })).toBeNull());
    await user.keyboard('{Backspace}');
    await waitFor(() => expect(selectedRow().getAttribute('data-type')).toBe('agenda'));
    await user.keyboard('{Enter}');
    await within(await screen.findByRole('region', { name: 'Calendar' })).findByText(/Added to Reminders/);
    expect(callsTo('agenda_run'), 'the same text ↵\'d again wrote a second reminder').toHaveLength(1);
  });

  it('a bare "tomorrow" that a clip matches pastes the clip on ↵ — the calendar row sits above it without the cursor', async () => {
    // "See you tomorrow" was copied; typing `tomorrow` and ↵ is a paste, and must never be the
    // calendar's first-time permission prompt instead.
    fake.clips = [makeClip({ id: 'c-tomorrow', previewText: 'See you tomorrow' })];
    fake.miniApps.agenda = { query: 'tomorrow', kind: 'day', title: "Tomorrow's agenda", when: 'Wed 28 Oct', entity: 'events', writes: false, stamp: { asOf: '2026-10-27T06:00:00Z', check: 'fake' } };
    fake.miniApps.answer = { type: 'day', query: 'tomorrow', title: 'Tomorrow, Wed 28 Oct', events: [], more: 0 };
    const user = await renderHub();
    await user.type(searchField(), 'tomorrow');
    await screen.findByRole('group', { name: 'Calendar' });
    await waitFor(() => expect(selectedRow().getAttribute('data-type')).toBe('clip'));
    await user.keyboard('{Enter}');
    await waitFor(() => expect(callsTo('paste_clip')).toHaveLength(1));
    expect(callsTo('agenda_run')).toHaveLength(0);
  });

  it('a calendar command a clip also matches still takes the cursor: "remind me …", "what’s on …", "next meeting"', async () => {
    fake.clips = [makeClip({ id: 'c-remind', previewText: 'remind me at 5 to call Sam' })];
    fake.miniApps.agenda = REMIND_ROW;
    const user = await renderHub();
    await user.type(searchField(), REMIND_ROW.query);
    await screen.findByRole('group', { name: 'Reminders' });
    await waitFor(() => expect(selectedRow().getAttribute('data-type')).toBe('agenda'));
  });

  it('with Calendar & Reminders switched off, `@calendar` says they are off — never that the calendar is empty', async () => {
    fake.settings = { ...defaultFakeSettings(), 'agenda.enabled': false };
    const user = await renderHub();
    await user.type(searchField(), '@calendar ');
    await screen.findByText(/Calendar & Reminders are switched off in Settings › Calendar & Reminders/);
    expect(screen.queryByText(/Nothing in Calendar/)).toBeNull();
  });

  it('a reminder row says ↵ adds one, and the moment it read', async () => {
    fake.miniApps.agenda = {
      query: 'remind me at 5 to call Sam',
      kind: 'remind',
      title: 'Remind me: call Sam',
      when: 'Today, 5:00 PM',
      entity: 'reminders',
      writes: true,
      stamp: { asOf: '2026-10-27T06:00:00Z', check: 'fake' },
    };
    const user = await renderHub();
    await user.type(searchField(), 'remind me at 5 to call Sam');
    const group = await screen.findByRole('group', { name: 'Reminders' });
    expect(within(group).getByRole('option')).toHaveTextContent('Today, 5:00 PM · adds to Reminders');
    await waitFor(() => expect(selectedRow().getAttribute('data-type')).toBe('agenda'));
    expect(screen.getByText('add reminder')).toBeInTheDocument();
    expect(callsTo('agenda_run')).toHaveLength(0);
  });
});
