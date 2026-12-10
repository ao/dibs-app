/**
 * Settings › Sync across providers (stream FX-P2): a code that opens a synced copy in another of
 * this Mac's cloud folders is offered there by name, and the code screen says where the other Mac
 * looks.
 */
import { render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { resetMockSync, setMockChosenFolder, setMockJoinElsewhere, setMockSyncStatus, setMockWindowKeepsChoice } from '../../ipc/mockSync';
import { SyncSettingsRow } from './SyncSettingsRow';
import { calls } from './testing';

vi.mock('../../ipc/client', () => import('./testing'));

beforeEach(() => {
  resetMockSync();
  calls.length = 0;
});

const values = { 'sync.enabled': true, 'sync.folder': '' };

describe('a cloud service’s folder is chosen through macOS’s own window (#4, R35)', () => {
  it('Continue on Dropbox opens the folder chooser on Dropbox’s folder first, and sets sync up there once it is chosen', async () => {
    setMockSyncStatus({ hasKey: false, devices: [], state: 'off', noticeKind: 'ready', notice: 'Sync is ready.' });
    const user = userEvent.setup();
    render(<SyncSettingsRow values={values} onSet={() => {}} />);
    await user.click(await screen.findByRole('button', { name: 'Show recovery code' }));
    const picker = await screen.findByRole('group', { name: 'Where your Macs meet' });
    await user.click(within(picker).getByRole('radio', { name: 'Dropbox' }));
    expect(await within(picker).findByText(/a window opens on Dropbox’s folder/)).toBeInTheDocument();
    await user.click(within(picker).getByRole('button', { name: 'Continue' }));
    await screen.findByLabelText('Recovery code');
    const order = calls.map(([c, a]) => (c === 'sync_choose_folder' ? `${c} ${String(a.start)}` : c)).filter((c) => c.startsWith('sync_choose_folder') || c === 'sync_set_folder');
    expect(order).toEqual(['sync_choose_folder ~/Library/CloudStorage/Dropbox', 'sync_set_folder']);
    expect(calls).toContainEqual(['sync_set_folder', { path: '~/Library/CloudStorage/Dropbox/Dibs Sync', confirmed: false }]);
  });

  it('cancelling that window sets nothing up', async () => {
    setMockSyncStatus({ hasKey: false, devices: [], state: 'off', noticeKind: 'ready', notice: 'Sync is ready.' });
    setMockChosenFolder(null);
    const user = userEvent.setup();
    render(<SyncSettingsRow values={values} onSet={() => {}} />);
    await user.click(await screen.findByRole('button', { name: 'Show recovery code' }));
    const picker = await screen.findByRole('group', { name: 'Where your Macs meet' });
    await user.click(within(picker).getByRole('radio', { name: 'Dropbox' }));
    await within(picker).findByText(/a window opens on Dropbox’s folder/);
    await user.click(within(picker).getByRole('button', { name: 'Continue' }));
    expect(calls.some(([c]) => c === 'sync_set_folder' || c === 'sync_recovery_code')).toBe(false);
    expect(within(picker).getByRole('button', { name: 'Continue' })).toBeEnabled();
  });
});

describe('joining a Mac that syncs through another provider (#2)', () => {
  it('names the folder the code opens, and joins through it only when asked', async () => {
    setMockSyncStatus({ hasKey: false, devices: [], state: 'off', noticeKind: 'ready', notice: 'Sync is ready.' });
    setMockJoinElsewhere('Dropbox');
    const user = userEvent.setup();
    render(<SyncSettingsRow values={values} onSet={() => {}} />);
    await user.type(await screen.findByLabelText('Recovery code from your other Mac'), '7KQ2-M9XA-4RTD-P0WE-HN3C-ZB8F-V6JS');
    await user.click(screen.getByRole('button', { name: 'Join' }));
    expect(await screen.findByText(/your other Mac syncs through Dropbox/)).toBeInTheDocument();
    expect(calls.filter(([c]) => c === 'sync_join')).toEqual([['sync_join', { code: '7KQ2-M9XA-4RTD-P0WE-HN3C-ZB8F-V6JS' }]]);
    await user.click(screen.getByRole('button', { name: 'Join through Dropbox' }));
    expect(calls.filter(([c]) => c === 'sync_join').at(-1)).toEqual(['sync_join', { code: '7KQ2-M9XA-4RTD-P0WE-HN3C-ZB8F-V6JS', through: true }]);
    expect(await screen.findByText(/^Ready to sync through Dropbox\./)).toBeInTheDocument();
  });

  it('the code screen says where the other Mac finds this synced copy', async () => {
    const user = userEvent.setup();
    render(<SyncSettingsRow values={values} onSet={() => {}} />);
    await user.click(await screen.findByRole('button', { name: 'Show recovery code' }));
    expect(await screen.findByText(/This Mac syncs through iCloud Drive: your other Mac needs iCloud Drive too/)).toBeInTheDocument();
  });
});

describe('a joined Mac whose folder is away, or never comes (#11)', () => {
  it('offers to start the synced copy here once it has waited, and says it waits meanwhile', async () => {
    const { footerWord } = await import('./syncText');
    const notice = 'Dibs has waited for the sync folder to come from your other Mac, and it hasn’t.';
    setMockSyncStatus({ enabled: true, state: 'off', devices: [], noticeKind: 'folderNeverArrived', notice });
    render(<SyncSettingsRow values={values} onSet={() => {}} />);
    expect(await screen.findByRole('button', { name: 'Start a new synced copy here' })).toBeInTheDocument();
    expect(footerWord((await import('../../ipc/mockSync')).mockSync('sync_status', {}) as never)).toBe('Sync waiting');
    setMockSyncStatus({ noticeKind: 'folderAway', notice: 'The sync folder is on “BACKUP”, which isn’t connected to this Mac.' });
    expect(footerWord((await import('../../ipc/mockSync')).mockSync('sync_status', {}) as never)).toBe('Sync waiting');
  });
});

describe('finding the folder a code or a key opens (P1, P2, P10)', () => {
  it('a code that opens nothing here offers Find it…, which joins in the folder chosen in macOS’s window', async () => {
    setMockSyncStatus({ hasKey: false, devices: [], state: 'off', noticeKind: 'ready', notice: 'Sync is ready.' });
    setMockJoinElsewhere('nowhere');
    setMockChosenFolder('~/Library/CloudStorage/Dropbox/Work');
    const user = userEvent.setup();
    render(<SyncSettingsRow values={values} onSet={() => {}} />);
    await user.type(await screen.findByLabelText('Recovery code from your other Mac'), '7KQ2-M9XA-4RTD-P0WE-HN3C-ZB8F-V6JS');
    await user.click(screen.getByRole('button', { name: 'Join' }));
    await user.click(await screen.findByRole('button', { name: 'Find it…' }));
    expect(calls.filter(([c]) => c === 'sync_join').at(-1)).toEqual(['sync_join', { code: '7KQ2-M9XA-4RTD-P0WE-HN3C-ZB8F-V6JS', folder: '~/Library/CloudStorage/Dropbox/Work' }]);
  });

  it('a key whose copy is in Dropbox offers Sync through Dropbox, and a folder that never came offers Find it…', async () => {
    const elsewhere = 'Your other Mac syncs through Dropbox: this Mac’s sync key opens its synced copy there, not in iCloud Drive. To sync there too, choose Sync through Dropbox.';
    setMockSyncStatus({ enabled: true, state: 'off', devices: [], noticeKind: 'keyOpensElsewhere', notice: elsewhere });
    const user = userEvent.setup();
    const { unmount } = render(<SyncSettingsRow values={values} onSet={() => {}} />);
    await user.click(await screen.findByRole('button', { name: 'Sync through Dropbox' }));
    expect(calls).toContainEqual(['sync_follow_key', {}]);
    unmount();
    setMockSyncStatus({ enabled: true, state: 'off', devices: [], noticeKind: 'folderNeverArrived', notice: 'Dibs has waited for the sync folder to come from your other Mac, and it hasn’t.' });
    setMockChosenFolder('~/Library/CloudStorage/Dropbox');
    render(<SyncSettingsRow values={values} onSet={() => {}} />);
    await user.click(await screen.findByRole('button', { name: 'Find it…' }));
    expect(calls).toContainEqual(['sync_follow_key', { path: '~/Library/CloudStorage/Dropbox' }]);
  });

  it('a folder single-clicked in the window that opens on a choice is checked before it is used (P10)', async () => {
    setMockSyncStatus({ hasKey: false, devices: [], state: 'off', noticeKind: 'ready', notice: 'Sync is ready.' });
    const user = userEvent.setup();
    render(<SyncSettingsRow values={values} onSet={() => {}} />);
    await user.click(await screen.findByRole('button', { name: 'Show recovery code' }));
    const picker = await screen.findByRole('group', { name: 'Where your Macs meet' });
    await user.click(within(picker).getByRole('radio', { name: 'Dropbox' }));
    await within(picker).findByText(/a window opens on Dropbox’s folder/);
    setMockChosenFolder('~/Library/CloudStorage/Dropbox/Work');
    setMockWindowKeepsChoice(true);
    await user.click(within(picker).getByRole('button', { name: 'Continue' }));
    await waitFor(() => expect(calls).toContainEqual(['sync_check_folder', { path: '~/Library/CloudStorage/Dropbox/Work' }]));
    expect(calls.some(([c]) => c === 'sync_set_folder')).toBe(false);
  });
});
