/**
 * The tour, which is a keyboard you press rather than a slideshow you click through.
 *
 * The claims worth testing are the ones a screenshot cannot show: that a chord actually
 * registers, that ⌥N registers *despite being a dead key*, that the rebindable chords
 * come from settings rather than from a hardcoded list, that finishing turns the tour
 * off, and that ⎋ is not swallowed — because swallowing it would trap the reader on the
 * page teaching them how to leave.
 */
import { act, fireEvent, render, screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { beforeEach, describe, expect, it, vi } from 'vitest';

import { TABS, TAB_LABELS } from '../clipboard/modes';
import { CHIP_LABELS } from '../clipboard/prefix';
import { formatAccelerator } from './hotkey';
import { TourPane } from './TourPane';
import schemaFixture from '../../fixtures/settings-schema.json';
import { FIRST_RUN_KEYS, firstRunDefs } from './firstRun';
import { parseSchema } from './schema';
import { resetMockSync, setMockSyncStatus } from '../../ipc/mockSync';
import { invoke } from '../../ipc/client';
import { __resetMock, __setOnDeviceState } from '../../ipc/mock';

let set: ReturnType<typeof vi.fn>;
let onDone: ReturnType<typeof vi.fn>;
let onShowPermissions: ReturnType<typeof vi.fn>;

beforeEach(() => {
  set = vi.fn();
  onDone = vi.fn();
  onShowPermissions = vi.fn();
});

function renderTour(values: Record<string, unknown> = {}) {
  // Returns the result, so a test can re-render the same instance — which is what
  // distinguishes "written once on mount" from "written on every settings change".
  return render(
    <TourPane
      values={values}
      onDone={onDone}
      onShowPermissions={onShowPermissions}
    />,
  );
}

/**
 * Press a chord on the document, the way the pane listens for it.
 *
 * `act` because a tick is a state update, and a dispatch outside it leaves React free to
 * defer the re-render past the assertion — the same helper `hub.test.tsx` uses for the
 * same reason.
 */
function press(init: KeyboardEventInit): boolean {
  const event = new KeyboardEvent('keydown', { bubbles: true, cancelable: true, ...init });
  act(() => {
    document.body.dispatchEvent(event);
  });
  return event.defaultPrevented;
}

describe('the chords', () => {
  it('are read from settings, not hardcoded', () => {
    // A tour that taught ⌥P to someone who had rebound it would be teaching them wrong,
    // which is worse than not teaching them at all.
    renderTour({ 'hotkey.pin': 'Ctrl+Shift+P', 'hotkey.surface.clipboard': 'Alt+Space' });

    // Apple's canonical modifier order, ⌃⌥⇧⌘ — the same order the panel footer prints.
    expect(screen.getByText('⌃⇧P')).toBeInTheDocument();
    expect(screen.getByText('⌥Space')).toBeInTheDocument();
  });

  it('fall back to the shipped defaults when a setting is unset or blank', () => {
    renderTour({ 'hotkey.pin': '   ', 'hotkey.surface.clipboard': '' });
    expect(screen.getByText('⌥P')).toBeInTheDocument();
    expect(screen.getByText('⌥R')).toBeInTheDocument();
    expect(screen.queryByText('⌥N')).toBeNull();
    expect(screen.getByText('⌃⌘V')).toBeInTheDocument();
  });

  it('teaches the double-tap first, and the chord as the way that always works', () => {
    renderTour();
    expect(screen.getByText(/^Tap ⌘ twice to open Dibs/)).toBeInTheDocument();
  });

  it('teaches only the chord when the double-tap is switched off', () => {
    renderTour({ 'hotkey.doubleTapCommand': false });
    expect(screen.queryByText(/Tap ⌘ twice/)).not.toBeInTheDocument();
    expect(screen.getByText(/^Open Dibs from wherever you are/)).toBeInTheDocument();
  });

  it('never asks the user to practise ⌘Q', () => {
    // Quit is not something to rehearse. A tour step that quit the app on the press it
    // invited would be the worst possible lesson.
    renderTour();
    expect(screen.queryByText('⌘Q')).not.toBeInTheDocument();
  });
});

describe('the ways in', () => {
  it('with the tabs hidden (the default), teaches one field and names each scope as its chip does', () => {
    // 0.2.0 hid the strip (`ui.showTabs` off): the tour said "Five ways in, one window" and
    // "Launcher" for a window with no tabs and a chip that says "Apps".
    renderTour();
    expect(screen.queryByText('Five ways in, one window')).not.toBeInTheDocument();
    expect(screen.getByText('One field, narrowed when you want')).toBeInTheDocument();
    TABS.forEach((tab, index) => {
      const chord = formatAccelerator(`Cmd+${index + 1}`);
      const row = screen
        .getAllByText(chord, { selector: 'kbd' })
        .map((kbd) => kbd.closest('.dibs-tour-step'))
        .find((step) => step !== null);
      expect(row, `no step teaches ${chord}`).toBeDefined();
      expect(row?.textContent).toContain(tab === 'all' ? TAB_LABELS.all : CHIP_LABELS[tab]);
    });
    expect(screen.queryByText(/Launcher\./)).not.toBeInTheDocument();
  });

  it('with the tabs shown, teaches each tab at the chord that selects it, named as its tab is', () => {
    // The steps were written for a strip that no longer exists — ⌘1 Clips, ⌘2 Apps, ⌘3 Ask —
    // while `SCOPES` made ⌘1 All, ⌘2 Clips and ⌘3 the Launcher, so the tour taught ⌘2 as
    // "launch an application" and the hub then showed clipboard history. Derived from
    // `TABS` and `TAB_LABELS`, so the lesson and the tab cannot disagree again.
    renderTour({ 'ui.showTabs': true });
    expect(screen.getByText('Five ways in, one window')).toBeInTheDocument();
    TABS.forEach((tab, index) => {
      const chord = formatAccelerator(`Cmd+${index + 1}`);
      const row = screen
        .getAllByText(chord, { selector: 'kbd' })
        .map((kbd) => kbd.closest('.dibs-tour-step'))
        .find((step) => step !== null);
      expect(row, `no step teaches ${chord}`).toBeDefined();
      expect(row?.textContent).toContain(TAB_LABELS[tab]);
    });
  });
});

describe('the Ask step', () => {
  const askRow = () => screen.getByText(/^Ask\./).closest('.dibs-tour-step');

  it('is drawn whether or not Ask AI is on, at ⌘5', () => {
    // Ask is a tab now, on screen either way, and ⌘5 always opens it — with Ask AI off it
    // opens the card that turns it on. So the step is true for every install, and it can be
    // ticked on one where Ask has never been switched on.
    for (const values of [{}, { 'ai.enabled': false }, { 'ai.enabled': true }]) {
      const { unmount } = renderTour(values);
      expect(askRow()?.querySelector('kbd')?.textContent).toBe(formatAccelerator('Cmd+5'));
      unmount();
    }
  });

  it('is ticked by ⌘5 while Ask AI is off', () => {
    renderTour({ 'ai.enabled': false });
    expect(press({ key: '5', code: 'Digit5', metaKey: true })).toBe(true);
    expect(askRow()).toHaveAttribute('data-tried', 'true');
  });
});

describe('pressing one', () => {
  it('ticks the row off', () => {
    renderTour();
    expect(screen.getByText(/0 of \d+ tried/)).toBeInTheDocument();

    expect(press({ key: '1', code: 'Digit1', metaKey: true })).toBe(true);

    expect(screen.getByText(/1 of \d+ tried/)).toBeInTheDocument();
  });

  it('registers ⌥N, which is the tilde dead key', () => {
    // The bug this guards: on a US Mac layout ⌥N opens a composition, so `isComposing`
    // is set on the keydown and a handler that bails on it never sees the chord. That is
    // exactly how the rename shortcut came to type a `˜` into the search field.
    renderTour({ 'hotkey.rename': 'Alt+N' });
    const before = screen.getByText(/0 of \d+ tried/);
    expect(before).toBeInTheDocument();

    act(() => {
      fireEvent.keyDown(document.body, {
        key: 'Dead',
        code: 'KeyN',
        altKey: true,
        isComposing: true,
      });
    });

    expect(screen.getByText(/1 of \d+ tried/)).toBeInTheDocument();
  });

  it('leaves a real composition to the input method', () => {
    // The half of the rule that must keep working: bare keys during composition are how
    // a candidate is chosen in Japanese or Chinese input.
    renderTour();
    act(() => {
      fireEvent.keyDown(document.body, { key: 'Escape', code: 'Escape', isComposing: true });
    });
    expect(screen.getByText(/0 of \d+ tried/)).toBeInTheDocument();
  });

  it('leaves the ⎋ WebKit delivers after compositionend to the input method', () => {
    // WebKit runs the input method before the DOM keydown, so the ⎋ that dismissed the
    // candidate window arrives with the composition already over — `isComposing` false,
    // and `keyCode` 229 the only sign the input method took it. Ticking ⎋ here would claim
    // the user practised a key they spent on their input method.
    renderTour();
    act(() => {
      fireEvent.keyDown(document.body, {
        key: 'Escape',
        code: 'Escape',
        isComposing: false,
        keyCode: 229,
      });
    });
    expect(screen.getByText(/0 of \d+ tried/)).toBeInTheDocument();
  });

  it('counts a chord once, however many times it is pressed', () => {
    renderTour();
    press({ key: '1', code: 'Digit1', metaKey: true });
    press({ key: '1', code: 'Digit1', metaKey: true });
    expect(screen.getByText(/1 of \d+ tried/)).toBeInTheDocument();
  });

  it('does not swallow ⎋, because ⎋ is also the way out of Settings', () => {
    // A tour that claimed the key it was teaching would trap the reader on the page
    // explaining how to leave. So ⎋ ticks its row *and* keeps travelling.
    renderTour();
    expect(press({ key: 'Escape', code: 'Escape' })).toBe(false);
    expect(screen.getByText(/1 of \d+ tried/)).toBeInTheDocument();
  });

  it('claims every other chord, so practising one does not also fire it', () => {
    renderTour();
    // ⌘2 rather than the ⌘3 this used: ⌘3 was the Ask step, which is not drawn while Ask AI
    // is off and teaches ⌘⇧A when it is on. The claim is about any chord the tour teaches.
    expect(press({ key: '2', code: 'Digit2', metaKey: true })).toBe(true);
    expect(press({ key: 'p', code: 'KeyP', altKey: true })).toBe(true);
  });
});

describe('finishing', () => {
  it('closes, and writes no setting at all', async () => {
    // The tour used to turn *itself* off, and both arrangements of that were wrong.
    //
    // Clearing `general.showTourOnLaunch` from this button left it set when the user
    // pressed ⎋ — the gesture this very pane teaches under "Getting out" — so the tour
    // reappeared on every launch forever. Clearing it on mount instead looked right and
    // was worse: Tour is the sidebar's first section, so opening Settings to *any* pane
    // mounts this component for one render, which silently disabled the tour for someone
    // who only wanted to change a preference. That is the bug the four
    // `SettingsSurface` hotkey tests caught.
    //
    // The launch flag now belongs to the launch path — `lib.rs` clears it at the moment
    // it decides to show the tour unasked — and this pane writes nothing.
    const user = userEvent.setup();
    renderTour();

    await user.click(screen.getByRole('button', { name: 'Skip the rest' }));

    expect(onDone).toHaveBeenCalled();
    expect(set).not.toHaveBeenCalled();
  });

  it('writes nothing while it is merely open, either', () => {
    // The mount-time write, asserted absent. Opening Settings must not be able to change
    // a preference nobody touched.
    renderTour();
    expect(set).not.toHaveBeenCalled();
  });

  it('says “Done” once every chord has been pressed', () => {
    renderTour();
    // Every step, in one sweep. The button label is the only signal that the list is
    // finished, so it has to change.
    const chords: KeyboardEventInit[] = [
      { key: 'v', code: 'KeyV', metaKey: true, ctrlKey: true },
      { key: '1', code: 'Digit1', metaKey: true },
      { key: '2', code: 'Digit2', metaKey: true },
      { key: '3', code: 'Digit3', metaKey: true },
      { key: '4', code: 'Digit4', metaKey: true },
      // ⌘5, Ask — a step on every install now, Ask AI on or off.
      { key: '5', code: 'Digit5', metaKey: true },
      { key: 'ArrowRight', code: 'ArrowRight' },
      { key: 'p', code: 'KeyP', altKey: true },
      { key: 'r', code: 'KeyR', altKey: true },
      { key: ' ', code: 'Space', ctrlKey: true },
      { key: 'Escape', code: 'Escape' },
    ];
    for (const chord of chords) press(chord);

    expect(screen.getByText('That is all of them.')).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Done' })).toBeInTheDocument();
  });

  it('hands the reader to Permissions, which is what actually unblocks the app', async () => {
    const user = userEvent.setup();
    renderTour();
    await user.click(screen.getByRole('button', { name: 'Check permissions' }));
    expect(onShowPermissions).toHaveBeenCalled();
  });

  it('on macOS 13 says sync needs macOS 14 and stays off, and nothing about adding a Mac', async () => {
    setMockSyncStatus({ state: 'off', devices: [], noticeKind: 'needsNewerMacos', notice: 'Sync needs macOS 14 or later.' });
    renderTour();
    // Nothing before the status is read: a guessed "ready" line flashed here (the re-check's #8).
    expect(document.querySelector('[data-tour="sync"]')).toBeNull();
    await screen.findByText('Sync needs macOS 14 or later, so it stays off on this Mac. Everything else works.');
    expect(document.querySelector('[data-tour="sync"]')).not.toHaveTextContent('Show recovery code');
    resetMockSync();
  });

  it('says sync is ready, that nothing leaves this Mac until another Mac joins, and which way the code goes', async () => {
    setMockSyncStatus({ state: 'off', devices: [], hasKey: false, noticeKind: 'ready', notice: 'Sync is ready.', publishing: { allowed: false, reason: 'oneMac', copyInFolder: false } });
    renderTour();
    // From the Mac that already syncs: "choose Show recovery code here, and type the code on the
    // other Mac" made a second synced copy when the other already synced (the final hunt's #15).
    await screen.findByText(
      'Sync is ready too. Nothing from your history leaves this Mac until it syncs with another of your Macs, or you keep a copy in the sync folder. If another of your Macs already syncs, type its recovery code under Join in Settings › Sync here; if not, choose Show recovery code here and type it on the other Mac.',
    );
    resetMockSync();
  });

  it('opened again later, says what sync is now: off, or already syncing — never "ready, nothing has left"', async () => {
    // The mock's own Mac syncs with another.
    resetMockSync();
    const { unmount } = renderTour();
    await screen.findByText('Sync is on: Settings › Sync says which of your Macs it syncs with, and how to add another.');
    expect(document.querySelector('[data-tour="sync"]')).not.toHaveTextContent('Nothing from your history leaves this Mac');
    unmount();
    setMockSyncStatus({ enabled: false, state: 'off' });
    renderTour();
    await screen.findByText(
      'Sync is off on this Mac. Settings › Sync turns it on, for the same clipboard history, pins, notes, boards and snippets on every Mac you use.',
    );
    resetMockSync();
  });

  it('says "ready" only when sync is, and otherwise why it is not running, in Rust\'s words', async () => {
    // The re-check's #8: "Sync is ready too" was said whenever this Mac was not sending.
    for (const noticeKind of ['iCloudOff', 'keychain', 'downloading', 'anotherMac', 'couldNotStart'] as const) {
      setMockSyncStatus({ state: 'off', devices: [], hasKey: false, noticeKind, notice: `the ${noticeKind} notice` });
      const { unmount } = renderTour();
      expect(document.querySelector('[data-tour="sync"]'), noticeKind).toBeNull();
      await screen.findByText(`the ${noticeKind} notice`);
      expect(document.querySelector('[data-tour="sync"]'), noticeKind).not.toHaveTextContent('Sync is ready');
      unmount();
    }
    // Not ready, not sending, and nothing to say why (a lone Mac's problem): nothing, never "ready".
    setMockSyncStatus({ state: 'problem', devices: [], problems: [{ kind: 'diskFull' }], notice: null, noticeKind: null });
    const { unmount } = renderTour();
    await act(async () => {});
    expect(document.querySelector('[data-tour="sync"]')).toBeNull();
    unmount();
    resetMockSync();
  });

  it('in safe mode says why sync is off, never that Settings › Sync turns it on', async () => {
    // Settings that could not be read keep sync off whatever its switch says (`SyncService::start_in`):
    // "Settings › Sync turns it on" would fail closed (the re-check's #22).
    const safe = 'Dibs could not read its settings, so sync waits until they are checked: nothing is read from or written to the sync folder.';
    setMockSyncStatus({ enabled: false, state: 'off', devices: [], noticeKind: 'couldNotStart', notice: safe });
    renderTour();
    await screen.findByText(safe);
    expect(document.querySelector('[data-tour="sync"]')).not.toHaveTextContent('turns it on');
    resetMockSync();
  });
});

describe('the first-run card, "Turn on what you use"', () => {
  const DEFS = parseSchema(schemaFixture);
  let onChoose: ReturnType<typeof vi.fn>;

  function renderWithCard(values: Record<string, unknown> = {}, errors: Record<string, string> = {}) {
    onChoose = vi.fn();
    return render(
      <TourPane
        values={values}
        onDone={onDone}
        onShowPermissions={onShowPermissions}
        choices={{ defs: DEFS, values, errors, onChoose }}
      />,
    );
  }

  const card = () => screen.getByRole('region', { name: 'Turn on what you use' });

  // Catches the card drawn after the chords (below the fold of a long page), a choice missing,
  // or a switch drawn without what it does — the card is where a first run decides.
  it('the card comes first and names the five things', () => {
    renderWithCard();
    const firstGroup = screen.getByRole('heading', { name: 'Getting in' });
    expect(card().compareDocumentPosition(firstGroup) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(within(card()).getByText('Clipboard history')).toBeInTheDocument();
    expect(within(card()).getByText(/^Always on\. Everything you copy, kept/)).toBeInTheDocument();
    // The owner's caveat (2026-11-05): a password manager's copies are refused as shipped, so neither
    // the line nor the lede says everything is kept.
    expect(within(card()).getByText(/except a password manager's \(Settings › Privacy › Never capture from password managers\)/)).toBeInTheDocument();
    expect(within(card()).queryByText(/keeps everything you copy/)).toBeNull();
    const defs = firstRunDefs(DEFS);
    expect(defs).toHaveLength(FIRST_RUN_KEYS.length);
    expect(within(card()).getAllByRole('switch')).toHaveLength(defs.length);
    for (const def of defs) {
      expect(within(card()).getByRole('switch', { name: def.label })).toBeInTheDocument();
      // Shown outright, not behind an ⓘ: a first run is choosing, and the tooltip is what off means.
      if (def.tooltip !== null) expect(within(card()).getByText(def.tooltip)).toBeInTheDocument();
    }
  });

  // Review focus 1: ⎋ or "Skip the rest" without touching the card writes nothing, so every
  // feature is as shipped; and a re-render with new values (Settings re-reading) writes nothing.
  it('the tour writes nothing until a switch is pressed', async () => {
    const user = userEvent.setup();
    const { rerender } = renderWithCard();
    press({ key: 'Escape', code: 'Escape' });
    await user.click(screen.getByRole('button', { name: 'Skip the rest' }));
    const values = { 'launcher.enabled': false };
    rerender(
      <TourPane values={values} onDone={onDone} onShowPermissions={onShowPermissions} choices={{ defs: DEFS, values, errors: {}, onChoose }} />,
    );
    expect(onChoose).not.toHaveBeenCalled();
    expect(onDone).toHaveBeenCalled();
  });

  // Catches a press that writes more than its own key — the Tour's own flag above all.
  it('pressing a switch writes that key and no other', async () => {
    const user = userEvent.setup();
    renderWithCard();
    const files = DEFS.find((d) => d.key === 'files.enabled')!;
    await user.click(within(card()).getByRole('switch', { name: files.label }));
    expect(onChoose).toHaveBeenCalledTimes(1);
    expect(onChoose).toHaveBeenCalledWith('files.enabled', false);
  });

  // Review focus 2: the Tour opened weeks later from Settings shows what is set now, not what
  // shipped — someone who turned the launcher off sees it off, and Ask on if they turned it on.
  it('the card shows the values as they are, not as shipped', () => {
    renderWithCard({ 'launcher.enabled': false, 'ai.enabled': true });
    const label = (key: string) => DEFS.find((d) => d.key === key)!.label;
    expect(within(card()).getByRole('switch', { name: label('launcher.enabled') })).toHaveAttribute('aria-checked', 'false');
    expect(within(card()).getByRole('switch', { name: label('ai.enabled') })).toHaveAttribute('aria-checked', 'true');
    expect(within(card()).getByRole('switch', { name: label('files.enabled') })).toHaveAttribute('aria-checked', 'true');
  });

  // Catches a refusal that reaches only the log: the backend's word is said on the row it is about.
  it('a refused write is said on its row', () => {
    renderWithCard({}, { 'ai.enabled': 'The settings file could not be written.' });
    expect(within(card()).getByText('The settings file could not be written.')).toBeInTheDocument();
  });

  // Catches the card adding a keydown handler that eats the chords the Tour exists to teach.
  it('the chords still tick with the card on screen', () => {
    renderWithCard();
    expect(press({ key: '1', code: 'Digit1', metaKey: true })).toBe(true);
    expect(screen.getByText(/1 of \d+ tried/)).toBeInTheDocument();
  });

  // Review I1: the panel under Ask AI must follow the switch. On a Mac where Apple's model answers,
  // Ask turned itself on and the panel says "Ask is on, answered on this Mac"; pressing the switch
  // off must not leave that sentence under a switch that reads off. The write goes through the
  // harness as Settings' does (`set_setting`, then `settings:changed`, as Rust emits).
  it('the on-device line under Ask AI follows the switch when it is pressed', async () => {
    __resetMock();
    __setOnDeviceState('available');
    const user = userEvent.setup();
    const values: Record<string, unknown> = { 'ai.enabled': true, 'ai.defaultProvider': 'apple' };
    const choose = (key: string, on: boolean) => void invoke('set_setting', { key, value: on });
    render(
      <TourPane values={values} onDone={onDone} onShowPermissions={onShowPermissions} choices={{ defs: DEFS, values, errors: {}, onChoose: choose }} />,
    );
    expect(await within(card()).findByText('Ask is on, answered on this Mac')).toBeInTheDocument();
    const ask = DEFS.find((d) => d.key === 'ai.enabled')!;
    await user.click(within(card()).getByRole('switch', { name: ask.label }));
    // Rust's title for the model ready with Ask off (`on_device::status`), which the harness now says too.
    expect(await within(card()).findByText('Ask is off')).toBeInTheDocument();
    expect(within(card()).queryByText('Ask is on, answered on this Mac')).toBeNull();
    __resetMock();
  });

  // The orchestrator's ruling (int-note-5): the card names what Dibs keeps and where, so under
  // its Ask switch it names the conversations Ask keeps by default — and drops the line once the
  // setting is off, rather than claim a keeping that no longer happens.
  it('under Ask AI, the card says Ask keeps its conversations, until that is turned off', () => {
    const keep = DEFS.find((d) => d.key === 'ai.keepConversationHistory')!;
    const kept = new RegExp(`kept on this Mac, never synced.*Settings › ${keep.section} › ${keep.label}`);
    const { unmount } = renderWithCard();
    const line = within(card()).getByText(kept);
    const ask = within(card()).getByRole('switch', { name: DEFS.find((d) => d.key === 'ai.enabled')!.label });
    const next = within(card()).getByRole('switch', { name: DEFS.find((d) => d.key === 'files.enabled')!.label });
    // Under the Ask switch, before the next one.
    expect(ask.compareDocumentPosition(line) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(line.compareDocumentPosition(next) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    unmount();
    renderWithCard({ 'ai.keepConversationHistory': false });
    expect(within(card()).queryByText(kept)).toBeNull();
  });
});
