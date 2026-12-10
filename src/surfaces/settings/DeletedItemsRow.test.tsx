/**
 * Settings › Storage › Deleted items (`DIBS-M55`): the window made visible, and escapable.
 *
 * The verifier's case: a user who deleted something so that it would be *gone* — a credential,
 * a Mac about to change hands — had no way to erase it before the window ran out. This row is
 * that way, and it is also the only place the disk a delete has not given back is shown.
 */
import { render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { DeletedItemsRow } from './DeletedItemsRow';

const { invokeMock } = vi.hoisted(() => ({ invokeMock: vi.fn() }));

vi.mock('../../ipc/client', () => ({
  isTauri: false,
  invoke: (cmd: string, args?: Record<string, unknown>) => invokeMock(cmd, args),
  onEvent: async () => () => {},
  emitMock: () => {},
}));

let held: { count: number; bytes: number; keepDays: number; boards: number; snippets: number };

beforeEach(() => {
  held = { count: 3, bytes: 4096, keepDays: 7, boards: 0, snippets: 0 };
  invokeMock.mockReset();
  invokeMock.mockImplementation((cmd: string) => {
    switch (cmd) {
      case 'deleted_items':
        return Promise.resolve({ ...held });
      case 'erase_deleted_items': {
        const erased = { ...held };
        held = { ...held, count: 0, bytes: 0, boards: 0, snippets: 0 };
        return Promise.resolve(erased);
      }
      default:
        return Promise.reject(new Error(`unexpected command '${cmd}'`));
    }
  });
});

const calls = (cmd: string) => invokeMock.mock.calls.filter(([c]) => c === cmd);

describe('the deleted items row', () => {
  it('names what the window holds, on disk, and for how long', async () => {
    render(<DeletedItemsRow />);
    // "Being kept", not "can be put back": the history's limits decide how much of it one ⌘Z
    // returns, so the row promises only what is true of every held clip.
    expect(await screen.findByText(/^3 deleted items \(4 KiB\) are being kept/)).toHaveTextContent(
      'up to 7 days',
    );
    expect(screen.getByRole('button', { name: 'Erase 3 deleted items (4 KiB) now' })).toBeInTheDocument();
  });

  it('asks before erasing, and Cancel erases nothing', async () => {
    // §1.2: the erase cannot be undone, so the first press only asks, and says so.
    const user = userEvent.setup();
    render(<DeletedItemsRow />);
    await user.click(await screen.findByRole('button', { name: /^Erase 3 deleted items/ }));

    expect(screen.getByRole('alert')).toHaveTextContent('⌘Z cannot bring them back');
    expect(screen.getByRole('alert')).toHaveTextContent("text is overwritten in Dibs's database");
    expect(calls('erase_deleted_items')).toHaveLength(0);
    await user.click(screen.getByRole('button', { name: 'Cancel' }));
    expect(calls('erase_deleted_items')).toHaveLength(0);
    expect(await screen.findByRole('button', { name: /^Erase 3 deleted items/ })).toBeInTheDocument();
  });

  it('erases on the second press and says what went', async () => {
    const user = userEvent.setup();
    render(<DeletedItemsRow />);
    await user.click(await screen.findByRole('button', { name: /^Erase 3 deleted items/ }));
    await user.click(screen.getByRole('button', { name: 'Erase for good' }));

    expect(await screen.findByText(/^Erased 3 deleted items \(4 KiB\)\./)).toHaveTextContent(
      'Nothing deleted is being kept.',
    );
    expect(calls('erase_deleted_items')).toHaveLength(1);
    expect(screen.queryByRole('button', { name: /^Erase/ })).toBeNull();
  });

  it('draws no button over an empty window', async () => {
    // A button that could only erase nothing is a control that silently does nothing (§1.1).
    held = { count: 0, bytes: 0, keepDays: 7, boards: 0, snippets: 0 };
    render(<DeletedItemsRow />);
    expect(await screen.findByText('Nothing deleted is being kept.')).toBeInTheDocument();
    expect(screen.queryByRole('button')).toBeNull();
  });

  it('counts the deleted boards and snippets the window holds, and its button erases them too (final #5)', async () => {
    // A deleted snippet waits in the window with its body, a deleted board with its name; the row
    // said "Nothing deleted is being kept" over them, and its erase left them on disk.
    held = { count: 0, bytes: 0, keepDays: 7, boards: 1, snippets: 2 };
    const user = userEvent.setup();
    render(<DeletedItemsRow />);
    expect(await screen.findByText(/^1 deleted board and 2 deleted snippets are being kept/)).toHaveTextContent(
      'A deleted board comes back with ⌘Z in @boards, and a snippet with ⌘Z in ;.',
    );
    await user.click(screen.getByRole('button', { name: 'Erase 1 deleted board and 2 deleted snippets now' }));
    await user.click(screen.getByRole('button', { name: 'Erase for good' }));
    expect(await screen.findByText(/^Erased 1 deleted board and 2 deleted snippets\./)).toHaveTextContent('Nothing deleted is being kept.');

    held = { count: 1, bytes: 1024, keepDays: 7, boards: 1, snippets: 0 };
    render(<DeletedItemsRow />);
    expect(await screen.findByText(/^1 deleted item \(1 KiB\) and 1 deleted board are being kept/)).toBeInTheDocument();
  });

  it('says so when the window cannot be read, rather than claiming it is empty', async () => {
    invokeMock.mockImplementation(() => Promise.reject(new Error('database is locked')));
    render(<DeletedItemsRow />);
    expect(await screen.findByRole('alert')).toHaveTextContent('database is locked');
    expect(screen.queryByText('Nothing deleted is being kept.')).toBeNull();
  });
});
