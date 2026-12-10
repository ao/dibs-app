/**
 * The footer word: drawn from the status, replaced by every `sync:status` event, gone while off,
 * and never a button (the footer's keyboard walk and its four-button budget are FooterActions').
 */
import { act, render, screen } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { resetMockSync, setMockSyncStatus } from '../../ipc/mockSync';
import { SyncIndicator } from './SyncIndicator';

vi.mock('../../ipc/client', () => import('./testing'));

beforeEach(() => resetMockSync());

describe('the sync indicator', () => {
  it('reads Synced, with who and when on hover, and is not a button', async () => {
    const { container } = render(<SyncIndicator />);
    const word = await screen.findByText('Synced');
    expect(word.closest('[role="status"]')).toHaveAttribute('title', 'With 1 other Mac. Last synced 10:02.');
    expect(container.querySelector('button')).toBeNull();
  });

  it('follows the rounds: syncing, then a problem, then nothing once sync is off', async () => {
    render(<SyncIndicator />);
    await screen.findByText('Synced');
    act(() => setMockSyncStatus({ state: 'syncing', pending: 4 }));
    expect(screen.getByText('Syncing…')).toBeInTheDocument();
    act(() => setMockSyncStatus({ state: 'problem', problems: [{ kind: 'diskFull' }] }));
    expect(screen.getByText('Sync problem').closest('[data-state]')).toHaveAttribute('data-state', 'problem');
    act(() => setMockSyncStatus({ enabled: false, state: 'off', problems: [] }));
    expect(screen.queryByRole('status')).toBeNull();
  });

  it('reads Sync ready while no other Mac has joined, with what that means on hover', async () => {
    render(<SyncIndicator />);
    await screen.findByText('Synced');
    act(() => setMockSyncStatus({ devices: [{ deviceId: 'me', name: 'Studio', appVersion: '0.4.0', lastReadAt: '', thisMac: true }] }));
    const word = screen.getByText('Sync ready').closest('[role="status"]');
    expect(word).toHaveAttribute('data-state', 'ready');
    expect(word?.getAttribute('title')).toContain('Nothing from your history leaves this Mac until it syncs with another of your Macs, or you keep a copy in the sync folder.');
    act(() => setMockSyncStatus({ state: 'off', devices: [], hasKey: false, noticeKind: 'ready', notice: 'Sync is ready.' }));
    expect(screen.getByText('Sync ready')).toBeInTheDocument();
  });

  it('reads Sync off in the safe mode, with why on hover (L8)', async () => {
    render(<SyncIndicator />);
    await screen.findByText('Synced');
    const why = "Dibs couldn't read its settings, so sync is off until they are fixed: nothing is read from or written to the sync folder.";
    act(() => setMockSyncStatus({ enabled: false, state: 'off', noticeKind: 'safeMode', notice: why }));
    const word = screen.getByText('Sync off').closest('[role="status"]');
    expect(word).toHaveAttribute('data-state', 'off');
    expect(word?.getAttribute('title')).toBe(why);
  });
});
