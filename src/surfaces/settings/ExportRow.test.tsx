/**
 * Settings › Storage › Export your history: it says before it runs that hidden items stay out, and
 * says in the row what happened, a cancel and a failure included.
 */
import { act, render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { ExportReport } from '@dibs/api';
import { ExportRow, __forgetLastExport } from './ExportRow';

const { invokeMock } = vi.hoisted(() => ({ invokeMock: vi.fn() }));

vi.mock('../../ipc/client', () => ({
  isTauri: false,
  invoke: (cmd: string, args?: Record<string, unknown>) => invokeMock(cmd, args),
  onEvent: async () => () => {},
  emitMock: () => {},
}));

const DONE: ExportReport = {
  folder: '/Users/someone/Documents/Dibs export 2026-11-04 14.02',
  clips: 3,
  notes: 1,
  snippets: 2,
  hiddenClips: 1,
  hiddenSnippets: 0,
  unreadable: 0,
  cancelled: false,
  failed: null,
};
let answer: () => Promise<unknown>;

beforeEach(() => {
  __forgetLastExport();
  answer = () => Promise.resolve(DONE);
  invokeMock.mockReset();
  invokeMock.mockImplementation((cmd: string) => (cmd === 'export_history' ? answer() : Promise.reject(new Error(cmd))));
});

describe('the export row', () => {
  it('the row says hidden items are left out before it runs', () => {
    render(<ExportRow />);
    expect(screen.getByText(/Hidden clips and hidden snippets are left out\./)).toBeInTheDocument();
    // The owner's D41 ruling: the plain export is labelled for what it is.
    expect(screen.getByText('Export your history as plain files')).toBeInTheDocument();
    expect(screen.getByText(/The files are not encrypted/)).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Export…' })).toBeEnabled();
  });

  it('says what it wrote, and what it left out', async () => {
    const user = userEvent.setup();
    render(<ExportRow />);
    await user.click(screen.getByRole('button', { name: 'Export…' }));

    expect(await screen.findByRole('status')).toHaveTextContent(
      'Exported 3 clips, 1 note and 2 snippets to “Dibs export 2026-11-04 14.02”. 1 hidden item was left out.',
    );
  });

  it('a failed export says why in the row', async () => {
    answer = () => Promise.reject('writeFailed');
    const user = userEvent.setup();
    render(<ExportRow />);
    await user.click(screen.getByRole('button', { name: 'Export…' }));

    expect(await screen.findByRole('alert')).toHaveTextContent('The export stopped: a file couldn’t be written');
    expect(screen.getByRole('alert')).toHaveTextContent('Nothing was left behind.');
  });

  it('a failed export whose folder could not be removed says where it is', async () => {
    // Finding F3-9: "Nothing was left behind" was said of a partial folder still on the disk.
    answer = () => Promise.resolve({ ...DONE, clips: 0, failed: 'writeFailed' });
    const user = userEvent.setup();
    render(<ExportRow />);
    await user.click(screen.getByRole('button', { name: 'Export…' }));

    const alert = await screen.findByRole('alert');
    expect(alert).toHaveTextContent('The export stopped: a file couldn’t be written');
    expect(alert).toHaveTextContent(
      'Dibs couldn’t remove the part it wrote, in “/Users/someone/Documents/Dibs export 2026-11-04 14.02”.',
    );
    expect(alert).not.toHaveTextContent('Nothing was left behind');
    expect(screen.queryByRole('status')).toBeNull();
  });

  it('a cancelled chooser leaves the row as it was', async () => {
    answer = () => Promise.resolve(null);
    const user = userEvent.setup();
    render(<ExportRow />);
    await user.click(screen.getByRole('button', { name: 'Export…' }));

    expect(await screen.findByRole('button', { name: 'Export…' })).toBeEnabled();
    expect(screen.queryByRole('status')).toBeNull();
    expect(screen.queryByRole('alert')).toBeNull();
  });

  it('an export that ends after the row has gone is said by the row drawn on return', async () => {
    // Finding F3-4 (N1's twin): Settings draws only the chosen section, so leaving Storage
    // unmounted the row; the export's end — a failure included — went into a reducer that was gone.
    let finish: (v: unknown) => void = () => {};
    answer = () => new Promise((_, reject) => (finish = reject));
    const user = userEvent.setup();
    const first = render(<ExportRow />);
    await user.click(screen.getByRole('button', { name: 'Export…' }));
    first.unmount();

    const back = render(<ExportRow />);
    expect(screen.getByRole('button', { name: 'Export…' })).toBeDisabled();
    back.unmount();
    await act(async () => finish('writeFailed'));

    render(<ExportRow />);
    expect(await screen.findByRole('alert')).toHaveTextContent('The export stopped: a file couldn’t be written');
    expect(screen.getByRole('button', { name: 'Export…' })).toBeEnabled();
  });

  it('a second press from a row drawn again while one runs sends nothing', async () => {
    answer = () => new Promise(() => {});
    const user = userEvent.setup();
    const first = render(<ExportRow />);
    await user.click(screen.getByRole('button', { name: 'Export…' }));
    first.unmount();

    render(<ExportRow />);
    await user.click(screen.getByRole('button', { name: 'Export…' }));

    expect(invokeMock.mock.calls.filter(([c]) => c === 'export_history')).toHaveLength(1);
  });

  it('a second click while one runs sends nothing', async () => {
    answer = () => new Promise(() => {});
    const user = userEvent.setup();
    render(<ExportRow />);
    await user.dblClick(screen.getByRole('button', { name: 'Export…' }));

    expect(invokeMock.mock.calls.filter(([c]) => c === 'export_history')).toHaveLength(1);
    expect(screen.getByRole('button', { name: 'Export…' })).toBeDisabled();
  });
});
