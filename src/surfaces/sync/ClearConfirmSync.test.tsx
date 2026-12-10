/**
 * The Clear and Erase sheets, as sync makes them speak (the ruling of 2026-10-29): with sync on they
 * say what the other Macs do and what an erase does not reach — the encrypted copies in the sync
 * folder, and iCloud's Recently Deleted — and point to "Erase synced data"; with sync off here they
 * say nothing about other Macs, because the erase is then this Mac's alone.
 */
import { act, fireEvent, render, screen } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { resetMockSync, setMockSyncStatus } from '../../ipc/mockSync';
import { ClearConfirm } from '../clipboard/ClearConfirm';

vi.mock('../../ipc/client', () => import('./testing'));

beforeEach(() => resetMockSync());

function sheet() {
  return render(<ClearConfirm onConfirm={() => {}} onErase={() => {}} onCancel={() => {}} keepDays={7} />);
}

describe('the Clear and Erase sheets with sync on', () => {
  it('say the other Mac clears and erases too, and what stays in the sync folder and for how long', async () => {
    sheet();
    expect(await screen.findByText('Sync is on, so MacBook Air clears them too.')).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: /Erase everything now/ }));
    // The boards and snippets go there too (the owner's ruling 3; the final hunt's item 9).
    const there = await screen.findByText(/MacBook Air erases its clipboard history, boards and snippets too when it next syncs/);
    expect(there.textContent).toContain('Notes stay on every Mac, as do clips that never left MacBook Air');
    const stays = screen.getByText(/Encrypted copies stay in the Dibs Sync folder in iCloud Drive/);
    expect(stays.textContent).toContain('Settings › Sync › Erase synced data');
    expect(stays.textContent).toContain('Recently Deleted for 30 days');
    // Cancel is still the default: the sentences changed nothing about how the sheet is answered.
    expect(screen.getByRole('button', { name: 'Cancel' })).toHaveAttribute('data-default');
  });

  it('do not promise the other Mac erases when the last erase never reached it', async () => {
    sheet();
    await screen.findByText('Sync is on, so MacBook Air clears them too.');
    act(() =>
      setMockSyncStatus({ state: 'problem', problems: [{ kind: 'eraseNotSent', why: 'the sync key could not be read from the Keychain' }] }),
    );
    expect(screen.queryByText(/clears them too/)).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: /Erase everything now/ }));
    expect(await screen.findByText(/have not been told of the last erase on this Mac/)).toBeInTheDocument();
    expect(screen.queryByText(/erases its clipboard history/)).toBeNull();
  });

  it('with sync off here, promise nothing of the other Macs, and say the copy already sent stays', async () => {
    sheet();
    await screen.findByText('Sync is on, so MacBook Air clears them too.');
    act(() => setMockSyncStatus({ enabled: false, state: 'off' }));
    expect(screen.queryByText(/clears them too/)).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: /Erase everything now/ }));
    await screen.findByText(/This cannot be undone/);
    expect(screen.getByText(/^Sync is off on this Mac, so your other Macs keep their copies\./)).toHaveTextContent('Erase synced data');
    expect(screen.queryByText(/erases its clipboard history/)).toBeNull();
    // And with no synced copy at all, nothing.
    act(() => setMockSyncStatus({ hasKey: false }));
    expect(screen.queryByText(/Sync is off on this Mac/)).toBeNull();
  });

  it('say the erase is this Mac\'s alone while no other Mac has joined (the owner\'s ruling 1)', async () => {
    act(() => setMockSyncStatus({ devices: [{ deviceId: 'me', name: 'Studio', appVersion: '0.4.0', lastReadAt: '', thisMac: true }] }));
    sheet();
    fireEvent.click(screen.getByRole('button', { name: /Erase everything now/ }));
    expect(await screen.findByText(/nothing from your history has left it: the erase is this Mac’s alone/)).toBeInTheDocument();
    expect(screen.queryByText(/Encrypted copies stay/)).toBeNull();
  });
});
