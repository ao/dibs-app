/**
 * Settings › Privacy opens with what Dibs does with a copied password (DIBS-M84 criteria 1, 3,
 * 4, 6): a statement above every control, the four routes it cannot tell on screen with nothing
 * to open, and a failure to load said where the statement would be.
 */
import { render, screen, within } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import schemaFixture from '../../fixtures/settings-schema.json';
import facts from '../../fixtures/privacy-facts.json';
import SettingsSurface from './SettingsSurface';
import { PrivacyStatement } from './PrivacyStatement';

const { invokeMock } = vi.hoisted(() => ({ invokeMock: vi.fn() }));

vi.mock('../../ipc/client', () => ({
  isTauri: false,
  invoke: (cmd: string, args?: Record<string, unknown>) => invokeMock(cmd, args),
  onEvent: async () => () => {},
  emitMock: () => {},
}));

let privacy: () => Promise<unknown>;

beforeEach(() => {
  privacy = () => Promise.resolve(structuredClone(facts));
  invokeMock.mockReset();
  invokeMock.mockImplementation((cmd: string) => {
    switch (cmd) {
      case 'get_settings_schema':
        return Promise.resolve(schemaFixture);
      case 'get_settings':
        return Promise.resolve({});
      case 'privacy_facts':
        return privacy();
      case 'deleted_items':
        return Promise.resolve({ count: 0, bytes: 0, keepDays: 7, boards: 0, snippets: 0 });
      case 'screenshots_stored_twice':
        return Promise.resolve({ clips: 0, bytes: 0, hidden: 0, kept: 0, keptBytes: 0 });
      case 'list_installed_apps':
        return Promise.resolve([]);
      case 'get_app_icon':
        return Promise.resolve(null);
      case 'ask_on_device_status':
        return Promise.resolve({ state: 'appleIntelligenceOff', reason: null, title: '', detail: '', askOn: false, appleChosen: false, canOpenSettings: false, notice: null });
      default:
        return Promise.reject(new Error(`unexpected command '${cmd}'`));
    }
  });
});

const firstPrivacyControl = (schemaFixture as { section: string; label: string }[]).find((d) => d.section === 'Privacy')!;

async function openPrivacy() {
  render(<SettingsSurface initialPane="Privacy" />);
  await screen.findByText(firstPrivacyControl.label);
  return screen.findByRole('group', { name: /what dibs does with a password/i });
}

describe('Settings › Privacy', () => {
  it('the Privacy pane names the four routes a password still reaches, with no disclosure to open', async () => {
    const statement = await openPrivacy();
    const routes = within(statement).getAllByRole('listitem');
    expect(routes).toHaveLength(4);
    const listed = within(statement).getByRole('list').textContent ?? '';
    for (const word of ['Passwords', 'browser extension', 'dictation', 'read aloud']) {
      expect(listed.split(word).length - 1, word).toBe(1);
    }
    expect(within(statement).queryByRole('button', { name: /^About/ })).toBeNull();
    expect(statement).toHaveTextContent('They are not encrypted');
    expect(statement).toHaveTextContent('Your own lists below are empty.');
  });

  it('the statement sits above the privacy controls', async () => {
    const statement = await openPrivacy();
    const control = screen.getByText(firstPrivacyControl.label);
    expect(statement.compareDocumentPosition(control) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  });

  it('a failure to load the facts is said where the statement would be', async () => {
    privacy = () => Promise.reject(new Error('the facts are not there'));
    render(<PrivacyStatement values={{}} />);
    expect(await screen.findByText('Dibs could not load this list: the facts are not there')).toBeInTheDocument();
  });
});
