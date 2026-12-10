/**
 * ↵ acts on the list the typed text settles to — never on a command a System Settings reply still
 * on its way would have put below a pane (re-check UI #2), and never twice (#11).
 *
 * The race, as the re-check measured it: `displa` shows Displays first; `y` and ↵ inside the
 * debounce and the IPC drop the pane rows for a moment while the launcher keeps its commands, so
 * the cursor sat on Sleep Displays and ↵ blanked the screens. These tests hold the pane search
 * on the test's word (`holdCommand`), so the window is not a timing accident: ↵ lands inside it
 * every run, and the cursor is never waited for after the last key.
 */
import { act, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type { UserEvent } from '@testing-library/user-event';
import { beforeEach, describe, expect, it } from 'vitest';

vi.mock('../../../ipc/client', () => import('../testing'));

import { ClipboardSurface } from '../ClipboardSurface';
import { callsTo, defaultFakeSettings, fake, holdCommand, resetFake } from '../testing';

const command = (id: string, title: string) => ({ id, title, icon: '·', source: 'registry', keywords: [] }) as never;
const SLEEP_DISPLAYS = command('system.displaysleep', 'Sleep Displays');
const TOGGLE_BLUETOOTH = command('system.bluetooth', 'Toggle Bluetooth');
const DISPLAYS_URL = 'x-apple.systempreferences:com.apple.Displays-Settings.extension';

beforeEach(() => {
  resetFake();
  fake.settings = defaultFakeSettings();
  fake.settingsPanes.live = true;
  fake.apps = [];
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

/** Long enough for every source that is not held to have answered — never an assertion's bound. */
const settle = () => act(() => new Promise((r) => setTimeout(r, 200)));

describe('↵ before the System Settings reply lands', () => {
  it('display, then y↵ inside the debounce, opens Displays — never Sleep Displays', async () => {
    fake.actions = [SLEEP_DISPLAYS];
    const user = await renderHub();
    await user.type(searchField(), 'displa');
    await waitFor(() => expect(selectedRow()).toHaveTextContent('Displays'));
    const release = holdCommand('settings_panes_search');
    await user.type(searchField(), 'y{Enter}');
    await settle();
    expect(callsTo('run_action'), 'Sleep Displays ran').toHaveLength(0);
    release();
    await waitFor(() => expect(fake.settingsPanes.opened).toEqual([DISPLAYS_URL]));
    expect(callsTo('run_action')).toHaveLength(0);
  });

  it('bluetooth↵ the same: the Bluetooth pane, never Toggle Bluetooth', async () => {
    fake.actions = [TOGGLE_BLUETOOTH];
    const user = await renderHub();
    await user.type(searchField(), 'bluetoot');
    await waitFor(() => expect(selectedRow()).toHaveTextContent('Bluetooth'));
    const release = holdCommand('settings_panes_search');
    await user.type(searchField(), 'h{Enter}');
    await settle();
    expect(callsTo('run_action'), 'Toggle Bluetooth ran').toHaveLength(0);
    release();
    await waitFor(() => expect(fake.settingsPanes.opened).toEqual(['x-apple.systempreferences:com.apple.BluetoothSettings']));
    expect(callsTo('run_action')).toHaveLength(0);
  });

  it('while the first catalogue is still being read at launch, ↵ waits for it rather than run the command shown', async () => {
    fake.settingsPanes.building = true;
    fake.actions = [SLEEP_DISPLAYS];
    const user = await renderHub();
    await user.type(searchField(), 'display');
    await waitFor(() => expect(selectedRow()).toHaveTextContent('Sleep Displays'));
    await user.keyboard('{Enter}');
    await settle();
    expect(callsTo('run_action'), 'Sleep Displays ran before the panes were read').toHaveLength(0);
    fake.settingsPanes.building = false;
    await waitFor(() => expect(fake.settingsPanes.opened).toEqual([DISPLAYS_URL]));
    expect(callsTo('run_action')).toHaveLength(0);
  });

  it('a cursor the user moved onto the command is their choice, and ↵ runs it at once', async () => {
    fake.actions = [SLEEP_DISPLAYS];
    const user = await renderHub();
    await user.type(searchField(), 'display');
    // The pane search is held only once 'display' has been asked and answered: 'd' already puts
    // Displays under the cursor, and where a loaded runner let 'd' settle first, the hold caught
    // the whole word's own search, so the cursor moved on 'd''s list with the typed text's
    // answers still to come — the race the tests above are about, not this one (forced in the
    // follow-up to the 0.5.1 release gate's record-step failures, 2026-12-10).
    await waitFor(() => expect(callsTo('settings_panes_search').at(-1)?.args.query).toBe('display'));
    await settle();
    await waitFor(() => expect(selectedRow()).toHaveTextContent('Displays'));
    const release = holdCommand('settings_panes_search');
    await waitFor(() => expect(screen.getAllByRole('option').some((o) => o.textContent?.includes('Sleep Displays'))).toBe(true));
    while (!selectedRow().textContent?.includes('Sleep Displays')) await user.keyboard('{ArrowDown}');
    await user.keyboard('{Enter}');
    await waitFor(() => expect(callsTo('run_action')).toHaveLength(1));
    release();
  });

  it('text typed after the ↵ drops it: the ↵ was for other text', async () => {
    fake.actions = [SLEEP_DISPLAYS];
    const user = await renderHub();
    await user.type(searchField(), 'displa');
    await waitFor(() => expect(selectedRow()).toHaveTextContent('Displays'));
    const release = holdCommand('settings_panes_search');
    await user.type(searchField(), 'y{Enter}s');
    release();
    await settle();
    await settle();
    expect(fake.settingsPanes.opened).toEqual([]);
    expect(callsTo('run_action')).toHaveLength(0);
  });
});

describe('a command runs once, and says what it did', () => {
  it('a second ↵ while a command is still running sends nothing more — Toggle Bluetooth included', async () => {
    fake.settings = { ...defaultFakeSettings(), 'launcher.systemSettings': false };
    fake.actions = [TOGGLE_BLUETOOTH];
    fake.actionResult = { type: 'toast', message: 'Bluetooth off.', variant: 'info' } as never;
    const user = await renderHub();
    await user.type(searchField(), 'toggle blue');
    await waitFor(() => expect(selectedRow()).toHaveTextContent('Toggle Bluetooth'));
    const release = holdCommand('run_action');
    await user.keyboard('{Enter}{Enter}{Enter}');
    release();
    await screen.findByText('Bluetooth off.');
    expect(callsTo('run_action')).toHaveLength(1);
  });

  it('↵ on Keep Awake leaves the row saying what ↵ does now: Stop Keeping Awake', async () => {
    fake.settings = { ...defaultFakeSettings(), 'launcher.systemSettings': false };
    fake.actions = [command('system.keepawake', 'Keep Awake')];
    fake.actionResult = { type: 'toast', message: 'Keeping this Mac awake until you stop it or quit Dibs.', variant: 'info' } as never;
    const user = await renderHub();
    await user.type(searchField(), 'keep awake');
    await waitFor(() => expect(selectedRow()).toHaveTextContent('Keep Awake'));
    const release = holdCommand('run_action');
    await user.keyboard('{Enter}');
    // What Rust's catalogue says once the assertion is held.
    fake.actions = [command('system.keepawake', 'Stop Keeping Awake')];
    release();
    await screen.findByText('Keeping this Mac awake until you stop it or quit Dibs.');
    await waitFor(() => expect(selectedRow()).toHaveTextContent('Stop Keeping Awake'));
  });
});

describe('a Finder window and a pane of the same name', () => {
  it('network opens the Network pane, not Finder’s Network window', async () => {
    fake.apps = [{ id: 'app.network', title: 'Network', icon: 'window', source: 'discovered', keywords: [] } as never];
    const user = await renderHub();
    await user.type(searchField(), 'network');
    await waitFor(() => expect(selectedRow().getAttribute('data-type')).toBe('settingsPane'));
    expect(selectedRow()).toHaveTextContent('Network');
  });

  it('but an application of the same name as a pane keeps its place — Passwords, Siri, Time Machine', async () => {
    fake.apps = [{ id: 'app.network', title: 'Network', icon: 'app', source: 'discovered', keywords: [] } as never];
    const user = await renderHub();
    await user.type(searchField(), 'network');
    await waitFor(() => expect(selectedRow().getAttribute('data-type')).toBe('app'));
  });
});
