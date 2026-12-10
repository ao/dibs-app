/**
 * Settings › Storage › Bring your history from another clipboard manager: what is drawn for what
 * Rust found (§1.1), one click one import (bug class 5), and Undo asking first (§1.2).
 */
import { act, render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { FoundSource, ImportReport } from '@dibs/api';
import { ImportRow, __forgetLastImport } from './ImportRow';

const { invokeMock, handlers } = vi.hoisted(() => ({
  invokeMock: vi.fn(),
  handlers: new Map<string, (payload: unknown) => void>(),
}));

vi.mock('../../ipc/client', () => ({
  isTauri: false,
  invoke: (cmd: string, args?: Record<string, unknown>) => invokeMock(cmd, args),
  onEvent: async (name: string, handler: (payload: unknown) => void) => {
    handlers.set(name, handler);
    return () => handlers.delete(name);
  },
  emitMock: () => {},
}));

const MACCY: FoundSource = { source: 'maccy', name: 'Maccy', quitFirst: false, oldVersion: false };
const REPORT: ImportReport = {
  source: 'maccy',
  batch: 'b1',
  added: 20,
  pinned: 2,
  alreadyHere: 0,
  snippetsAdded: 0,
  snippetsAlreadyHere: 0,
  snippetsRefused: 0,
  private: 0,
  passwordManagers: 0,
  ignoredApps: 0,
  outsideAllowlist: 0,
  ignoredPatterns: 0,
  typesNotRecorded: 0,
  deletedHere: 0,
  tooLarge: 0,
  noRoom: 0,
  tooOld: 0,
  unreadable: 0,
  cancelled: false,
  failed: false,
  keepDays: 7,
};

let found: FoundSource[];
let importFrom: (args: Record<string, unknown>) => Promise<unknown>;

beforeEach(() => {
  __forgetLastImport();
  found = [MACCY];
  importFrom = () => Promise.resolve({ kind: 'done', report: REPORT });
  handlers.clear();
  invokeMock.mockReset();
  invokeMock.mockImplementation((cmd: string, args: Record<string, unknown> = {}) => {
    switch (cmd) {
      case 'import_sources':
        return Promise.resolve(found);
      case 'import_from':
        return importFrom(args);
      case 'import_choose_folder':
        return Promise.resolve('/Users/someone/Library/Containers/org.p0deje.Maccy/Data/Library/Application Support/Maccy');
      case 'undo_import':
        return Promise.resolve({ clips: 20, snippets: 0, keepDays: 7 });
      case 'transfer_cancel':
        return Promise.resolve(undefined);
      default:
        return Promise.reject(new Error(`unexpected command '${cmd}'`));
    }
  });
});

const calls = (cmd: string) => invokeMock.mock.calls.filter(([c]) => c === cmd);

describe('the import row', () => {
  it('with no source found the row says so and draws no button', async () => {
    // §1.1: a button that could import from nothing is a control that silently does nothing.
    found = [];
    render(<ImportRow />);
    expect(await screen.findByText(/have kept no history on this Mac that Dibs can find/)).toBeInTheDocument();
    expect(screen.queryByRole('button', { name: /^Import from/ })).toBeNull();
  });

  it('draws a button for each source it found', async () => {
    found = [MACCY, { source: 'clipy', name: 'Clipy', quitFirst: false, oldVersion: false }];
    render(<ImportRow />);
    expect(await screen.findByRole('button', { name: 'Import from Maccy' })).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Import from Clipy' })).toBeInTheDocument();
  });

  it('a flycut source says to quit flycut first', async () => {
    found = [{ source: 'flycut', name: 'Flycut', quitFirst: true, oldVersion: false }];
    render(<ImportRow />);
    expect(await screen.findByText('Quit Flycut first: it saves its history when it quits.')).toBeInTheDocument();
  });

  it('a clipy source says before the import what Dibs cannot keep out of it, and once after', async () => {
    // Findings F6-1 and F3-1: the import tells sync each clip as it comes, so a sentence only in the
    // summary arrived after the publish.
    found = [{ source: 'clipy', name: 'Clipy', quitFirst: false, oldVersion: false }];
    importFrom = () => Promise.resolve({ kind: 'done', report: { ...REPORT, source: 'clipy' } });
    const user = userEvent.setup();
    render(<ImportRow />);
    expect(await screen.findByText(/^Clipy doesn't record which app a copy came from/)).toBeInTheDocument();

    await user.click(screen.getByRole('button', { name: 'Import from Clipy' }));

    expect(await screen.findByText(/^Brought 20 clips from Clipy/)).toHaveTextContent("Clipy doesn't record which app");
    expect(screen.getAllByText(/Clipy doesn't record which app a copy came from/)).toHaveLength(1);
  });

  it('an old clipy says to update clipy', async () => {
    found = [{ source: 'clipy', name: 'Clipy', quitFirst: false, oldVersion: true }];
    render(<ImportRow />);
    expect(await screen.findByText(/Update Clipy to 1\.4 and open it once/)).toBeInTheDocument();
    // It cannot be read, so it is not offered.
    expect(screen.queryByRole('button', { name: 'Import from Clipy' })).toBeNull();
  });

  it('a second click while importing sends nothing', async () => {
    let finish: (v: unknown) => void = () => {};
    importFrom = () => new Promise((resolve) => (finish = resolve));
    const user = userEvent.setup();
    render(<ImportRow />);
    const button = await screen.findByRole('button', { name: 'Import from Maccy' });

    await user.dblClick(button);
    await user.click(button);

    expect(calls('import_from')).toHaveLength(1);
    expect(button).toBeDisabled();
    await act(async () => finish({ kind: 'done', report: REPORT }));
    expect(button).toBeEnabled();
  });

  it('progress reads done of total', async () => {
    importFrom = () => new Promise(() => {});
    const user = userEvent.setup();
    render(<ImportRow />);
    await user.click(await screen.findByRole('button', { name: 'Import from Maccy' }));

    act(() => handlers.get('transfer:progress')?.({ done: 1200, total: 4000 }));

    expect(screen.getByText(`Importing from Maccy… ${(1200).toLocaleString()} of ${(4000).toLocaleString()}`)).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Stop' })).toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: 'Stop' }));
    expect(calls('transfer_cancel')).toHaveLength(1);
  });

  it('says what came when it is done', async () => {
    const user = userEvent.setup();
    render(<ImportRow />);
    await user.click(await screen.findByRole('button', { name: 'Import from Maccy' }));

    expect(await screen.findByText('Brought 20 clips from Maccy, 2 of them pinned.')).toBeInTheDocument();
    expect(calls('import_from')[0]?.[1]).toEqual({ source: 'maccy', folder: null });
  });

  it('a refused read offers to choose the folder and imports from it', async () => {
    // "Don't Allow" on macOS's prompt: the row says so and offers the way that works.
    importFrom = (args) =>
      Promise.resolve(
        args.folder === null
          ? { kind: 'notPermitted', folder: '/Users/someone/Library/Containers/org.p0deje.Maccy/Data/Library/Application Support/Maccy' }
          : { kind: 'done', report: REPORT },
      );
    const user = userEvent.setup();
    render(<ImportRow />);
    await user.click(await screen.findByRole('button', { name: 'Import from Maccy' }));

    expect(await screen.findByText(/macOS didn't let Dibs read Maccy's history/)).toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: "Choose Maccy's folder…" }));

    expect(await screen.findByText(/^Brought 20 clips from Maccy/)).toBeInTheDocument();
    expect(calls('import_choose_folder')[0]?.[1]).toMatchObject({ source: 'maccy' });
    expect(calls('import_from')[1]?.[1]).toMatchObject({ source: 'maccy', folder: expect.stringContaining('Maccy') });
  });

  it('undo asks first and says how to get them back', async () => {
    // §1.2: the first press only asks, and the question says what stays and how they come back.
    const user = userEvent.setup();
    render(<ImportRow />);
    await user.click(await screen.findByRole('button', { name: 'Import from Maccy' }));
    await user.click(await screen.findByRole('button', { name: 'Undo this import' }));

    const question = screen.getByRole('alert');
    expect(question).toHaveTextContent('Remove the 20 clips this import added?');
    expect(question).toHaveTextContent('Clips that were here before stay');
    expect(question).toHaveTextContent('for 7 days');
    expect(calls('undo_import')).toHaveLength(0);
    await user.click(screen.getByRole('button', { name: 'Cancel' }));
    expect(calls('undo_import')).toHaveLength(0);

    await user.click(screen.getByRole('button', { name: 'Undo this import' }));
    await user.click(screen.getByRole('button', { name: 'Remove' }));

    expect(calls('undo_import')[0]?.[1]).toEqual({ batch: 'b1' });
    expect(await screen.findByText(/^Removed 20 clips\. ⌘Z in the panel puts the clips back/)).toBeInTheDocument();
  });

  it('an undo that fails says so, and not that the import failed', async () => {
    invokeMock.mockImplementation((cmd: string) => {
      if (cmd === 'import_sources') return Promise.resolve(found);
      if (cmd === 'import_from') return Promise.resolve({ kind: 'done', report: REPORT });
      if (cmd === 'undo_import') return Promise.reject('database is locked');
      return Promise.reject(new Error(cmd));
    });
    const user = userEvent.setup();
    render(<ImportRow />);
    await user.click(await screen.findByRole('button', { name: 'Import from Maccy' }));
    await user.click(await screen.findByRole('button', { name: 'Undo this import' }));
    await user.click(screen.getByRole('button', { name: 'Remove' }));

    const alert = await screen.findByText(/couldn't be undone/);
    expect(alert).toHaveTextContent('Anything it removed is in Deleted items, above.');
    expect(alert).not.toHaveTextContent('Nothing was imported');
  });

  it('an undo refused while another transfer runs keeps the button, and the next press works', async () => {
    // Review I4: the refusal said "wait for it to finish" and took the Undo button away, so once
    // the export ended there was no way left to undo the import.
    let refuse = true;
    invokeMock.mockImplementation((cmd: string) => {
      if (cmd === 'import_sources') return Promise.resolve(found);
      if (cmd === 'import_from') return Promise.resolve({ kind: 'done', report: REPORT });
      if (cmd === 'undo_import') return refuse ? Promise.reject('busy') : Promise.resolve({ clips: 20, snippets: 0, keepDays: 7 });
      return Promise.reject(new Error(cmd));
    });
    const user = userEvent.setup();
    render(<ImportRow />);
    await user.click(await screen.findByRole('button', { name: 'Import from Maccy' }));
    await user.click(await screen.findByRole('button', { name: 'Undo this import' }));
    await user.click(screen.getByRole('button', { name: 'Remove' }));

    expect(await screen.findByText(/already importing or exporting/)).toBeInTheDocument();
    refuse = false;
    await user.click(screen.getByRole('button', { name: 'Undo this import' }));
    await user.click(screen.getByRole('button', { name: 'Remove' }));

    expect(await screen.findByText(/^Removed 20 clips\./)).toBeInTheDocument();
    expect(calls('undo_import')).toHaveLength(2);
  });

  it('a double click on the folder chooser opens one chooser', async () => {
    // Review M4 (bug class 5): two choosers stacked, the second import refused behind them.
    importFrom = () => Promise.resolve({ kind: 'notPermitted', folder: '/Users/someone/Library/Containers/x' });
    let choose: (v: unknown) => void = () => {};
    invokeMock.mockImplementation((cmd: string, args: Record<string, unknown> = {}) => {
      if (cmd === 'import_sources') return Promise.resolve(found);
      if (cmd === 'import_from') return importFrom(args);
      if (cmd === 'import_choose_folder') return new Promise((resolve) => (choose = resolve));
      return Promise.reject(new Error(cmd));
    });
    const user = userEvent.setup();
    render(<ImportRow />);
    await user.click(await screen.findByRole('button', { name: 'Import from Maccy' }));

    await user.dblClick(await screen.findByRole('button', { name: "Choose Maccy's folder…" }));

    expect(calls('import_choose_folder')).toHaveLength(1);
    await act(async () => choose(null));
  });

  it('the last import and its undo are still there after leaving the row', async () => {
    // Review M6: the batch lived in the row's state, so leaving Storage took Undo with it.
    const user = userEvent.setup();
    const first = render(<ImportRow />);
    await user.click(await screen.findByRole('button', { name: 'Import from Maccy' }));
    await screen.findByRole('button', { name: 'Undo this import' });
    first.unmount();

    render(<ImportRow />);

    expect(await screen.findByText(/^Brought 20 clips from Maccy/)).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Undo this import' })).toBeInTheDocument();
    expect(screen.getByText(/stays here until Dibs quits/)).toBeInTheDocument();
  });

  it('an import that ends after the row has gone is there when the row comes back, with its undo', async () => {
    // Review N1: the end was told only to the row that started it, which had gone, so the next row
    // showed nothing — and that import could no longer be undone as a batch.
    let finish: (v: unknown) => void = () => {};
    importFrom = () => new Promise((resolve) => (finish = resolve));
    const user = userEvent.setup();
    const first = render(<ImportRow />);
    await user.click(await screen.findByRole('button', { name: 'Import from Maccy' }));
    first.unmount();
    await act(async () => finish({ kind: 'done', report: { ...REPORT, batch: 'b2', added: 5, pinned: 0 } }));

    render(<ImportRow />);

    expect(await screen.findByText('Brought 5 clips from Maccy.')).toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: 'Undo this import' }));
    await user.click(screen.getByRole('button', { name: 'Remove' }));
    expect(calls('undo_import')[0]?.[1]).toEqual({ batch: 'b2' });
  });

  it('an earlier import is not shown as the last one once another has started', async () => {
    // Review N1: A done, then B started and the row left; B's end was lost, and A came back as
    // "the last import", with A's Undo, while B's could no longer be undone.
    const user = userEvent.setup();
    const first = render(<ImportRow />);
    await user.click(await screen.findByRole('button', { name: 'Import from Maccy' }));
    await screen.findByText(/^Brought 20 clips from Maccy/);
    let finish: (v: unknown) => void = () => {};
    importFrom = () => new Promise((resolve) => (finish = resolve));
    await user.click(screen.getByRole('button', { name: 'Import from Maccy' }));
    first.unmount();
    await act(async () => finish({ kind: 'done', report: { ...REPORT, batch: 'b2', added: 5, pinned: 0 } }));

    render(<ImportRow />);

    expect(await screen.findByText('Brought 5 clips from Maccy.')).toBeInTheDocument();
    expect(screen.queryByText(/^Brought 20 clips/)).toBeNull();
  });

  it('an undo that ends after the row has gone is shown as done when it comes back, with no undo left', async () => {
    // Review N1: the row came back saying "Brought 20 clips" with Undo, though they were removed.
    let finish: (v: unknown) => void = () => {};
    invokeMock.mockImplementation((cmd: string) => {
      if (cmd === 'import_sources') return Promise.resolve(found);
      if (cmd === 'import_from') return Promise.resolve({ kind: 'done', report: REPORT });
      if (cmd === 'undo_import') return new Promise((resolve) => (finish = resolve));
      return Promise.reject(new Error(cmd));
    });
    const user = userEvent.setup();
    const first = render(<ImportRow />);
    await user.click(await screen.findByRole('button', { name: 'Import from Maccy' }));
    await user.click(await screen.findByRole('button', { name: 'Undo this import' }));
    await user.click(screen.getByRole('button', { name: 'Remove' }));
    first.unmount();
    await act(async () => finish({ clips: 20, snippets: 0, keepDays: 7 }));

    render(<ImportRow />);

    expect(await screen.findByText(/^Removed 20 clips\./)).toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'Undo this import' })).toBeNull();
  });

  it('a row that comes back while an import runs shows it running, and then how it ended', async () => {
    // The end is told to the row on screen, whichever row started it.
    let finish: (v: unknown) => void = () => {};
    importFrom = () => new Promise((resolve) => (finish = resolve));
    const user = userEvent.setup();
    const first = render(<ImportRow />);
    await user.click(await screen.findByRole('button', { name: 'Import from Maccy' }));
    first.unmount();

    render(<ImportRow />);

    expect(await screen.findByText(/^Importing from Maccy…/)).toBeInTheDocument();
    expect(await screen.findByRole('button', { name: 'Import from Maccy' })).toBeDisabled();
    await act(async () => finish({ kind: 'done', report: REPORT }));
    expect(await screen.findByText(/^Brought 20 clips from Maccy/)).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Import from Maccy' })).toBeEnabled();
  });

  it('a search for other clipboard managers that fails says so and can be retried', async () => {
    // Re-review out-of-scope 3 found the raw rejection. The error was later made friendly but
    // still left the user at a dead end: the only hidden retry was to leave Storage and return.
    let attempts = 0;
    invokeMock.mockImplementation((cmd: string) => {
      if (cmd !== 'import_sources') return Promise.reject(new Error(cmd));
      attempts += 1;
      return attempts === 1
        ? Promise.reject('failed to resolve home dir: HOME is not set')
        : Promise.resolve([MACCY]);
    });
    const user = userEvent.setup();
    render(<ImportRow />);

    const alert = await screen.findByRole('alert');
    expect(alert).toHaveTextContent("Dibs couldn't look for other clipboard managers on this Mac.");
    expect(alert).not.toHaveTextContent('HOME');
    await user.click(screen.getByRole('button', { name: 'Look again' }));

    expect(await screen.findByRole('button', { name: 'Import from Maccy' })).toBeInTheDocument();
    expect(screen.queryByRole('alert')).toBeNull();
    expect(attempts).toBe(2);
  });

  it('a folder chooser that cannot be shown says so in a sentence, and how to try again', async () => {
    // Re-review out-of-scope 3: "could not show the folder chooser: …" reached the row as it was.
    importFrom = () => Promise.resolve({ kind: 'notPermitted', folder: '/Users/someone/Library/Containers/x' });
    invokeMock.mockImplementation((cmd: string, args: Record<string, unknown> = {}) => {
      if (cmd === 'import_sources') return Promise.resolve(found);
      if (cmd === 'import_from') return importFrom(args);
      if (cmd === 'import_choose_folder') return Promise.reject('could not show the folder chooser: Resource temporarily unavailable (os error 35)');
      return Promise.reject(new Error(cmd));
    });
    const user = userEvent.setup();
    render(<ImportRow />);
    await user.click(await screen.findByRole('button', { name: 'Import from Maccy' }));
    await user.click(await screen.findByRole('button', { name: "Choose Maccy's folder…" }));

    const alert = await screen.findByText(/couldn't show the folder chooser/);
    expect(alert).toHaveTextContent("Dibs couldn't show the folder chooser. Import from Maccy again to try once more.");
    expect(alert).not.toHaveTextContent('os error');
  });

  it('an import that added nothing offers no undo', async () => {
    importFrom = () => Promise.resolve({ kind: 'done', report: { ...REPORT, added: 0, pinned: 0, alreadyHere: 20 } });
    const user = userEvent.setup();
    render(<ImportRow />);
    await user.click(await screen.findByRole('button', { name: 'Import from Maccy' }));

    expect(await screen.findByText(/20 were already here/)).toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'Undo this import' })).toBeNull();
  });

  it('a refusal says why in the row', async () => {
    importFrom = () => Promise.reject('unknownLayout');
    const user = userEvent.setup();
    render(<ImportRow />);
    await user.click(await screen.findByRole('button', { name: 'Import from Maccy' }));

    expect(await screen.findByRole('alert')).toHaveTextContent("in a layout Dibs doesn't know");
  });
});
