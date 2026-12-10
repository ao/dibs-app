/**
 * System Settings in the assembled window (design §9.4): the section lands where `rows.ts` says,
 * ↵ opens by an opaque id and then hides the panel, → shows a pane's pages and ← comes back,
 * ⌘C copies a link Rust writes, the footer names only keys the row has, and the switch turns all
 * of it off.
 *
 * Over `testing.ts` with `fake.settingsPanes.live`, which answers from the harness's small
 * catalogue (`ipc/mockSettingsPanes.ts`) — Rust's own rules are `tests/settings_panes_*.rs`'.
 */
import { act, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type { UserEvent } from '@testing-library/user-event';
import { beforeEach, describe, expect, it } from 'vitest';

vi.mock('../../../ipc/client', () => import('../testing'));

import { ClipboardSurface } from '../ClipboardSurface';
import { callsTo, defaultFakeSettings, fake, holdCommand, resetFake } from '../testing';

beforeEach(() => {
  resetFake();
  fake.settings = defaultFakeSettings();
  fake.settingsPanes.live = true;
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

/** The System Settings rows on screen — not the Ask row every scope keeps last. */
function paneRows(): HTMLElement[] {
  return screen.queryAllByRole('option').filter((row) => row.getAttribute('data-type') === 'settingsPane');
}

function selectedRow(): HTMLElement {
  const found = screen.queryAllByRole('option').find((row) => row.getAttribute('aria-selected') === 'true');
  if (!found) throw new Error('no row is selected');
  return found;
}

describe('System Settings in the window', () => {
  it('display puts the Displays pane under the cursor, and ↵ opens it by id and then hides the panel', async () => {
    fake.actions = [{ id: 'system.displaysleep', title: 'Sleep Displays', icon: '🌙', source: 'registry', keywords: [] } as never];
    const user = await renderHub();
    await user.type(searchField(), 'display');
    const group = await screen.findByRole('group', { name: 'System Settings' });
    expect(within(group).getAllByRole('option')[0]).toHaveTextContent('Displays');
    await waitFor(() => expect(selectedRow().getAttribute('data-type')).toBe('settingsPane'));
    expect(selectedRow()).toHaveTextContent('Displays');
    await user.keyboard('{Enter}');
    await waitFor(() => expect(fake.settingsPanes.opened).toEqual(['x-apple.systempreferences:com.apple.Displays-Settings.extension']));
    // The webview sent the opaque id, never a URL.
    expect(callsTo('settings_panes_open').at(-1)!.args).toEqual({ id: 'syspane:com.apple.Displays-Settings.extension', wholePane: false });
    await waitFor(() => expect(callsTo('hide_surface')).toHaveLength(1));
  });

  it('a second ↵ while the first open is on its way opens nothing more', async () => {
    const release = holdCommand('settings_panes_open');
    const user = await renderHub();
    await user.type(searchField(), 'night shift');
    await waitFor(() => expect(selectedRow().getAttribute('data-type')).toBe('settingsPane'));
    await user.keyboard('{Enter}{Enter}{Enter}');
    release();
    await waitFor(() => expect(callsTo('hide_surface')).toHaveLength(1));
    expect(callsTo('settings_panes_open')).toHaveLength(1);
  });

  it('the footer names ↵, → pages and ⌘C on a pane, and ⌥↵ for a page’s pane', async () => {
    const user = await renderHub();
    await user.type(searchField(), 'displays');
    await waitFor(() => expect(selectedRow()).toHaveTextContent('Displays'));
    expect(screen.getByText('pages')).toBeInTheDocument();
    expect(screen.getByText('copy link')).toBeInTheDocument();
    expect(screen.queryByText('actions')).toBeNull();
    await user.clear(searchField());
    await user.type(searchField(), 'night shift');
    await waitFor(() => expect(selectedRow()).toHaveTextContent('Night Shift options'));
    expect(screen.queryByText('pages')).toBeNull();
    expect(screen.getByText('open Displays')).toBeInTheDocument();
  });

  it('→ on a pane shows its pages under @settings, and ← in the empty field comes back', async () => {
    const user = await renderHub();
    await user.type(searchField(), 'displays');
    await waitFor(() => expect(selectedRow()).toHaveTextContent('Displays'));
    await user.keyboard('{ArrowRight}');
    await waitFor(() => expect(screen.getByRole('button', { name: /System Settings › Displays/ })).toBeInTheDocument());
    expect(searchField().value).toBe('');
    await waitFor(() => expect(paneRows().map((o) => o.textContent)).toEqual(expect.arrayContaining([expect.stringContaining('Night Shift options')])));
    expect(paneRows()[0]).toHaveTextContent('Displays');
    // Typing narrows the pane's pages.
    await user.type(searchField(), 'tone');
    await waitFor(() => expect(paneRows()).toHaveLength(1));
    expect(paneRows()[0]).toHaveTextContent('True Tone');
    await user.clear(searchField());
    await user.keyboard('{ArrowLeft}');
    await waitFor(() => expect(screen.getByRole('button', { name: /Searching System Settings only/ })).toBeInTheDocument());
    await waitFor(() => expect(paneRows().some((o) => o.textContent?.includes('Wi‑Fi'))).toBe(true));
  });

  it('⌘C copies the row’s link through Rust — the page never sees it', async () => {
    const user = await renderHub();
    await user.type(searchField(), 'full disk');
    await waitFor(() => expect(selectedRow()).toHaveTextContent('Full Disk Access'));
    await user.keyboard('{Meta>}c{/Meta}');
    await waitFor(() => expect(callsTo('settings_panes_copy_link')).toHaveLength(1));
    expect(callsTo('settings_panes_copy_link')[0]!.args).toEqual({ id: expect.stringMatching(/^syspane:/) });
    await screen.findByText('Link copied.');
  });

  it('@settings with nothing typed lists every pane; an empty match says where Dibs’s own settings are', async () => {
    const user = await renderHub();
    await user.type(searchField(), '@settings ');
    await waitFor(() => expect(screen.getByRole('button', { name: /Searching System Settings only/ })).toBeInTheDocument());
    await waitFor(() => expect(paneRows().length).toBeGreaterThan(5));
    await user.type(searchField(), 'zzzz');
    await screen.findByText(/Nothing in System Settings for 'zzzz' · Dibs's own settings: >/);
  });

  it('a refused open stays on screen as a toast, and the panel stays up', async () => {
    fake.failures.set('settings_panes_open', "That setting isn't on this Mac any more.");
    const user = await renderHub();
    await user.type(searchField(), 'displays');
    await waitFor(() => expect(selectedRow()).toHaveTextContent('Displays'));
    await user.keyboard('{Enter}');
    await screen.findByText("That setting isn't on this Mac any more.");
    expect(callsTo('hide_surface')).toHaveLength(0);
  });

  it('switched off, nothing is offered — and @settings says where to switch it on', async () => {
    fake.settings = { ...defaultFakeSettings(), 'launcher.systemSettings': false };
    const user = await renderHub();
    await user.type(searchField(), 'display');
    await act(() => new Promise((r) => setTimeout(r, 120)));
    expect(screen.queryByRole('group', { name: 'System Settings' })).toBeNull();
    expect(callsTo('settings_panes_search')).toHaveLength(0);
    await user.clear(searchField());
    await user.type(searchField(), '@settings ');
    await screen.findByText(/System Settings are switched off in Settings › General/);
  });
});
