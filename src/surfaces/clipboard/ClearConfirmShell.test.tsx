import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { beforeEach, expect, it, vi } from 'vitest';
import { ClearConfirm } from './ClearConfirm';
import { defaultFakeSettings, fake, resetFake, callsTo } from './testing';

vi.mock('../../ipc/client', () => import('./testing'));

beforeEach(() => {
  resetFake();
  fake.settings = defaultFakeSettings();
});

it('offers a separately confirmed shell-history reset and says what it removed', async () => {
  // A damaged or newer commands.db can prevent clip erases from cleaning derived output. The
  // Clear sheet must offer a way out that does not also destroy the clipboard history, and the
  // destructive reset needs its own fresh confirmation.
  render(<ClearConfirm onConfirm={() => {}} onErase={() => {}} onCancel={() => {}} keepDays={7} />);

  fireEvent.click(screen.getByRole('button', { name: 'Reset shell history…' }));
  expect(await screen.findByText('Reset shell history?')).toBeInTheDocument();
  expect(screen.getByText(/Every saved command and its output is permanently removed/)).toBeInTheDocument();
  expect(screen.getByText(/Any command Dibs is still running is stopped/)).toBeInTheDocument();

  fireEvent.click(screen.getByRole('button', { name: 'Reset shell history for good' }));
  await waitFor(() => expect(screen.getByText('Shell history was reset. Your clips were not changed.')).toBeInTheDocument());
});

it('rejects a reset click whose pointer press began before the warning rendered', async () => {
  // The second press of one double-click can be queued while the first click replaces this sheet.
  // Its pointer timestamp still belongs to the pre-warning state and cannot be fresh consent.
  render(<ClearConfirm onConfirm={() => {}} onErase={() => {}} onCancel={() => {}} keepDays={7} />);

  fireEvent.click(screen.getByRole('button', { name: 'Reset shell history…' }));
  const confirm = await screen.findByRole('button', { name: 'Reset shell history for good' });
  const queued = new MouseEvent('pointerdown', { bubbles: true });
  Object.defineProperty(queued, 'timeStamp', { value: 1 });
  fireEvent(confirm, queued);
  fireEvent.click(confirm);

  expect(callsTo('reset_shell_history')).toHaveLength(0);
});
