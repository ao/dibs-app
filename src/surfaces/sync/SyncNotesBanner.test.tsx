/**
 * Above the list: a problem with its remedy and a way to the page that fixes it; a note shown once
 * and gone when dismissed — without waiting for Rust, and for good.
 */
import { act, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { addMockSyncNote, resetMockSync, setMockStillUnsent, setMockSyncStatus } from '../../ipc/mockSync';
import { SyncNotesBanner } from './SyncNotesBanner';
import { retryEraseFlight } from './flights';
import { calls, hold, refuse } from './testing';

vi.mock('../../ipc/client', () => import('./testing'));

beforeEach(() => {
  resetMockSync();
  retryEraseFlight.reset();
  calls.length = 0;
  window.localStorage.clear();
});

describe('the sync banner', () => {
  it('shows nothing while all is well', async () => {
    const { container } = render(<SyncNotesBanner onOpenSync={() => {}} />);
    await act(async () => {});
    expect(container).toBeEmptyDOMElement();
  });

  it('names a problem, its remedy, and opens Sync settings', async () => {
    const open = vi.fn();
    const user = userEvent.setup();
    render(<SyncNotesBanner onOpenSync={open} />);
    await act(async () => {});
    act(() => setMockSyncStatus({ state: 'problem', problems: [{ kind: 'wrongKey', objects: 2 }] }));
    expect(screen.getByText(/2 files in the sync folder were made by Dibs with a different recovery code/)).toHaveTextContent(
      'recovery code',
    );
    await user.click(screen.getByRole('button', { name: 'Open Sync settings' }));
    expect(open).toHaveBeenCalledTimes(1);
  });

  it('says an erase the other Macs were not told of, and Try again sends it', async () => {
    const open = vi.fn();
    const user = userEvent.setup();
    render(<SyncNotesBanner onOpenSync={open} />);
    await act(async () => {});
    act(() =>
      setMockSyncStatus({ state: 'problem', problems: [{ kind: 'eraseNotSent', why: 'the sync key could not be read from the Keychain' }] }),
    );
    expect(screen.getByText(/your other Macs were not told: the sync key could not be read from the Keychain/)).toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: 'Try again' }));
    expect(calls).toContainEqual(['sync_retry_erase', {}]);
    expect(open).not.toHaveBeenCalled();
    await waitFor(() => expect(screen.queryByText(/were not told/)).toBeNull());
  });

  it('offers Forget that Mac on the stop for a Mac whose files have all gone, asks first, and sends it', async () => {
    const user = userEvent.setup();
    render(<SyncNotesBanner onOpenSync={() => {}} />);
    await act(async () => {});
    act(() => setMockSyncStatus({ state: 'problem', problems: [{ kind: 'vanished', device: 'dev-studio', name: 'Studio' }] }));
    expect(screen.getByText(/Every file of Studio has gone from the sync folder/)).toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: 'Forget that Mac…' }));
    expect(screen.getByText(/^Forget Studio\?/)).toBeInTheDocument();
    expect(calls.some(([c]) => c === 'sync_forget_mac')).toBe(false);
    await user.click(screen.getByRole('button', { name: 'Cancel' }));
    expect(screen.queryByText(/^Forget Studio\?/)).toBeNull();
    expect(calls.some(([c]) => c === 'sync_forget_mac')).toBe(false);
    await user.click(screen.getByRole('button', { name: 'Forget that Mac…' }));
    await user.click(screen.getByRole('button', { name: 'Forget Studio' }));
    expect(calls).toContainEqual(['sync_forget_mac', { device: 'dev-studio' }]);
    await waitFor(() => expect(screen.queryByText(/Every file of Studio/)).toBeNull());
  });

  it('shows an alias that moved, and dismissing it tells Rust and hides it at once', async () => {
    const user = userEvent.setup();
    render(<SyncNotesBanner onOpenSync={() => {}} />);
    await act(async () => {});
    act(() => addMockSyncNote({ kind: 'aliasMoved', id: 'alias t x y', letter: 't', fromTitle: 'old', toTitle: 'deploy token' }));
    expect(screen.getByText(/⌥T now opens “deploy token”/)).toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: 'OK' }));
    expect(screen.queryByText(/⌥T now opens/)).toBeNull();
    expect(calls).toContainEqual(['sync_dismiss_note', { id: 'alias t x y' }]);
  });

  it('says why sync is not running when the user has something to do, and opens Sync settings', async () => {
    const open = vi.fn();
    const user = userEvent.setup();
    render(<SyncNotesBanner onOpenSync={open} />);
    await act(async () => {});
    act(() => setMockSyncStatus({ state: 'off', devices: [], noticeKind: 'keychain', notice: 'The Keychain refused the sync key (locked).' }));
    expect(screen.getByText('The Keychain refused the sync key (locked).').closest('[data-tone]')).toHaveAttribute('data-tone', 'warning');
    await user.click(screen.getByRole('button', { name: 'Open Sync settings' }));
    expect(open).toHaveBeenCalledTimes(1);
    // Ready, and iCloud Drive off, are Settings' to say: neither is a banner on every launch.
    for (const noticeKind of ['ready', 'iCloudOff'] as const) {
      act(() => setMockSyncStatus({ noticeKind, notice: `the ${noticeKind} notice` }));
      expect(screen.queryByText(`the ${noticeKind} notice`)).toBeNull();
    }
  });

  it('says a change waiting for room as information, never as a problem', async () => {
    render(<SyncNotesBanner onOpenSync={() => {}} />);
    await act(async () => {});
    act(() =>
      setMockSyncStatus({ state: 'problem', problems: [{ kind: 'waiting', count: 1, why: 'the board “Acme” is full here' }] as never }),
    );
    const said = screen.getByText(/1 change from your other Macs waits here: the board “Acme” is full here/);
    expect(said.closest('[data-tone]')).toHaveAttribute('data-tone', 'info');
    expect(screen.queryByText('⚠︎')).toBeNull();
  });

  it('shows a late eviction as information and says no download happened', async () => {
    render(<SyncNotesBanner onOpenSync={() => {}} />);
    await act(async () => {});
    act(() =>
      setMockSyncStatus({ state: 'syncing', pending: 1, problems: [{ kind: 'evictedDuringRead', objects: 1 }] as never }),
    );
    const said = screen.getByText(/evicted 1 sync file while Dibs was reading it.*without downloading anything/);
    expect(said.closest('[data-tone]')).toHaveAttribute('data-tone', 'info');
  });

  it('says a Mac that has just joined, once, and not the Macs it already knew', async () => {
    const user = userEvent.setup();
    act(() => setMockSyncStatus({ devices: [{ deviceId: 'me', name: 'Studio', appVersion: '0.4.0', lastReadAt: '', thisMac: true }] }));
    const { unmount } = render(<SyncNotesBanner onOpenSync={() => {}} />);
    await act(async () => {});
    expect(screen.queryByText(/now sync/)).toBeNull();
    act(() =>
      setMockSyncStatus({
        devices: [
          { deviceId: 'me', name: 'Studio', appVersion: '0.4.0', lastReadAt: '', thisMac: true },
          { deviceId: 'air', name: 'Air', appVersion: '0.4.0', lastReadAt: '', thisMac: false },
        ],
      }),
    );
    expect(await screen.findByText(/^Air and this Mac now sync/)).toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: 'OK' }));
    expect(screen.queryByText(/now sync/)).toBeNull();
    unmount();
    render(<SyncNotesBanner onOpenSync={() => {}} />);
    await act(async () => {});
    expect(screen.queryByText(/now sync/)).toBeNull();
  });

  it('says which Mac ended the copy and, after a lost Mac, which code to type here (L12)', async () => {
    const user = userEvent.setup();
    render(<SyncNotesBanner onOpenSync={() => {}} />);
    await act(async () => {});
    act(() => setMockSyncStatus({ enabled: false, state: 'off', devices: [], problems: [{ kind: 'retired' }], retirement: { by: 'Studio', lost: true } }));
    expect(screen.getByText(/^Studio started a new synced copy after a Mac was lost, so this Mac stopped syncing\. Type the new recovery code/)).toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: 'OK' }));
    expect(screen.queryByText(/started a new synced copy/)).toBeNull();
  });

  it('says a Mac left this folder, and OK puts it away for good (L15)', async () => {
    const user = userEvent.setup();
    render(<SyncNotesBanner onOpenSync={() => {}} />);
    await act(async () => {});
    act(() => setMockSyncStatus({ state: 'problem', problems: [{ kind: 'leftFolder', device: 'air', name: 'Air' }] }));
    expect(screen.getByText(/^Air left this sync folder/)).toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: 'OK' }));
    expect(calls).toContainEqual(['sync_dismiss_left', { device: 'air' }]);
    await waitFor(() => expect(screen.queryByText(/left this sync folder/)).toBeNull());
  });

  it('a Try again still refused keeps the erase said, as Rust refuses it (L17, L19)', async () => {
    const user = userEvent.setup();
    render(<SyncNotesBanner onOpenSync={() => {}} />);
    await act(async () => {});
    act(() => setMockSyncStatus({ state: 'problem', problems: [{ kind: 'eraseNotSent', why: 'the sync key could not be read from the Keychain' }] }));
    setMockStillUnsent('the sync key could not be read from the Keychain (-25308)');
    await user.click(screen.getByRole('button', { name: 'Try again' }));
    expect(calls).toContainEqual(['sync_retry_erase', {}]);
    expect(await screen.findByText(/your other Macs were not told: the sync key could not be read from the Keychain \(-25308\)/)).toBeInTheDocument();
    expect(await screen.findByText(/^Still not sent: the sync key could not be read from the Keychain \(-25308\)\.$/)).toBeInTheDocument();
    await expect(import('./syncIpc').then((m) => m.syncRetryErase())).rejects.toThrow(/^Still not sent: the sync key could not be read from the Keychain/);
  });
});

describe('what the banner says after a press that Rust refuses (rc-int; the final hunt\'s item 16)', () => {
  it('a refused Forget is said in the banner, where it was pressed, until put away', async () => {
    const user = userEvent.setup();
    render(<SyncNotesBanner onOpenSync={() => {}} />);
    await act(async () => {});
    act(() => setMockSyncStatus({ state: 'problem', problems: [{ kind: 'vanished', device: 'dev-studio', name: 'Studio' }] }));
    const why =
      'A statement that sync was ended was seen in the sync folder, so Dibs does not forget that Mac. If you chose Erase synced data on another Mac, choose it here too.';
    const allow = refuse('sync_forget_mac', why);
    await user.click(screen.getByRole('button', { name: 'Forget that Mac…' }));
    await user.click(screen.getByRole('button', { name: 'Forget Studio' }));
    // It was swallowed (`.catch(() => {})`): the stop stayed and nothing said why.
    expect(await screen.findByRole('alert')).toHaveTextContent(why);
    expect(screen.getByText(/Every file of Studio has gone/)).toBeInTheDocument();
    await user.click(within(screen.getByRole('alert')).getByRole('button', { name: 'OK' }));
    expect(screen.queryByRole('alert')).toBeNull();
    allow();
  });

  it('a refused Try again is said in the banner, and a second press while the first is answered sends nothing', async () => {
    const user = userEvent.setup();
    render(<SyncNotesBanner onOpenSync={() => {}} />);
    await act(async () => {});
    act(() =>
      setMockSyncStatus({ state: 'problem', problems: [{ kind: 'eraseNotSent', why: 'the sync key could not be read from the Keychain' }] }),
    );
    const allow = refuse('sync_retry_erase', 'Sync could not start: the Keychain refused the sync key (locked).');
    const release = hold('sync_retry_erase');
    const again = screen.getByRole('button', { name: 'Try again' });
    await user.click(again);
    await user.click(again);
    expect(calls.filter(([c]) => c === 'sync_retry_erase')).toHaveLength(1);
    release();
    expect(await screen.findByRole('alert')).toHaveTextContent('Sync could not start: the Keychain refused the sync key (locked).');
    // Tried again, the refusal goes while it is answered, and the press is sent.
    allow();
    await user.click(screen.getByRole('button', { name: 'Try again' }));
    await waitFor(() => expect(screen.queryByText(/were not told/)).toBeNull());
    expect(screen.queryByRole('alert')).toBeNull();
    expect(calls.filter(([c]) => c === 'sync_retry_erase')).toHaveLength(2);
  });

  it('an erase from another Mac is said with the boards and snippets it took, and what it left', async () => {
    render(<SyncNotesBanner onOpenSync={() => {}} />);
    await act(async () => {});
    act(() => addMockSyncNote({ kind: 'historyErased', id: 'notice erased x 7', deviceName: 'Studio', erasedAt: '10:02' }));
    // It said "Your clipboard history was erased" alone (the final hunt's item 9).
    expect(
      screen.getByText(
        'Your clipboard history, boards and snippets were erased on Studio (10:02), so they were erased here too. Notes and clips that never left this Mac were kept.',
      ),
    ).toBeInTheDocument();
  });
});
