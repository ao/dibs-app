import { render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { DoubleTapStatus as Status } from '@dibs/api';

const invokeMock = vi.fn();
vi.mock('../../ipc/client', () => ({ invoke: (...args: unknown[]) => invokeMock(...args) }));

import { DoubleTapStatus, doubleTapSentence } from './DoubleTapStatus';

const on: Status = { enabled: true, accessibility: true, watching: true, keyboardProtected: false };

describe('doubleTapSentence', () => {
  it('says nothing when the setting is off', () => {
    expect(doubleTapSentence({ ...on, enabled: false }, '⌃⌘V')).toBeNull();
  });

  it('names the missing grant before anything else, because nothing else can work without it', () => {
    const said = doubleTapSentence({ ...on, accessibility: false, watching: false, keyboardProtected: true }, '⌃⌘V');
    expect(said?.tone).toBe('waiting');
    expect(said?.text).toMatch(/^Waiting for Accessibility/);
  });

  it('says it is starting between the grant and the monitors', () => {
    expect(doubleTapSentence({ ...on, watching: false }, '⌃⌘V')?.text).toMatch(/^Starting/);
  });

  it('names the chord that still works while the keyboard is protected', () => {
    const said = doubleTapSentence({ ...on, keyboardProtected: true }, '⇧⌘M');
    expect(said?.tone).toBe('paused');
    expect(said?.text).toContain('⇧⌘M still works.');
  });

  it('does not name a chord the user has cleared', () => {
    expect(doubleTapSentence({ ...on, keyboardProtected: true }, null)?.text).toContain(
      'Your shortcut still works.',
    );
  });

  it('confirms it is on when it is', () => {
    expect(doubleTapSentence(on, '⌃⌘V')).toEqual({
      text: 'On. Tap either ⌘ key twice, quickly, from any app.',
      tone: 'ok',
    });
  });
});

describe('DoubleTapStatus', () => {
  beforeEach(() => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    invokeMock.mockReset();
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  it('offers Permissions while it waits for Accessibility, and notices the grant without a reopen', async () => {
    invokeMock.mockResolvedValue({ ...on, accessibility: false, watching: false });
    const onShowPermissions = vi.fn();
    render(<DoubleTapStatus values={{}} onShowPermissions={onShowPermissions} />);

    expect(await screen.findByText(/^Waiting for Accessibility/)).toBeInTheDocument();
    await userEvent.setup({ advanceTimers: vi.advanceTimersByTime }).click(
      screen.getByRole('button', { name: 'Open Permissions' }),
    );
    expect(onShowPermissions).toHaveBeenCalled();

    // Granted in System Settings: the next poll says so.
    invokeMock.mockResolvedValue(on);
    await vi.advanceTimersByTimeAsync(2100);
    expect(await screen.findByText(/^On\./)).toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'Open Permissions' })).not.toBeInTheDocument();
  });

  it('names the configured chord when paused', async () => {
    invokeMock.mockResolvedValue({ ...on, keyboardProtected: true });
    render(
      <DoubleTapStatus values={{ 'hotkey.surface.clipboard': 'CmdOrCtrl+Ctrl+V' }} onShowPermissions={vi.fn()} />,
    );
    expect(await screen.findByText(/⌃⌘V still works\./)).toBeInTheDocument();
  });

  it('draws nothing when the setting is off', async () => {
    invokeMock.mockResolvedValue({ ...on, enabled: false });
    const { container } = render(<DoubleTapStatus values={{}} onShowPermissions={vi.fn()} />);
    await vi.advanceTimersByTimeAsync(10);
    expect(container).toBeEmptyDOMElement();
  });

  it('stops asking once it is gone', async () => {
    invokeMock.mockResolvedValue(on);
    const { unmount } = render(<DoubleTapStatus values={{}} onShowPermissions={vi.fn()} />);
    await screen.findByText(/^On\./);
    unmount();
    const calls = invokeMock.mock.calls.length;
    await vi.advanceTimersByTimeAsync(6000);
    expect(invokeMock.mock.calls.length).toBe(calls);
  });
});

describe('the two doubles answer double_tap_status alike', () => {
  it('agrees with src/ipc/mock.ts, and both follow the grant and the setting', async () => {
    const { mockInvoke, __setAccessibilityGranted } = await import('../../ipc/mock');
    const { fake, invoke: fakeInvoke, resetFake } = await import('../clipboard/testing');
    resetFake();
    expect(await fakeInvoke<Status>('double_tap_status', {})).toEqual(
      await mockInvoke<Status>('double_tap_status', {}),
    );
    expect(await fakeInvoke<Status>('double_tap_status', {})).toEqual(on);

    fake.accessibilityGranted = false;
    __setAccessibilityGranted(false);
    expect(await fakeInvoke<Status>('double_tap_status', {})).toEqual(
      await mockInvoke<Status>('double_tap_status', {}),
    );
    __setAccessibilityGranted(true);
  });
});
