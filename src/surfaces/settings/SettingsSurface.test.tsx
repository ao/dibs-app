/**
 * The surface, driven by the real schema fixture and a stubbed IPC boundary.
 *
 * The stub is the boundary (`src/ipc/client`), not the mock backend, so a test
 * can make `set_setting` reject exactly the way the Rust validator does — which
 * is the only way to prove the error lands next to the control instead of in a
 * toast, or nowhere.
 */
import { fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import schemaFixture from '../../fixtures/settings-schema.json';
import { SECTION_ORDER } from './schema';
import SettingsSurface from './SettingsSurface';

const { invokeMock } = vi.hoisted(() => ({ invokeMock: vi.fn() }));

vi.mock('../../ipc/client', () => ({
  isTauri: false,
  invoke: (cmd: string, args?: Record<string, unknown>) => invokeMock(cmd, args),
  onEvent: async () => () => {},
  emitMock: () => {},
}));

/** What `list_ai_providers` answers: one provider with a key, one without. */
const PROVIDERS = [
  {
    id: 'anthropic',
    name: 'Anthropic',
    configured: true,
    keyStored: true,
    requiresKey: true,
    local: false,
    endpointObjection: null,
    models: [{ id: 'claude-sonnet-5', label: 'Sonnet 5', local: false }],
    error: null,
  },
  {
    id: 'gemini',
    name: 'Google Gemini',
    configured: false,
    keyStored: false,
    requiresKey: true,
    local: false,
    endpointObjection: null,
    models: [],
    error: null,
  },
];

/** This Mac as the owner's is: Apple Intelligence switched off, and so Ask off. */
const AI_INTELLIGENCE_OFF = {
  state: 'appleIntelligenceOff',
  reason: 'appleIntelligenceNotEnabled',
  title: 'Apple Intelligence is off',
  detail:
    'Turn it on in System Settings › Apple Intelligence & Siri and Ask turns on by itself, answered on this Mac. Or add an API key, or use a local model.',
  askOn: false,
  appleChosen: false,
  canOpenSettings: true,
  notice: null,
};

/** `set_setting` resolves unless a test hands back a rejection. */
let setSetting: (key: string, value: unknown) => Promise<void>;

/** Stored overrides `get_settings` reports. Empty means "everything default". */
let stored: Record<string, unknown>;

beforeEach(() => {
  stored = {};
  setSetting = async () => {};
  invokeMock.mockReset();
  invokeMock.mockImplementation((cmd: string, args?: Record<string, unknown>) => {
    switch (cmd) {
      case 'get_settings_schema':
        return Promise.resolve(schemaFixture);
      case 'get_settings':
        return Promise.resolve(stored);
      case 'set_setting':
        return setSetting(String(args?.key), args?.value);
      // Storage's deleted-items row reads the window on mount (`DeletedItemsRow`).
      case 'deleted_items':
        return Promise.resolve({ count: 0, bytes: 0, keepDays: 7, boards: 0, snippets: 0 });
      // And the screenshots stored twice (`ReclaimRow`).
      case 'screenshots_stored_twice':
        return Promise.resolve({ clips: 0, bytes: 0, hidden: 0, kept: 0, keptBytes: 0 });
      // And the other clipboard managers on this Mac (`ImportRow`): none, so it draws no button.
      case 'import_sources':
        return Promise.resolve([]);
      // Ask's provider list reads the catalogue once Ask AI is on (`AiProviders`).
      case 'list_ai_providers':
        return Promise.resolve(PROVIDERS);
      // How Apple's on-device model stands — read with Ask off too, and never refused by Rust.
      case 'ask_on_device_status':
        return Promise.resolve(AI_INTELLIGENCE_OFF);
      // The apps on this Mac, for the two lists of bundle ids (`AppListEditor`), and their icons.
      case 'list_installed_apps':
        return Promise.resolve([{ id: 'app.terminal', name: 'Terminal', bundleId: 'com.apple.Terminal' }]);
      case 'get_app_icon':
        return Promise.resolve(null);
      default:
        return Promise.reject(new Error(`unexpected command '${cmd}'`));
    }
  });
});

/**
 * Render, wait for the schema, and land on a section of preferences.
 *
 * The sidebar now leads with Tour and Permissions — neither is a list of settings, and
 * on a first run they matter more than any preference does. So the tests below, which
 * are about *preferences*, ask for `General` explicitly rather than relying on whatever
 * happens to be first. `initialPane` is the same door Rust uses.
 */
async function open() {
  const user = userEvent.setup();
  render(<SettingsSurface initialPane="General" />);
  await screen.findByRole('tab', { name: 'General' });
  // And then for the settings themselves, which is the part that was racing.
  //
  // The tab strip is drawn from the static schema, so it appears on the first paint; the
  // *fields* wait on `get_settings`. A test that asserted on a field immediately after the
  // tab appeared therefore passed on an idle machine and failed under `--maxWorkers=2`,
  // which is exactly the intermittent failure this file has been producing.
  await screen.findByText('Launch at login');
  return user;
}

function setSettingCalls(): [string, unknown][] {
  return invokeMock.mock.calls
    .filter(([cmd]) => cmd === 'set_setting')
    .map(([, args]) => [String(args.key), args.value]);
}

describe('sections', () => {
  it('renders one tab per section the schema uses, in the spec order', async () => {
    await open();
    const names = screen.getAllByRole('tab').map((tab) => tab.textContent);

    // Tour and Permissions lead, and neither comes from the schema: one is a sequence of
    // things to try and the other is a live report about the OS. On a first run they
    // matter more than any preference — see `panes.ts`.
    expect(names.slice(0, 2)).toEqual(['Tour', 'Permissions']);

    const schemaTabs = names.slice(2);
    expect(schemaTabs).toEqual(SECTION_ORDER.filter((s) => schemaTabs.includes(s)));
    expect(schemaTabs).toContain('Ask');
  });

  it('opens on the Tour when nothing asks for a pane', async () => {
    // What a first run gets: Rust opens this with `pane = "tour"`, and even without that
    // the first tab is the one that explains the app rather than the first preference in
    // the schema.
    render(<SettingsSurface />);
    expect(await screen.findByRole('heading', { name: 'Tour' })).toBeInTheDocument();
    expect(screen.queryByText('Launch at login')).not.toBeInTheDocument();
  });

  it('lands on the pane Rust asked for, and on a later request too', async () => {
    // The hub keeps this mounted across opens, so a second ⌘, naming a different pane
    // arrives as a prop change rather than a fresh mount. Reading the prop only as
    // initial state would honour the first request of the session and ignore every one
    // after it.
    const { rerender } = render(<SettingsSurface initialPane="permissions" />);
    expect(await screen.findByRole('heading', { name: 'Permissions' })).toBeInTheDocument();

    rerender(<SettingsSurface initialPane="tour" />);
    expect(await screen.findByRole('heading', { name: 'Tour' })).toBeInTheDocument();
  });

  it('shows only the chosen section', async () => {
    const user = await open();
    expect(screen.getByText('Launch at login')).toBeInTheDocument();

    await user.click(screen.getByRole('tab', { name: 'Storage' }));
    expect(screen.getByText('Number of items to keep')).toBeInTheDocument();
    expect(screen.queryByText('Launch at login')).not.toBeInTheDocument();
  });

  it('moves between sections with the arrow keys', async () => {
    const user = await open();
    await user.click(screen.getByRole('tab', { name: 'General' }));
    await user.keyboard('{ArrowDown}');

    expect(screen.getByRole('tab', { name: 'Hotkeys' })).toHaveAttribute('aria-selected', 'true');
    expect(screen.getByRole('tab', { name: 'Hotkeys' })).toHaveFocus();
    expect(screen.getByText('Open clipboard history')).toBeInTheDocument();
  });
});

describe('the first-run card in the Tour', () => {
  // Review focus 1, from the surface: Settings mounts the Tour for one render before the pane
  // asked for resolves, so a card that wrote anything on mount would write for someone who only
  // came to change a preference.
  it('opening Settings to another pane writes nothing through the card', async () => {
    render(<SettingsSurface initialPane="Ask" />);
    expect(await screen.findByRole('heading', { name: 'Ask' })).toBeInTheDocument();
    await screen.findByText('Turn on Ask AI');
    expect(setSettingCalls()).toEqual([]);
  });

  // The same write as the switch in its own pane: one `set_setting`, of that key.
  it('a switch on the card is the same write as the one in General', async () => {
    const user = userEvent.setup();
    render(<SettingsSurface initialPane="tour" />);
    const card = await screen.findByRole('region', { name: 'Turn on what you use' });
    await user.click(await within(card).findByRole('switch', { name: 'Find files with / and ~' }));
    await waitFor(() => expect(setSettingCalls()).toEqual([['files.enabled', false]]));
  });
});

describe('search', () => {
  it('filters across sections by label', async () => {
    const user = await open();
    await user.type(screen.getByRole('searchbox', { name: 'Search settings' }), 'items to keep');

    expect(screen.getByText('Number of items to keep')).toBeInTheDocument();
    expect(screen.queryByText('Launch at login')).not.toBeInTheDocument();
    // The section a result came from stays visible — a bare row is unplaceable.
    expect(screen.getByRole('heading', { name: 'Storage' })).toBeInTheDocument();
  });

  it('finds a setting by its key, and reports how many matched', async () => {
    const user = await open();
    await user.type(screen.getByRole('searchbox'), 'ignoredRegexps');

    expect(screen.getByText('Never capture text matching these patterns')).toBeInTheDocument();
    expect(screen.getByRole('status')).toHaveTextContent(
      `1 of ${schemaFixture.length} settings match`,
    );
  });

  it('says so when nothing matches', async () => {
    const user = await open();
    await user.type(screen.getByRole('searchbox'), 'bluetooth');
    expect(screen.getByRole('status')).toHaveTextContent('No settings match “bluetooth”');
  });
});

describe('requires', () => {
  it('shows a dependent setting only while the setting it names is on', async () => {
    const user = await open();
    await user.click(screen.getByRole('tab', { name: 'Search' }));

    // `appearance.highlightColor` requires `appearance.highlightMatches`, which
    // ships on (spec §7.4).
    const parent = screen.getByRole('switch', { name: 'Highlight matches' });
    expect(parent).toBeChecked();
    expect(screen.getByLabelText('Highlight colour')).toBeInTheDocument();

    await user.click(parent);
    expect(screen.queryByLabelText('Highlight colour')).not.toBeInTheDocument();

    await user.click(screen.getByRole('switch', { name: 'Highlight matches' }));
    expect(screen.getByLabelText('Highlight colour')).toBeInTheDocument();
  });

  it('marks the dependent row so it reads as belonging to its parent', async () => {
    const user = await open();
    await user.click(screen.getByRole('tab', { name: 'Search' }));
    const row = screen.getByLabelText('Highlight colour').closest('.dibs-set-row');
    expect(row).toHaveAttribute('data-dependent', 'true');
    // Wrapped in the reveal, which is what animates the height instead of
    // snapping the rows below it down.
    expect(row?.parentElement).toHaveClass('dibs-set-reveal');
  });
});

describe('Ask AI, while it is off and once it is on', () => {
  async function openSection(name: string) {
    const user = await open();
    await user.click(screen.getByRole('tab', { name }));
    return user;
  }

  function rowOf(control: HTMLElement): HTMLElement {
    const row = control.closest('.dibs-set-row');
    if (!(row instanceof HTMLElement)) throw new Error('control is not inside a settings row');
    return row;
  }

  it('lets a drawn row take a chord that only a hidden Ask row holds', async () => {
    // Ask AI off, and an Ask chord stored (Ask ships with none since 0.1.5, so this is a
    // user who once gave it ⌥Space): no Ask row is drawn and Rust registers nothing for
    // Ask. "⌥Space is already used by Ask AI" named a row the user could not see, for a
    // chord nothing held. A collision that appears once AI is turned on is reported then —
    // by the hotkey banner for a global chord
    // (`turning_ai_on_over_a_chord_the_clipboard_took_reaches_the_banner`) and on the row
    // itself for an in-window one (below).
    stored = { 'hotkey.surface.ask': 'Alt+Space' };
    const user = await openSection('Hotkeys');
    expect(screen.queryByRole('button', { name: 'Ask AI' })).not.toBeInTheDocument();

    await user.click(screen.getByRole('button', { name: 'Open clipboard history' }));
    await user.keyboard('{Alt>}[Space]{/Alt}');

    expect(screen.queryByText(/already used by/)).not.toBeInTheDocument();
    expect(setSettingCalls()).toEqual([['hotkey.surface.clipboard', 'Alt+Space']]);
  });

  it('still refuses it once Ask AI is on and the row is drawn', async () => {
    stored = { 'ai.enabled': true, 'hotkey.surface.ask': 'Alt+Space' };
    const user = await openSection('Hotkeys');

    await user.click(screen.getByRole('button', { name: 'Open clipboard history' }));
    await user.keyboard('{Alt>}[Space]{/Alt}');

    expect(await screen.findByRole('alert')).toHaveTextContent('is already used by “Ask AI”');
    expect(setSettingCalls()).toEqual([]);
  });

  it('says so on both rows when switching AI on reveals a chord another row holds', async () => {
    // The in-window half: ⌘⇧A for Pin while AI was off was allowed, correctly, and nothing
    // registers in-window chords with the OS, so no banner will ever report the clash. The
    // rows are the only place it can be seen.
    stored = { 'ai.enabled': true, 'hotkey.pin': 'CmdOrCtrl+Shift+A' };
    await openSection('Hotkeys');

    const ask = rowOf(screen.getByRole('button', { name: 'Ask AI (inside the window)' }));
    const pin = rowOf(screen.getByRole('button', { name: 'Pin item' }));
    expect(within(ask).getByRole('alert')).toHaveTextContent('also used by “Pin item”');
    expect(within(pin).getByRole('alert')).toHaveTextContent(
      'also used by “Ask AI (inside the window)”',
    );
  });

  it('says nothing about a clash with a row that is not drawn', async () => {
    stored = { 'hotkey.pin': 'CmdOrCtrl+Shift+A' };
    await openSection('Hotkeys');
    const pin = rowOf(screen.getByRole('button', { name: 'Pin item' }));
    expect(within(pin).queryByRole('alert')).not.toBeInTheDocument();
  });

  it('shows one row in Ask until the switch is on, then the provider list and the rest (DIBS-136 #7)', async () => {
    const user = await openSection('Ask');
    const rows = () => screen.getByRole('tabpanel').querySelectorAll('.dibs-set-row');
    expect(rows()).toHaveLength(1);
    // Nothing that would call a provider: the AI commands refuse while the switch is off.
    expect(invokeMock.mock.calls.some(([cmd]) => cmd === 'list_ai_providers')).toBe(false);

    await user.click(screen.getByRole('switch', { name: 'Turn on Ask AI' }));
    // The provider and the model are the list's to draw, as a choice among the providers'
    // own models; the other rows the switch reveals are drawn as before.
    expect(await screen.findByRole('radiogroup', { name: 'Provider Ask uses' })).toBeInTheDocument();
    expect(screen.queryByText('Default provider')).not.toBeInTheDocument();
    expect(screen.queryByText('Default model')).not.toBeInTheDocument();
    for (const label of [
      'OpenAI-compatible base URL',
      'Offer the current selection as context',
      'Keep conversation history',
      'Let the model think longer (slower answers)',
    ]) {
      expect(screen.getByText(label)).toBeInTheDocument();
    }
  });

  it('says how Apple’s model stands in Ask with the switch off — the first-run case', async () => {
    // The owner's requirement: "the first-run tour's AI step and Settings › Ask show the real
    // state". On a Mac with Apple Intelligence off Ask stays off, and the provider list — which
    // drew the state — is behind the switch, so Settings › Ask said nothing about it at all.
    await openSection('Ask');
    const states = await screen.findAllByRole('region', { name: 'Apple on-device model' });
    expect(states).toHaveLength(1);
    expect(states[0]).toHaveTextContent('Apple Intelligence is off');
    expect(within(states[0]!).getByRole('button', { name: 'Open Apple Intelligence settings' })).toBeInTheDocument();
    expect(invokeMock.mock.calls.some(([cmd]) => cmd === 'list_ai_providers')).toBe(false);
  });

  it('draws it once with the switch on, where the provider list draws it', async () => {
    stored = { 'ai.enabled': true };
    await openSection('Ask');
    await screen.findByRole('radiogroup', { name: 'Provider Ask uses' });
    const states = await screen.findAllByRole('region', { name: 'Apple on-device model' });
    expect(states).toHaveLength(1);
    expect(states[0]!.closest('.dibs-set-providers')).not.toBeNull();
  });

  it('draws the provider list where the provider and model rows were, under the switch', async () => {
    stored = { 'ai.enabled': true };
    await openSection('Ask');
    const list = await screen.findByRole('radiogroup', { name: 'Provider Ask uses' });
    const card = list.closest('.dibs-settings-card');
    const children = Array.from(card?.children ?? []);
    expect(children[0]).toHaveTextContent('Turn on Ask AI');
    expect(children[1]).toContainElement(list);
    // The status the user asked to see, in the place they looked for it.
    expect(await screen.findByText('Key saved')).toBeInTheDocument();
    expect(screen.getByText('No key')).toBeInTheDocument();
  });

  it('finds the provider list by the words it uses, once', async () => {
    stored = { 'ai.enabled': true };
    const user = await open();
    await user.type(screen.getByRole('searchbox', { name: 'Search settings' }), 'api key');
    expect(await screen.findAllByRole('radiogroup', { name: 'Provider Ask uses' })).toHaveLength(1);
  });

  it('does not indent the Ask chords under the unrelated hotkeys above them', async () => {
    // `dependent` means "belongs to the row above", which is true of Ask's own rows and not
    // of a chord whose switch lives in another section entirely.
    stored = { 'ai.enabled': true };
    const user = await openSection('Hotkeys');
    for (const name of ['Ask AI', 'Ask AI (inside the window)']) {
      expect(rowOf(screen.getByRole('button', { name }))).not.toHaveAttribute('data-dependent');
    }
    await user.click(screen.getByRole('tab', { name: 'Ask' }));
    expect(rowOf(screen.getByLabelText('OpenAI-compatible base URL'))).toHaveAttribute('data-dependent', 'true');
  });
});

/** Untick the "No limit" in the row whose field is labelled `label`, and return the field. */
async function openLimit(user: ReturnType<typeof userEvent.setup>, label: string) {
  const field = screen.getByRole('spinbutton', { name: label });
  const row = field.closest('.dibs-set-row') as HTMLElement;
  await user.click(within(row).getByRole('checkbox', { name: 'No limit' }));
  expect(field).toBeEnabled();
  return field;
}

describe('validation', () => {
  it('surfaces the backend range error inline, and keeps what was typed', async () => {
    const message = 'clipboard.historySize: 5000000 is outside the allowed range 0..=1000000';
    setSetting = () => Promise.reject(message);

    const user = await open();
    await user.click(screen.getByRole('tab', { name: 'Storage' }));

    // The field opens by unticking its own "No limit": the default is unlimited
    // now, so it starts disabled, and unticking writes nothing until a number is
    // committed (`SettingControl.test.tsx`).
    const field = await openLimit(user, 'Number of items to keep');
    await user.type(field, '5000000{Enter}');

    const alert = await screen.findByRole('alert');
    expect(alert).toHaveTextContent(message);

    // Inline: in the same row as the control it is about.
    const row = field.closest('.dibs-set-row');
    expect(row).not.toBeNull();
    expect(within(row as HTMLElement).getByRole('alert')).toBe(alert);
    expect(field).toHaveAttribute('aria-invalid', 'true');

    // Not a toast, and not a silent revert.
    expect(document.querySelector('.dibs-toast')).toBeNull();
    expect(field).toHaveValue(5000000);
  });

  it('clears the error once the value is changed again', async () => {
    setSetting = (_key, value) =>
      value === 5000000 ? Promise.reject('out of range') : Promise.resolve();

    const user = await open();
    await user.click(screen.getByRole('tab', { name: 'Storage' }));
    const field = await openLimit(user, 'Number of items to keep');

    await user.type(field, '5000000{Enter}');
    expect(await screen.findByRole('alert')).toBeInTheDocument();

    await user.clear(field);
    await user.type(field, '2000{Enter}');
    expect(screen.queryByRole('alert')).not.toBeInTheDocument();
  });

  it('writes a toggled switch straight through', async () => {
    const user = await open();
    await user.click(screen.getByRole('switch', { name: 'Launch at login' }));
    expect(setSettingCalls()).toEqual([['general.launchAtLogin', true]]);
  });
});

describe('hotkeys', () => {
  async function openHotkeys() {
    const user = await open();
    await user.click(screen.getByRole('tab', { name: 'Hotkeys' }));
    return user;
  }

  it('records a chord and stores it as an accelerator', async () => {
    const user = await openHotkeys();
    // `hotkey.surface.settings` ships unbound, so nothing collides.
    await user.click(screen.getByRole('button', { name: 'Open settings' }));
    await user.keyboard('{Meta>}{Alt>}k{/Alt}{/Meta}');

    expect(setSettingCalls()).toEqual([['hotkey.surface.settings', 'CmdOrCtrl+Alt+K']]);
    expect(screen.getByRole('button', { name: 'Open settings' })).toHaveTextContent('⌥⌘K');
  });

  it('cancels on Escape, keeping the previous binding and swallowing the next chord', async () => {
    const user = await openHotkeys();
    const recorder = screen.getByRole('button', { name: 'Pin item' });
    expect(recorder).toHaveTextContent('⌥P');

    await user.click(recorder);
    await user.keyboard('{Escape}');
    // Recording is over: this chord must not be captured by the field.
    await user.keyboard('{Meta>}{Alt>}j{/Alt}{/Meta}');

    expect(setSettingCalls()).toEqual([]);
    expect(screen.getByRole('button', { name: 'Pin item' })).toHaveTextContent('⌥P');
  });

  // spec-trace.tsv (DIBS-M36), the spec suite's copy, names this test by this title.
  it('refuses a chord another Dibs hotkey already owns, without writing it', async () => {
    const user = await openHotkeys();
    await user.click(screen.getByRole('button', { name: 'Open settings' }));
    // ⌃⌘V: the clipboard row's shipped default since 0.1.5.
    await user.keyboard('{Control>}{Meta>}v{/Meta}{/Control}');

    expect(await screen.findByRole('alert')).toHaveTextContent(
      '⌃⌘V is already used by “Open clipboard history”',
    );
    expect(setSettingCalls()).toEqual([]);
  });

  it('refuses every hotkey of the panel\'s onto a chord the panel keeps for itself, and says why (ff1 re-check; the UI re-check, #19)', async () => {
    // One rule. A hotkey of the panel's is read by the keymaps beside these, so recorded onto one
    // of them one of the two dies: "Add to board…" on ⌘⇧R took Rewrite from every clip (a clip's
    // own keys are read first), and anything on ⌘. never fired (the stop key is read first). Only
    // "Add to board…" was refused; then a list of six missed ⌘Z, ⌘1–⌘9, ⌘, ⌘Q and a file row's keys.
    const user = await openHotkeys();
    // Every row's keys and the hub's stand in the way of every hotkey of the panel's.
    const everywhere = [
      ['{Meta>}{Shift>}r{/Shift}{/Meta}', '⇧⌘R', 'Rewrite with AI'],
      ['{Meta>}{Shift>}s{/Shift}{/Meta}', '⇧⌘S', 'Summarise with AI'],
      ['{Meta>}{Shift>}t{/Shift}{/Meta}', '⇧⌘T', 'Translate'],
      ['{Meta>}{Enter}{/Meta}', '⌘↵', 'Ask about the row'],
      // By position: user-event's typed "." does not carry `Period`, and Settings records by code.
      ['{Meta>}[Period]{/Meta}', '⌘.', 'Stop a running shortcut'],
      ['{Meta>}z{/Meta}', '⌘Z', 'Undo'],
      ['{Meta>}1{/Meta}', '⌘1', 'Switch tabs'],
      ['{Meta>}7{/Meta}', '⌘7', 'Paste a clip by its number'],
      // user-event's keyboard has no `,` key (its map is letters, digits and named keys), so as
      // a keystroke: the hub's ⌘, is matched by the character.
      [{ code: 'Comma', key: ',', metaKey: true }, '⌘,', 'Open Settings'],
      ['{Meta>}q{/Meta}', '⌘Q', 'Quit Dibs'],
      ['{Meta>}c{/Meta}', '⌘C', 'Copy'],
      ['{Meta>}v{/Meta}', '⌘V', 'Paste, in the search field'],
      ['{Meta>}{ArrowUp}{/Meta}', '⌘↑', 'Back to the boards, in an open board'],
    ] as const;
    const refuses = async (row: string, keys: string | KeyboardEventInit, shown: string, owner: string) => {
      await user.click(screen.getByRole('button', { name: row }));
      if (typeof keys === 'string') await user.keyboard(keys);
      else fireEvent.keyDown(window, keys);
      expect(await screen.findByRole('alert')).toHaveTextContent(
        `${shown} is the panel's own key for “${owner}”, so a shortcut set here cannot use it — record a different chord.`,
      );
      // ⎋ ends the recording the refusal kept open, so the next click starts a new one.
      await user.keyboard('{Escape}');
      await waitFor(() => expect(screen.queryByRole('alert')).toBeNull());
    };
    for (const [keys, shown, owner] of everywhere) {
      await refuses('Pin item', keys, shown, owner);
      await refuses('Add to board…', keys, shown, owner);
    }
    for (const row of ['Delete item', 'Name the selected item', "Hide the selected item's contents", 'Toggle preview', 'Open the action panel', 'Paste a table as…']) {
      await refuses(row, '{Meta>}{Shift>}r{/Shift}{/Meta}', '⇧⌘R', 'Rewrite with AI');
      await refuses(row, '{Meta>}[Period]{/Meta}', '⌘.', 'Stop a running shortcut');
    }
    // A row's own keys, for the hotkeys that row answers too: a snippet is named with ⌥R and edited
    // with ⌘E; a file's preview is Quick Look, and ⌘R reveals it, ⌘T opens a terminal there.
    await refuses('Name the selected item', '{Meta>}e{/Meta}', '⌘E', 'Edit, on a snippet');
    await refuses('Toggle preview', '{Meta>}r{/Meta}', '⌘R', 'Reveal in Finder, on a file');
    await refuses('Toggle preview', '{Meta>}t{/Meta}', '⌘T', 'Terminal there, on a file');
    expect(setSettingCalls()).toEqual([]);
  });

  it("refuses a chord that types a full stop on this layout, as the stop key reads it — ⇧ and the US comma's key on French AZERTY", async () => {
    // Bug class 4: ⌘. is the Mac's cancel key whichever key types "." (`isStopChord`). By key
    // alone this was ⇧⌘, — no chord of the panel's — and stored, it never fired.
    const user = await openHotkeys();
    await user.click(screen.getByRole('button', { name: 'Pin item' }));
    fireEvent.keyDown(window, { code: 'Comma', key: '.', metaKey: true, shiftKey: true });
    expect(await screen.findByRole('alert')).toHaveTextContent("is the panel's own key for “Stop a running shortcut”");
    // The same key where it types `<`, as on a US keyboard, is free.
    fireEvent.keyDown(window, { code: 'Comma', key: '<', metaKey: true, shiftKey: true });
    await waitFor(() => expect(setSettingCalls()).toEqual([['hotkey.pin', 'CmdOrCtrl+Shift+Comma']]));
  });

  it("takes ⌘ and the US full stop's key where it types `:` — French AZERTY's ⌘:, which is no key of the panel's (the UI re-check, #19)", async () => {
    // Judged by key, this was refused as ⌘.: the stop key is ⌘ and whatever types a full stop,
    // and here that key types a colon. A keystroke is judged by the panel's own matchers alone.
    const user = await openHotkeys();
    await user.click(screen.getByRole('button', { name: 'Pin item' }));
    fireEvent.keyDown(window, { code: 'Period', key: ':', metaKey: true });
    await waitFor(() => expect(setSettingCalls()).toEqual([['hotkey.pin', 'CmdOrCtrl+Period']]));
    expect(screen.queryByRole('alert')).toBeNull();
  });

  it('says on the row when a hotkey of the panel\'s already sits on one of its own chords', async () => {
    // From before the rule, or a settings.json edited by hand: ⌘↵ for Pin pins, and the row never
    // asks — said where the user can fix it (AGENTS.md §1.1).
    stored = { 'hotkey.pin': 'CmdOrCtrl+Enter' };
    await openHotkeys();
    const pin = screen.getByRole('button', { name: 'Pin item' }).closest('.dibs-set-row');
    if (!(pin instanceof HTMLElement)) throw new Error('control is not inside a settings row');
    expect(within(pin).getByRole('alert')).toHaveTextContent(
      "⌘↵ is the panel's own key for “Ask about the row”, so only one of them can work — record a different chord.",
    );
  });

  it('shows the conflict the backend reports when another application owns the chord', async () => {
    const message = 'hotkey `CmdOrCtrl+Alt+K` could not be registered (already in use?)';
    setSetting = () => Promise.reject(message);

    const user = await openHotkeys();
    await user.click(screen.getByRole('button', { name: 'Open settings' }));
    await user.keyboard('{Meta>}{Alt>}k{/Alt}{/Meta}');

    expect(await screen.findByRole('alert')).toHaveTextContent(message);
  });
});

describe('tooltips', () => {
  it('shows a risk without waiting for a hover', async () => {
    const user = await open();
    await user.click(screen.getByRole('tab', { name: 'Privacy' }));
    // The exception list's risk, and the password-manager switch's (0.5.0): off, Passwords'
    // copies are recorded, which has to be read before the switch is turned off.
    expect(
      screen.getByText(/only the standard concealed-copy marker is excepted/i),
    ).toBeInTheDocument();
    expect(screen.getByText(/off, dibs records them like any copy/i)).toBeInTheDocument();
  });

  it('states the limit of the capture exclusion on screen, not behind an ⓘ', async () => {
    const user = await open();
    await user.click(screen.getByRole('tab', { name: 'Privacy' }));

    // The panel's AppKit sharing type does not stop a WebRTC screen share, so this is the
    // sentence that keeps the control from being a setting that lies. It shipped
    // with no tooltip at all, and a tooltip behind a disclosure would be the same
    // omission in a smaller font. No click first: it has to already be there.
    expect(screen.queryByRole('button', { name: /^About Hide the window/ })).not.toBeInTheDocument();
    expect(screen.getByText(/does not block Zoom, Meet, Teams/i)).toBeInTheDocument();
  });

  it('never describes the capture exclusion as covering sharing', async () => {
    const user = await open();
    await user.click(screen.getByRole('tab', { name: 'Privacy' }));

    // Scoped to this one control on purpose. The epic's criterion counts every
    // control in the Privacy section whose description contains "sharing" and
    // requires 0, which would also fail a *correct* future setting — "pause
    // capture while screen sharing" is honest copy for a different control. What
    // must never contain the word is the control whose mechanism cannot keep it.
    const control = screen.getByRole('switch', {
      name: 'Hide the window from screenshots, not from a shared screen',
    });

    const textOf = (attr: string): string =>
      (control.getAttribute(attr) ?? '')
        .split(/\s+/)
        .filter((id) => id !== '')
        .map((id) => document.getElementById(id)?.textContent ?? '')
        .join(' ');

    const name = textOf('aria-labelledby');
    const description = textOf('aria-describedby');

    // Both have to be non-empty, or the prohibition below passes by describing
    // nothing — which is how this control reads today: `tooltip: None`, so
    // `aria-describedby` is absent and a test for "no 'sharing' in the
    // description" would be green while the label still promised it.
    expect(name).not.toBe('');
    expect(description).toMatch(/screen recording/i);
    expect(name).not.toContain('sharing');
    expect(description).not.toContain('sharing');
  });

  it('keeps an ordinary hint behind a disclosure', async () => {
    const user = await open();
    await user.click(screen.getByRole('tab', { name: 'Behavior' }));
    expect(screen.queryByText(/only copies it to the clipboard/i)).not.toBeInTheDocument();

    await user.click(screen.getByRole('button', { name: 'About Paste automatically' }));
    expect(screen.getByText(/only copies it to the clipboard/i)).toBeInTheDocument();
  });

  it('always explains an int whose zero means unlimited', async () => {
    const user = await open();
    await user.click(screen.getByRole('tab', { name: 'Storage' }));
    // Both `historySize` and `maxTotalBytes` define zero this way, and both say
    // so on screen rather than behind an ⓘ.
    expect(screen.getAllByText(/0 means unlimited/i)).toHaveLength(2);
    expect(screen.getByText(/0 keeps items forever/i)).toBeInTheDocument();
    // And scales the byte budget the schema has to keep as an integer.
    expect(screen.getByText('= 2 GiB')).toBeInTheDocument();
  });
});

describe('the delete window (DIBS-M55)', () => {
  const LABEL = 'Keep deleted items recoverable for (days)';

  it('names the window in days, ships it at 7, and bounds it to 1..3650', async () => {
    // Criterion 4, observed where the user would see it rather than at the function.
    const user = await open();
    await user.click(screen.getByRole('tab', { name: 'Storage' }));
    const field = screen.getByRole('spinbutton', { name: LABEL });
    expect(field).toHaveValue(7);
    expect(field).toHaveAttribute('min', '1');
    expect(field).toHaveAttribute('max', '3650');
    const row = field.closest('.dibs-set-row') as HTMLElement;
    expect(within(row).queryByText(/no limit/i)).toBeNull();
  });

  it('shows the deleted items under Storage, where the disk they hold belongs', async () => {
    // DIBS-M55: the one place the window's size is visible and the one way to empty it now.
    const user = await open();
    await user.click(screen.getByRole('tab', { name: 'Storage' }));
    expect(await screen.findByText('Deleted items')).toBeInTheDocument();
    expect(await screen.findByText('Nothing deleted is being kept.')).toBeInTheDocument();
  });

  it('never draws the word for unlimited, even over a hand-edited zero', async () => {
    // `zeroMeansUnlimited` is structural (`min === 0`), so the number field would draw "No
    // limit" over a window that never empties — DL-07 rebuilt on purpose.
    stored = { 'clipboard.keepDeletedForDays': 0 };
    const user = await open();
    await user.click(screen.getByRole('tab', { name: 'Storage' }));
    const field = screen.getByRole('spinbutton', { name: LABEL });
    const row = field.closest('.dibs-set-row') as HTMLElement;
    expect(within(row).queryByText(/no limit/i)).toBeNull();
    expect(within(row).queryByRole('checkbox')).toBeNull();
  });
});

describe('loading', () => {
  it('reports why settings could not be read and retries from the same screen', async () => {
    // The hook already exposed `reload`, but the surface offered only Dismiss. That turned a
    // transient read failure into an empty Settings window whose one visible control hid the
    // reason. Retry is the action that can change the state, and success removes the alert.
    let attempts = 0;
    invokeMock.mockImplementation((cmd: string) => {
      if (cmd === 'get_settings_schema') {
        attempts += 1;
        return attempts === 1 ? Promise.reject('no backend') : Promise.resolve(schemaFixture);
      }
      if (cmd === 'get_settings') return Promise.resolve({});
      return Promise.reject(new Error(`unexpected command '${cmd}'`));
    });

    const user = userEvent.setup();
    render(<SettingsSurface />);
    const alert = await screen.findByRole('alert');
    expect(alert).toHaveTextContent('Could not load settings — no backend');
    await user.click(within(alert).getByRole('button', { name: 'Retry' }));

    expect(await screen.findByText('Turn on what you use')).toBeInTheDocument();
    expect(screen.queryByRole('alert')).toBeNull();
    expect(attempts).toBe(2);
  });

  it('reads stored overrides over the schema defaults', async () => {
    stored = { 'clipboard.sortBy': 'numberOfCopies' };
    const user = await open();
    await user.click(screen.getByRole('tab', { name: 'Storage' }));
    expect(screen.getByRole('radio', { name: 'Number of copies' })).toBeChecked();
  });
});

describe('Settings › Sync', () => {
  it('chooses the settings that sync by their labels, and stores their keys', async () => {
    const user = await open();
    await user.click(screen.getByRole('tab', { name: 'Sync' }));
    const row = screen.getByRole('group', { name: 'Settings that sync' });
    await user.click(within(row).getByRole('button', { name: 'Choose…' }));
    await user.click(within(row).getByRole('checkbox', { name: 'Preview width' }));

    const [key, value] = setSettingCalls().at(-1)!;
    expect(key).toBe('sync.settings');
    expect(value).toContain('appearance.previewWidth');
    expect(value).toContain('appearance.textSize');
    expect(within(row).getByRole('checkbox', { name: 'Preview width' })).toBeChecked();
  });

  it('has no raw folder field: Choose folder… is the one way to move, and it asks first', async () => {
    // A path typed into a `sync.folder` text row went through `set_setting`, past the move's
    // question and its word to the Macs left behind (ff2-life2, from ui-sync-polish).
    stored = { 'sync.enabled': true };
    const user = await open();
    await user.click(screen.getByRole('tab', { name: 'Sync' }));
    // The control: the section's other schema rows are drawn.
    expect(screen.getByRole('spinbutton', { name: 'Largest clip content to sync (bytes)' })).toBeInTheDocument();
    expect(screen.queryByRole('textbox', { name: 'Sync folder' })).toBeNull();
    // Nor does a search for it bring the field back.
    await user.type(screen.getByRole('searchbox'), 'sync folder');
    expect(screen.queryByRole('textbox', { name: 'Sync folder' })).toBeNull();
  });

  it('shows the apps whose clips stay here by name', async () => {
    stored = { 'sync.excludeApps': ['com.apple.Terminal'] };
    const user = await open();
    await user.click(screen.getByRole('tab', { name: 'Sync' }));
    const row = screen.getByRole('group', { name: 'Never sync clips from these apps' });
    expect(await within(row).findByRole('button', { name: 'Remove Terminal' })).toBeInTheDocument();
  });
});
