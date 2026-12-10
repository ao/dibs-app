import { act, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { beforeEach, describe, expect, it, vi } from 'vitest';

vi.mock('../../ipc/client', () => import('./testing'));

import { StorageTrimBanner } from './StorageTrimBanner';
import { callsTo, emitMock, fake, resetFake } from './testing';

beforeEach(() => resetFake());

const TWO_GIB = 2 * 1024 ** 3;

describe('StorageTrimBanner', () => {
  it('says nothing until the byte budget removes something', async () => {
    render(<StorageTrimBanner onOpenStorage={() => {}} />);
    await waitFor(() => expect(callsTo('history_trim')).toHaveLength(1));
    expect(screen.queryByRole('status')).toBeNull();
  });

  it('says how many went against the limit, in the units Settings uses, and how it stands', async () => {
    render(<StorageTrimBanner onOpenStorage={() => {}} />);
    await act(async () => {
      emitMock('history:trimmed', { removed: 32, budgetBytes: TWO_GIB, stillOver: true });
    });
    const banner = await screen.findByRole('status');
    // Present tense while it is still over: it has not stayed under anything yet.
    expect(banner).toHaveTextContent('Removing the oldest clips to get back under 2 GiB: 32 so far.');
    // No promise of when: the drain clears a dozen clips a pass, and after a large copy at
    // depth that is minutes, not seconds.
    expect(banner).toHaveTextContent('More will go in the background.');
    expect(banner).not.toHaveTextContent('seconds');

    // The notice is the ledger's whole state, so the last event is the one shown —
    // including the one that only says the history fits again.
    await act(async () => {
      emitMock('history:trimmed', { removed: 39, budgetBytes: TWO_GIB, stillOver: false });
    });
    expect(banner).toHaveTextContent('Removed the 39 oldest clips to stay under 2 GiB.');
    expect(banner).not.toHaveTextContent('More will go');
  });

  it('shows a trim that happened before the panel opened', async () => {
    // An event fired while no window was mounted reached nobody; the ledger is in Rust.
    fake.historyTrim = { removed: 5, budgetBytes: TWO_GIB, stillOver: false };
    render(<StorageTrimBanner onOpenStorage={() => {}} />);
    expect(await screen.findByRole('status')).toHaveTextContent('Removed the 5 oldest clips');
  });

  it('offers the setting that would stop it, and dismissing it clears the notice in Rust', async () => {
    fake.historyTrim = { removed: 1, budgetBytes: TWO_GIB, stillOver: false };
    const onOpenStorage = vi.fn();
    const user = userEvent.setup();
    render(<StorageTrimBanner onOpenStorage={onOpenStorage} />);
    expect(await screen.findByRole('status')).toHaveTextContent('Removed the oldest clip to stay under 2 GiB.');

    await user.click(screen.getByRole('button', { name: 'Storage settings' }));
    expect(onOpenStorage).toHaveBeenCalledTimes(1);

    await user.click(screen.getByRole('button', { name: 'Dismiss' }));
    expect(screen.queryByRole('status')).toBeNull();
    expect(callsTo('dismiss_history_trim')).toHaveLength(1);
    expect(fake.historyTrim).toBeNull();
  });
});
