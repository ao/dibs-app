/**
 * Calendars and Reminders on the Permissions pane: what macOS says, in the pane's five words and
 * no sixth, and System Settings offered only where it is the way — after a no.
 *
 * The pane asks `agenda_access`, which never prompts (`agenda::Agenda::access`); the prompt is the
 * first ↵ on a calendar row's, and only that.
 */
import { render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { beforeEach, describe, expect, it, vi } from 'vitest';

const invokeMock = vi.fn();
vi.mock('../../../ipc/client', () => ({
  isTauri: false,
  invoke: (cmd: string, args?: Record<string, unknown>) => invokeMock(cmd, args),
  onEvent: async () => () => {},
  emitMock: () => {},
}));

import { PermissionsPane } from '../../settings/PermissionsPane';
import type { AgendaAccessReport } from './agendaIpc';

let access: AgendaAccessReport | Error = { events: 'notDetermined', reminders: 'notDetermined' };

beforeEach(() => {
  access = { events: 'notDetermined', reminders: 'notDetermined' };
  invokeMock.mockReset();
  invokeMock.mockImplementation((cmd: string) => {
    switch (cmd) {
      case 'permissions_state':
        return Promise.resolve({ accessibility: true, pasteboardGated: false, osVersion: '26.6' });
      case 'paste_readiness':
        return Promise.resolve({ accessibility: true, layoutWithoutV: null });
      case 'agenda_access':
        return access instanceof Error ? Promise.reject(access) : Promise.resolve(access);
      case 'open_privacy_pane':
        return Promise.resolve(undefined);
      default:
        return Promise.reject(new Error(`unexpected command '${cmd}'`));
    }
  });
});

function row(title: string): HTMLElement {
  const found = screen.getByText(title).closest('.dibs-perm-row');
  if (!(found instanceof HTMLElement)) throw new Error(`no row titled ${title}`);
  return found;
}

const stateOf = (title: string) => within(row(title)).getByText(/./, { selector: '.dibs-perm-state' }).textContent;

describe('Calendars and Reminders on the Permissions pane', () => {
  it('never asked reads Optional, says macOS asks on first use, and offers no System Settings button', async () => {
    render(<PermissionsPane />);
    await waitFor(() => expect(stateOf('Calendars')).toBe('Optional'));
    expect(stateOf('Reminders')).toBe('Optional');
    expect(row('Calendars').textContent).toContain('macOS asks the first time you use it');
    expect(within(row('Calendars')).queryAllByRole('button')).toHaveLength(0);
    // The pane read the status and asked nothing: there is no prompting command to call.
    expect(invokeMock.mock.calls.map(([cmd]) => cmd)).not.toContain('agenda_run');
  });

  it('allowed reads Granted, with what it is used for', async () => {
    access = { events: 'fullAccess', reminders: 'fullAccess' };
    render(<PermissionsPane />);
    await waitFor(() => expect(stateOf('Calendars')).toBe('Granted'));
    expect(row('Reminders').textContent).toContain('remind me at 5');
  });

  it('a no reads Not granted and opens System Settings at that pane, and only there', async () => {
    access = { events: 'denied', reminders: 'fullAccess' };
    const user = userEvent.setup();
    render(<PermissionsPane />);
    await waitFor(() => expect(stateOf('Calendars')).toBe('Not granted'));
    await user.click(within(row('Calendars')).getByRole('button', { name: 'Open System Settings' }));
    expect(invokeMock).toHaveBeenCalledWith('open_privacy_pane', { pane: 'calendars' });
    expect(within(row('Reminders')).queryAllByRole('button')).toHaveLength(0);
  });

  it('a restriction is Not granted with no button, because System Settings is not where it changes', async () => {
    access = { events: 'restricted', reminders: 'restricted' };
    render(<PermissionsPane />);
    await waitFor(() => expect(stateOf('Reminders')).toBe('Not granted'));
    expect(row('Reminders').textContent).toContain('not Dibs');
    expect(within(row('Reminders')).queryAllByRole('button')).toHaveLength(0);
  });

  it('a calendar too busy to answer reads Checking…, never a denial', async () => {
    access = new Error('Calendar is still answering the last request.');
    render(<PermissionsPane />);
    await waitFor(() => expect(stateOf('Accessibility')).toBe('Granted'));
    expect(stateOf('Calendars')).toBe('Checking…');
  });
});
