/**
 * Settings › Sync's two lists, as a person uses them: which settings sync, chosen by their labels,
 * and which apps' clips stay here, chosen by name. Both store what they always stored — setting
 * keys, bundle ids — and are drawn through `SettingControl`, the dispatch Settings uses.
 */
import { fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { useState } from 'react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import schemaFixture from '../../fixtures/settings-schema.json';
import { SettingControl } from './SettingControl';
import { asStringList, parseSchema, type SettingDef } from './schema';
import { neverSynced } from './syncScope';

const { invokeMock } = vi.hoisted(() => ({ invokeMock: vi.fn() }));
vi.mock('../../ipc/client', () => ({
  isTauri: false,
  invoke: (cmd: string, args?: Record<string, unknown>) => invokeMock(cmd, args),
  onEvent: async () => () => {},
  emitMock: () => {},
}));

/** What `list_installed_apps` answers on this test's Mac. */
const INSTALLED = [
  { id: 'app.safari', name: 'Safari', bundleId: 'com.apple.Safari' },
  { id: 'app.slack', name: 'Slack', bundleId: 'com.tinyspeck.slackmacgap' },
  { id: 'app.terminal', name: 'Terminal', bundleId: 'com.apple.Terminal' },
  { id: 'app.textedit', name: 'TextEdit', bundleId: 'com.apple.TextEdit' },
];

beforeEach(() => {
  invokeMock.mockReset();
  invokeMock.mockImplementation(async (cmd: string) => {
    if (cmd === 'list_installed_apps') return INSTALLED;
    if (cmd === 'get_app_icon') return null;
    throw new Error(`unexpected command '${cmd}'`);
  });
});

const DEFS = parseSchema(schemaFixture);
function def(key: string): SettingDef {
  const found = DEFS.find((d) => d.key === key);
  if (!found) throw new Error(`fixture has no '${key}'`);
  return found;
}
const DEFAULTS = asStringList(def('sync.settings').default);

/** A control whose value follows its writes, as Settings' store does (optimistically). */
function renderStateful(target: SettingDef, initial: unknown) {
  const onChange = vi.fn();
  function Harness() {
    const [value, setValue] = useState<unknown>(initial);
    return (
      <>
        <span id="lbl">{target.label}</span>
        <SettingControl
          def={target}
          value={value}
          controlId="ctl"
          labelId="lbl"
          defs={DEFS}
          onChange={(next) => {
            onChange(next);
            setValue(next);
          }}
        />
      </>
    );
  }
  render(<Harness />);
  return { onChange, user: userEvent.setup() };
}

describe('Settings that sync', () => {
  const offered = DEFS.filter((d) => !neverSynced(d.key)).length - 1; // the pair is one choice

  it('says how many sync, folded, and that these are the defaults', () => {
    renderStateful(def('sync.settings'), DEFAULTS);
    expect(screen.getByText(`${DEFAULTS.length - 1} of ${offered} settings sync (the defaults).`)).toBeInTheDocument();
    expect(screen.queryByRole('checkbox')).not.toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'Use the defaults' })).not.toBeInTheDocument();
    // Never the keys themselves, and no field to type one into.
    expect(screen.queryByText('clipboard.searchMode')).not.toBeInTheDocument();
    expect(screen.queryByRole('textbox', { name: /^Add to/ })).not.toBeInTheDocument();
  });

  it('lists the settings by their labels, by section, and stores their keys', async () => {
    const { onChange, user } = renderStateful(def('sync.settings'), DEFAULTS);
    await user.click(screen.getByRole('button', { name: 'Choose…' }));

    const appearance = screen.getByRole('group', { name: 'Appearance' });
    expect(within(appearance).getByRole('checkbox', { name: 'Text size' })).toBeChecked();
    expect(within(appearance).getByRole('checkbox', { name: 'Preview width' })).not.toBeChecked();
    expect(screen.getByRole('checkbox', { name: 'Date format for {date}' })).toBeChecked();

    await user.click(screen.getByRole('checkbox', { name: 'Show menu bar icon' }));
    expect(onChange).toHaveBeenLastCalledWith([...DEFAULTS, 'general.showInStatusBar']);
    await user.click(screen.getByRole('checkbox', { name: 'Text size' }));
    expect(onChange).toHaveBeenLastCalledWith([...DEFAULTS.filter((k) => k !== 'appearance.textSize'), 'general.showInStatusBar']);
  });

  it('never offers a setting that never syncs', async () => {
    const { user } = renderStateful(def('sync.settings'), DEFAULTS);
    await user.click(screen.getByRole('button', { name: 'Choose…' }));
    const labels = screen.getAllByRole('checkbox').map((box) => box.closest('label')!.textContent ?? '');
    for (const d of DEFS.filter((x) => neverSynced(x.key))) {
      expect(labels.some((l) => l === d.label || l.startsWith(`${d.label} —`))).toBe(false);
    }
    // By name, the families the tooltip lists: a hotkey, Ask, the shell, launch at login, sync's own.
    for (const name of ['Launch at login', 'Open clipboard history', 'Turn on Ask AI', 'Run shell commands from the field with !', 'Sync across your Macs', 'Vault folder']) {
      expect(screen.queryByRole('checkbox', { name })).not.toBeInTheDocument();
    }
    expect(screen.getAllByRole('checkbox')).toHaveLength(offered);
    expect(screen.queryByRole('group', { name: 'Hotkeys' })).not.toBeInTheDocument();
  });

  it('turns the ignored apps and their allowlist switch on and off together', async () => {
    const { onChange, user } = renderStateful(def('sync.settings'), DEFAULTS);
    await user.click(screen.getByRole('button', { name: 'Choose…' }));
    const pair = screen.getByRole('checkbox', { name: /^Never capture from these applications — with “Treat the list as an allowlist instead”/ });
    expect(pair).toBeChecked();
    expect(screen.queryByRole('checkbox', { name: 'Treat the list as an allowlist instead' })).not.toBeInTheDocument();

    await user.click(pair);
    const off = onChange.mock.lastCall![0] as string[];
    expect(off).not.toContain('clipboard.ignoredApps');
    expect(off).not.toContain('clipboard.ignoredAppsInverted');
    await user.click(pair);
    const on = onChange.mock.lastCall![0] as string[];
    expect(on).toContain('clipboard.ignoredApps');
    expect(on).toContain('clipboard.ignoredAppsInverted');
  });

  it('keeps entries it does not offer, and Use the defaults puts the shipped list back', async () => {
    const { onChange, user } = renderStateful(def('sync.settings'), ['hotkey.pin', 'some.futureKey', 'appearance.textSize']);
    expect(screen.getByText(`1 of ${offered} settings syncs.`)).toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: 'Choose…' }));
    await user.click(screen.getByRole('checkbox', { name: 'Text size' }));
    expect(onChange).toHaveBeenLastCalledWith(['hotkey.pin', 'some.futureKey']);

    await user.click(screen.getByRole('button', { name: 'Use the defaults' }));
    expect(onChange).toHaveBeenLastCalledWith(DEFAULTS);
    expect(screen.queryByRole('button', { name: 'Use the defaults' })).not.toBeInTheDocument();
  });

  it('finds a setting by its label', async () => {
    const { user } = renderStateful(def('sync.settings'), DEFAULTS);
    await user.click(screen.getByRole('button', { name: 'Choose…' }));
    await user.type(screen.getByRole('searchbox', { name: 'Find a setting' }), 'tab strip');
    expect(screen.getAllByRole('checkbox')).toHaveLength(1);
    expect(screen.getByRole('checkbox', { name: 'Show the tab strip above the search field' })).toBeInTheDocument();
    await user.clear(screen.getByRole('searchbox', { name: 'Find a setting' }));
    await user.type(screen.getByRole('searchbox', { name: 'Find a setting' }), 'hotkey');
    expect(screen.queryByRole('checkbox')).not.toBeInTheDocument();
    expect(screen.getByText('No setting that can sync matches “hotkey”.')).toBeInTheDocument();
  });
});

describe('Never sync clips from these apps', () => {
  it('shows each stored bundle id as its app, and one no app here declares as the id', async () => {
    renderStateful(def('sync.excludeApps'), ['com.apple.Terminal', 'com.example.gone']);
    expect(await screen.findByText('Terminal')).toBeInTheDocument();
    expect(screen.getByText('com.example.gone')).toBeInTheDocument();
    expect(screen.queryByText('com.apple.Terminal')).not.toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Remove Terminal' })).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Remove com.example.gone' })).toBeInTheDocument();
  });

  it('finds an app on this Mac by name and stores its bundle id', async () => {
    const { onChange, user } = renderStateful(def('sync.excludeApps'), []);
    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith('list_installed_apps', undefined));
    await user.type(screen.getByRole('textbox', { name: 'Add to Never sync clips from these apps' }), 'te');
    const picks = await screen.findByRole('list', { name: 'Apps on this Mac' });
    // Names that start with it first.
    expect(within(picks).getAllByRole('button').map((b) => b.textContent)).toEqual(['Terminal', 'TextEdit']);
    await user.click(within(picks).getByRole('button', { name: 'Terminal' }));
    expect(onChange).toHaveBeenLastCalledWith(['com.apple.Terminal']);
    // Chosen, it leaves the matches and joins the list, by name.
    expect(within(picks).queryByRole('button', { name: 'Terminal' })).not.toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Remove Terminal' })).toBeInTheDocument();
  });

  it('adds the app named on ↵, and refuses a name no app here has', async () => {
    const { onChange, user } = renderStateful(def('sync.excludeApps'), []);
    await waitFor(() => expect(invokeMock).toHaveBeenCalled());
    const field = screen.getByRole('textbox', { name: 'Add to Never sync clips from these apps' });
    await user.type(field, 'slack');
    await screen.findByRole('list', { name: 'Apps on this Mac' });
    await user.keyboard('{Enter}');
    expect(onChange).toHaveBeenLastCalledWith(['com.tinyspeck.slackmacgap']);
    expect(field).toHaveValue('');

    await user.type(field, 'Word{Enter}');
    expect(onChange).toHaveBeenCalledTimes(1);
    expect(screen.getByRole('alert')).toHaveTextContent('No app on this Mac is called “Word”');
    // An id is still taken as typed: an app on another Mac.
    await user.clear(field);
    await user.type(field, 'com.microsoft.Word{Enter}');
    expect(onChange).toHaveBeenLastCalledWith(['com.tinyspeck.slackmacgap', 'com.microsoft.Word']);
  });

  it('adds one app for a double-click, though the next one moves under the pointer', async () => {
    const { onChange, user } = renderStateful(def('sync.excludeApps'), []);
    await waitFor(() => expect(invokeMock).toHaveBeenCalled());
    await user.type(screen.getByRole('textbox', { name: 'Add to Never sync clips from these apps' }), 'te');
    const picks = await screen.findByRole('list', { name: 'Apps on this Mac' });
    fireEvent.click(within(picks).getByRole('button', { name: 'Terminal' }), { detail: 1 });
    // TextEdit is where Terminal was, and takes the double-click's second click.
    fireEvent.click(within(picks).getByRole('button', { name: 'TextEdit' }), { detail: 2 });
    expect(onChange).toHaveBeenCalledTimes(1);
    expect(onChange).toHaveBeenLastCalledWith(['com.apple.Terminal']);
  });

  it('says so when the apps cannot be listed, and still takes an id', async () => {
    invokeMock.mockImplementation(async (cmd: string) => {
      if (cmd === 'list_installed_apps') throw 'the search paths could not be read';
      return null;
    });
    const { onChange, user } = renderStateful(def('sync.excludeApps'), []);
    expect(await screen.findByText(/The apps on this Mac could not be listed: the search paths could not be read/)).toBeInTheDocument();
    const field = screen.getByRole('textbox', { name: 'Add to Never sync clips from these apps' });
    // Nothing is known about what is here, so a name is not said to be missing from it.
    await user.type(field, 'Terminal{Enter}');
    expect(screen.getByRole('alert')).toHaveTextContent('“Terminal” is not a bundle id');
    expect(onChange).not.toHaveBeenCalled();
    await user.clear(field);
    await user.type(field, 'com.apple.Terminal{Enter}');
    expect(onChange).toHaveBeenLastCalledWith(['com.apple.Terminal']);
  });

  it('draws an id as its app whatever its case, as sync matches it, and does not offer it again', async () => {
    // Sync matches excluded apps ignoring case, as capture does (`sync::local::Policy::excludes_app`):
    // a hand-typed lowercase id is Terminal there, so it is drawn as Terminal and not listed to add.
    const { user } = renderStateful(def('sync.excludeApps'), ['com.apple.terminal']);
    expect(await screen.findByRole('button', { name: 'Remove Terminal' })).toBeInTheDocument();
    await user.type(screen.getByRole('textbox', { name: 'Add to Never sync clips from these apps' }), 'term');
    const picks = screen.queryByRole('list', { name: 'Apps on this Mac' });
    expect(picks === null || within(picks).queryByRole('button', { name: 'Terminal' }) === null).toBe(true);
  });

  it('draws an id as its app whatever its case for the ignored apps, which capture matches so', async () => {
    renderStateful(def('clipboard.ignoredApps'), ['com.apple.terminal']);
    expect(await screen.findByRole('button', { name: 'Remove Terminal' })).toBeInTheDocument();
  });

  it('is the same control as the ignored apps', async () => {
    const { onChange, user } = renderStateful(def('clipboard.ignoredApps'), []);
    await waitFor(() => expect(invokeMock).toHaveBeenCalled());
    await user.type(screen.getByRole('textbox', { name: 'Add to Never capture from these applications' }), 'saf');
    await screen.findByRole('list', { name: 'Apps on this Mac' });
    await user.keyboard('{Enter}');
    expect(onChange).toHaveBeenLastCalledWith(['com.apple.Safari']);
  });
});
