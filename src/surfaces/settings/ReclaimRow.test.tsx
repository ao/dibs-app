/**
 * Settings › Storage › Screenshots stored twice: the user's decision of 2026-10-15 — offered here,
 * never automatic, asking first — over `store::reclaim`.
 */
import { render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { ReclaimRow, reclaimedSummary, storedTwiceSummary } from './ReclaimRow';

const { invokeMock } = vi.hoisted(() => ({ invokeMock: vi.fn() }));

vi.mock('../../ipc/client', () => ({
  isTauri: false,
  invoke: (cmd: string, args?: Record<string, unknown>) => invokeMock(cmd, args),
  onEvent: async () => () => {},
  emitMock: () => {},
}));

const MiB = 1024 * 1024;
type Twice = { clips: number; bytes: number; hidden: number; kept: number; keptBytes: number };
let twice: Twice;
let outcome: { clips: number; bytes: number; hidden: number; kept: number; skipped: number };
const NONE: Twice = { clips: 0, bytes: 0, hidden: 0, kept: 0, keptBytes: 0 };

beforeEach(() => {
  twice = { ...NONE, clips: 83, bytes: 1_600 * MiB };
  outcome = { clips: 80, bytes: 1_550 * MiB, hidden: 0, kept: 3, skipped: 0 };
  invokeMock.mockReset();
  invokeMock.mockImplementation((cmd: string) => {
    switch (cmd) {
      case 'screenshots_stored_twice':
        return Promise.resolve({ ...twice });
      case 'reclaim_screenshots': {
        // What `store::reclaim` leaves: the three it kept are still stored twice, as kept.
        twice = { ...NONE, kept: 3, keptBytes: 50 * MiB };
        return Promise.resolve({ ...outcome });
      }
      default:
        return Promise.reject(new Error(`unexpected command '${cmd}'`));
    }
  });
});

const calls = (cmd: string) => invokeMock.mock.calls.filter(([c]) => c === cmd);

describe('the screenshots-stored-twice row', () => {
  it('says how many and how much, as an upper bound', async () => {
    render(<ReclaimRow />);
    expect(await screen.findByText(/^83 screenshots are stored twice/)).toHaveTextContent(
      'rebuild the TIFF when you paste',
    );
    // "Up to": the check decides clip by clip, so the button promises only the most it can do.
    expect(screen.getByRole('button', { name: 'Reclaim up to 1.6 GiB' })).toBeInTheDocument();
  });

  it('asks first, says pasting is unchanged and what cannot be put back, and Cancel does nothing', async () => {
    // §1.2: the files go for good, so the first press only asks.
    const user = userEvent.setup();
    render(<ReclaimRow />);
    await user.click(await screen.findByRole('button', { name: /^Reclaim up to/ }));

    const warning = screen.getByRole('alert');
    expect(warning).toHaveTextContent('pasting it is unchanged');
    expect(warning).toHaveTextContent('cannot be put back');
    expect(warning).toHaveTextContent('same pixels, colour profile and size');
    // As the preview says it: the one thing a rebuilt TIFF lacks is macOS's Exif comment.
    expect(warning).toHaveTextContent('carries no “Screenshot” comment where macOS wrote one');
    expect(calls('reclaim_screenshots')).toHaveLength(0);
    await user.click(screen.getByRole('button', { name: 'Cancel' }));
    expect(calls('reclaim_screenshots')).toHaveLength(0);
    expect(await screen.findByRole('button', { name: /^Reclaim up to/ })).toBeInTheDocument();
  });

  it('reclaims on the second press and says what it did, kept ones included', async () => {
    const user = userEvent.setup();
    render(<ReclaimRow />);
    await user.click(await screen.findByRole('button', { name: /^Reclaim up to/ }));
    await user.click(screen.getByRole('button', { name: 'Reclaim' }));

    // The verifier's finding 3: this said "3 kept both … No screenshot is stored twice." The three
    // are stored twice still, and the row says so.
    const status = await screen.findByText(/^Reclaimed 1\.5 GiB from 80 screenshots\. 3 screenshots kept both/);
    expect(status).toHaveTextContent('3 screenshots keep both their PNG and their TIFF (50 MiB)');
    expect(status).not.toHaveTextContent('No screenshot is stored twice');
    expect(calls('reclaim_screenshots')).toHaveLength(1);
    expect(screen.queryByRole('button')).toBeNull();
  });

  it('draws no button when nothing is stored twice', async () => {
    // A button that could only reclaim nothing is a control that silently does nothing (§1.1).
    twice = { ...NONE };
    render(<ReclaimRow />);
    expect(await screen.findByText('No screenshot is stored twice.')).toBeInTheDocument();
    expect(screen.queryByRole('button')).toBeNull();
  });

  it('says so when the count cannot be read, rather than claiming there is nothing', async () => {
    invokeMock.mockImplementation(() => Promise.reject(new Error('database is locked')));
    render(<ReclaimRow />);
    expect(await screen.findByRole('alert')).toHaveTextContent('database is locked');
    expect(screen.queryByText('No screenshot is stored twice.')).toBeNull();
  });

  it('names every outcome the reclaim had, and only those', () => {
    expect(reclaimedSummary({ clips: 1, bytes: 17 * MiB, hidden: 0, kept: 0, skipped: 0 })).toBe(
      'Reclaimed 17 MiB from 1 screenshot.',
    );
    expect(reclaimedSummary({ clips: 1, bytes: 17 * MiB, hidden: 2, kept: 0, skipped: 0 })).toBe(
      'Reclaimed 17 MiB from 1 screenshot and 2 hidden clips.',
    );
    expect(reclaimedSummary({ clips: 0, bytes: 0, hidden: 0, kept: 2, skipped: 1 })).toBe(
      'Nothing was reclaimed. 2 screenshots kept both, because the TIFF is not exactly what Dibs rebuilds from the PNG. 1 screenshot could not be checked and was left as it is.',
    );
  });

  it('counts hidden clips and never sizes them', () => {
    // `DIBS-111`: a size is a fact about the content. A history whose one screenshot stored twice
    // is hidden printed its TIFF's size in "up to X".
    expect(storedTwiceSummary({ ...NONE, hidden: 1 })).toBe(
      '1 hidden clip is stored as a PNG and as a TIFF of the same picture; the size is not shown. Dibs can keep only the PNG and rebuild the TIFF when you paste.',
    );
    expect(storedTwiceSummary({ ...NONE, clips: 2, bytes: 3 * MiB, hidden: 1 })).toContain(
      'and so is 1 hidden clip, whose size is not shown',
    );
  });

  it('offers to reclaim hidden clips without naming a size, and only what a check has not ruled on', async () => {
    twice = { ...NONE, hidden: 2 };
    render(<ReclaimRow />);
    expect(await screen.findByRole('button', { name: 'Reclaim' })).toBeInTheDocument();
  });

  it('says screenshots the check kept are still stored twice, and offers nothing for them', async () => {
    twice = { ...NONE, kept: 95, keptBytes: 1_600 * MiB };
    render(<ReclaimRow />);
    expect(await screen.findByText(/^95 screenshots keep both their PNG and their TIFF \(1\.6 GiB\)/)).toBeInTheDocument();
    expect(screen.queryByRole('button')).toBeNull();
  });
});
