/**
 * One test per `SettingKind`. These are the seven branches every shipped
 * setting — and the ~60 that parity needs — is drawn by, so a break here is a
 * break in most of the window.
 */
import { act, fireEvent, render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { useEffect, useState, type ReactNode } from 'react';
import { describe, expect, it, vi } from 'vitest';
import schemaFixture from '../../fixtures/settings-schema.json';
import { SettingControl } from './SettingControl';
import { SWATCH_SETTLE_MS } from './controls/ColorField';
import { parseSchema, type SettingDef } from './schema';

// The two lists of bundle ids ask Rust for the apps on this Mac (`AppListEditor`): here, none, so
// what these tests type is taken as an id, as it is for an app that is not installed.
vi.mock('../../ipc/client', () => ({
  isTauri: false,
  invoke: async (cmd: string) => (cmd === 'list_installed_apps' ? [] : null),
  onEvent: async () => () => {},
  emitMock: () => {},
}));

const DEFS = parseSchema(schemaFixture);

function def(key: string): SettingDef {
  const found = DEFS.find((d) => d.key === key);
  if (!found) throw new Error(`fixture has no '${key}'`);
  return found;
}

function renderControl(target: SettingDef, value: unknown) {
  const onChange = vi.fn();
  const view = render(
    <>
      <span id="lbl">{target.label}</span>
      <SettingControl
        def={target}
        value={value}
        controlId="ctl"
        labelId="lbl"
        onChange={onChange}
      />
    </>,
  );
  return { onChange, user: userEvent.setup(), unmount: view.unmount };
}

describe('bool', () => {
  it('renders a switch that reports its state', () => {
    renderControl(def('general.launchAtLogin'), true);
    expect(screen.getByRole('switch', { name: 'Launch at login' })).toBeChecked();
  });

  it('writes the flipped value', async () => {
    const { onChange, user } = renderControl(def('general.launchAtLogin'), false);
    await user.click(screen.getByRole('switch'));
    expect(onChange).toHaveBeenCalledWith(true);
  });
});

describe('int', () => {
  it('honours the schema range', () => {
    renderControl(def('appearance.previewWidth'), 450);
    const field = screen.getByRole('spinbutton', { name: 'Preview width' });
    expect(field).toHaveValue(450);
    expect(field).toHaveAttribute('min', '200');
    expect(field).toHaveAttribute('max', '1000');
  });

  it('commits on Enter as an integer', async () => {
    const { onChange, user } = renderControl(def('appearance.previewWidth'), 450);
    const field = screen.getByRole('spinbutton');
    await user.clear(field);
    await user.type(field, '600{Enter}');
    expect(onChange).toHaveBeenCalledWith(600);
  });

  it('does not clamp out-of-range input — the backend owns the range', async () => {
    const { onChange, user } = renderControl(def('appearance.previewWidth'), 450);
    const field = screen.getByRole('spinbutton');
    await user.clear(field);
    await user.type(field, '5000{Enter}');
    expect(onChange).toHaveBeenCalledWith(5000);
  });

  it('says "no limit" instead of showing a confusing zero', () => {
    renderControl(def('clipboard.historySize'), 0);
    const field = screen.getByRole('spinbutton', { name: 'Number of items to keep' });
    expect(field).toBeDisabled();
    expect(field).toHaveAttribute('placeholder', 'No limit');
    expect(screen.getByRole('checkbox', { name: 'No limit' })).toBeChecked();
  });

  it('offers no "No limit" for the largest clip content to sync, where 0 sends no content at all', () => {
    // `sync::local::content_of` keeps back every type larger than the setting, so 0 is not
    // unlimited: a "No limit" box that stored it would stop every clip's content syncing.
    renderControl(def('sync.maxBlobBytes'), 10 * 1024 * 1024);
    expect(screen.queryByRole('checkbox', { name: 'No limit' })).not.toBeInTheDocument();
    expect(screen.getByRole('spinbutton', { name: 'Largest clip content to sync (bytes)' })).toHaveValue(10 * 1024 * 1024);
  });

  it('offers the shipped limit as a suggestion rather than writing it', async () => {
    // `maxTotalBytes` ships a limit (2 GiB), and unticking used to write it at once.
    // Against a budget that now counts the disk, that write could remove clips on the
    // next copy with no question asked (the verifier, 2026-10-14) — so it behaves
    // like the others: the field opens, the shipped limit is its placeholder, and
    // nothing is written until a number is committed.
    const { onChange, user } = renderControl(def('clipboard.maxTotalBytes'), 0);
    await user.click(screen.getByRole('checkbox', { name: 'No limit' }));
    expect(onChange).not.toHaveBeenCalled();
    // In bytes, because the field takes bytes — and in the units Settings shows under
    // it, because a bare ten-digit number reads as nothing (the verifier, round 3).
    expect(screen.getByRole('spinbutton')).toHaveAttribute('placeholder', '2147483648 = 2 GiB');
  });

  // Where the shipped default IS "no limit", there is no limit to restore — and the
  // fallback used to be `Math.max(min, 1)`. Unticking "No limit" on "Remove items
  // older than (days)" wrote 1, so the next capture purged every unpinned clip older
  // than a day; on "Number of items to keep", once its default became unlimited, it
  // would have written 1 and kept a single clip. Either is the user's whole history,
  // destroyed by a checkbox that read as "let me set a number" (AGENTS.md §1.2).
  // So switching a limit on writes nothing: it opens the field for a number.
  it.each(['clipboard.purgeAfterDays', 'clipboard.historySize', 'clipboard.maxTotalBytes'])(
    'switching %s from no limit to a limit writes nothing until a number is entered',
    async (key) => {
      const { onChange, user } = renderControl(def(key), 0);
      await user.click(screen.getByRole('checkbox', { name: 'No limit' }));

      expect(onChange).not.toHaveBeenCalled();
      const field = screen.getByRole('spinbutton');
      expect(field).toBeEnabled();
      expect(field).toHaveFocus();
      expect(field).toHaveValue(null);
      expect(screen.getByRole('checkbox', { name: 'No limit' })).not.toBeChecked();

      await user.type(field, '30{Enter}');
      expect(onChange).toHaveBeenCalledTimes(1);
      expect(onChange).toHaveBeenCalledWith(30);
    },
  );

  it.each(['clipboard.purgeAfterDays', 'clipboard.historySize', 'clipboard.maxTotalBytes'])(
    '%s: unticking and then ticking "No limit" again returns to no limit, writing nothing',
    async (key) => {
      // The click on the checkbox used to blur the field first: the blur committed the
      // empty field, which re-ticked the box, and then the click un-ticked it again —
      // a checkbox that could not be ticked (AGENTS.md §1.1, the verifier's finding).
      const { onChange, user } = renderControl(def(key), 0);
      await user.click(screen.getByRole('checkbox', { name: 'No limit' }));
      expect(screen.getByRole('spinbutton')).toHaveFocus();

      await user.click(screen.getByRole('checkbox', { name: 'No limit' }));

      expect(screen.getByRole('checkbox', { name: 'No limit' })).toBeChecked();
      expect(screen.getByRole('spinbutton')).toBeDisabled();
      expect(onChange).not.toHaveBeenCalled();
    },
  );

  it('from the keyboard, Tab to "No limit" and Space ticks it again, writing nothing', async () => {
    // Tabbing from the open, empty field to its own checkbox used to blur the field,
    // which put it back to "No limit" — so the box was ticked by the time it had focus
    // and Space opened the field again: the keyboard path undid itself (the verifier,
    // round 3). Moving between the field and its own box is one control.
    const { onChange, user } = renderControl(def('clipboard.purgeAfterDays'), 0);
    await user.click(screen.getByRole('checkbox', { name: 'No limit' }));
    await user.tab();
    const box = screen.getByRole('checkbox', { name: 'No limit' });
    expect(box).toHaveFocus();
    expect(box).not.toBeChecked();
    expect(screen.getByRole('spinbutton')).toBeEnabled();

    await user.keyboard(' ');

    expect(box).toBeChecked();
    expect(screen.getByRole('spinbutton')).toBeDisabled();
    expect(onChange).not.toHaveBeenCalled();
  });

  it('a limit switched on and left empty goes back to no limit without writing', async () => {
    const { onChange, user } = renderControl(def('clipboard.purgeAfterDays'), 0);
    await user.click(screen.getByRole('checkbox', { name: 'No limit' }));
    // Out of the control altogether: past its own checkbox.
    await user.tab();
    await user.tab();

    expect(onChange).not.toHaveBeenCalled();
    expect(screen.getByRole('checkbox', { name: 'No limit' })).toBeChecked();
    expect(screen.getByRole('spinbutton')).toBeDisabled();
  });
});

describe('enum', () => {
  it('renders a segmented control over the schema variants, humanized', () => {
    renderControl(def('clipboard.sortBy'), 'firstCopiedAt');
    const group = screen.getByRole('radiogroup', { name: 'Sort by' });
    expect(group).toBeInTheDocument();
    expect(screen.getByRole('radio', { name: 'First copied at' })).toBeChecked();
    expect(screen.getByRole('radio', { name: 'Number of copies' })).not.toBeChecked();
  });

  it('writes the wire variant, not the label', async () => {
    const { onChange, user } = renderControl(def('clipboard.sortBy'), 'firstCopiedAt');
    await user.click(screen.getByRole('radio', { name: 'Last copied at' }));
    expect(onChange).toHaveBeenCalledWith('lastCopiedAt');
  });

  it('moves between segments with the arrow keys', async () => {
    const { onChange, user } = renderControl(def('clipboard.sortBy'), 'firstCopiedAt');
    await user.click(screen.getByRole('radio', { name: 'First copied at' }));
    await user.keyboard('{ArrowRight}');
    expect(onChange).toHaveBeenLastCalledWith('numberOfCopies');
  });

  // Holding an arrow past either end key-repeats into a clamp that changes
  // nothing. Each write is a `set_setting` that flushes settings.json on the main
  // thread (~6 ms), so a held key on the last segment was a write per repeat.
  it('writes nothing when an arrow cannot move past either end of the group', async () => {
    const { onChange, user } = renderControl(def('clipboard.sortBy'), 'numberOfCopies');
    await user.click(screen.getByRole('radio', { name: 'Number of copies' }));
    onChange.mockClear();

    await user.keyboard('{ArrowRight>5/}{ArrowDown}');

    expect(onChange).not.toHaveBeenCalled();
    expect(screen.getByRole('radio', { name: 'Number of copies' })).toHaveFocus();
  });

  it('falls back to a popup once the segments would not fit', async () => {
    // Five variants — `appearance.popupAt` is the schema's widest enum.
    const { onChange, user } = renderControl(def('appearance.popupAt'), 'lastPosition');
    const select = screen.getByRole('combobox', { name: 'Show window at' });
    expect(select).toHaveValue('lastPosition');
    await user.selectOptions(select, 'cursor');
    expect(onChange).toHaveBeenCalledWith('cursor');
  });
});

describe('text', () => {
  it('commits on blur', async () => {
    const { onChange, user } = renderControl(def('ai.defaultModel'), 'claude-opus-5');
    const field = screen.getByRole('textbox', { name: 'Default model' });
    await user.clear(field);
    await user.type(field, 'claude-sonnet-5');
    await user.tab();
    expect(onChange).toHaveBeenCalledWith('claude-sonnet-5');
  });

  it('does not write once per keystroke', async () => {
    const { onChange, user } = renderControl(def('ai.compatibleBaseUrl'), '');
    await user.type(screen.getByRole('textbox'), 'http://localhost:1234/v1');
    expect(onChange).not.toHaveBeenCalled();
  });
});

describe('longText', () => {
  // `ai.aboutMe`: up to 2,000 characters, sent with every question (`ai/system_prompt.rs`).
  it('draws a multi-line field several lines tall, with a live count against the limit', async () => {
    const { user } = renderControl(def('ai.aboutMe'), 'I work in Leeds.');
    const field = screen.getByRole('textbox', { name: 'About me' });
    expect(field.tagName).toBe('TEXTAREA');
    expect(Number(field.getAttribute('rows'))).toBeGreaterThanOrEqual(5);
    expect(screen.getByText('16 / 2,000')).toBeInTheDocument();
    await user.type(field, ' Hi');
    expect(screen.getByText('19 / 2,000')).toBeInTheDocument();
  });

  it('takes ↵ as a new line, writes nothing per keystroke, and saves on blur', async () => {
    const { onChange, user } = renderControl(def('ai.aboutMe'), '');
    const field = screen.getByRole('textbox', { name: 'About me' });
    await user.type(field, 'I work in Leeds.{Enter}Metric, please.');
    expect(field).toHaveValue('I work in Leeds.\nMetric, please.');
    expect(onChange).not.toHaveBeenCalled();
    await user.tab();
    expect(onChange).toHaveBeenCalledWith('I work in Leeds.\nMetric, please.');
  });

  it('counts characters as Rust does, and says so when the text is over the limit', () => {
    renderControl(def('ai.aboutMe'), `${'é'.repeat(1999)}🐦🐦`);
    const count = screen.getByText('2,001 / 2,000');
    expect(count).toHaveAttribute('data-over', 'true');
  });

  it('saves what was typed when the field goes away without a blur', async () => {
    const { onChange, user, unmount } = renderControl(def('ai.aboutMe'), '');
    await user.type(screen.getByRole('textbox', { name: 'About me' }), 'Leeds');
    unmount();
    expect(onChange).toHaveBeenCalledWith('Leeds');
  });
});

describe('hotkey', () => {
  it('shows glyphs, never the accelerator syntax', () => {
    renderControl(def('hotkey.surface.clipboard'), 'CmdOrCtrl+Shift+C');
    const recorder = screen.getByRole('button', { name: 'Open clipboard history' });
    expect(recorder).toHaveTextContent('⇧⌘C');
    expect(recorder).not.toHaveTextContent('CmdOrCtrl');
  });

  it('says so when a hotkey is unbound', () => {
    renderControl(def('hotkey.surface.settings'), '');
    expect(screen.getByRole('button', { name: 'Open settings' })).toHaveTextContent('Not set');
  });

  it('captures a chord pressed after the field is armed', async () => {
    const { onChange, user } = renderControl(def('hotkey.surface.settings'), '');
    await user.click(screen.getByRole('button', { name: 'Open settings' }));
    await user.keyboard('{Meta>}{Alt>}k{/Alt}{/Meta}');
    expect(onChange).toHaveBeenCalledWith('CmdOrCtrl+Alt+K');
  });

  it('unbinds on a bare ⌫', async () => {
    const { onChange, user } = renderControl(def('hotkey.pin'), 'Alt+P');
    await user.click(screen.getByRole('button', { name: 'Pin item' }));
    await user.keyboard('{Backspace}');
    expect(onChange).toHaveBeenCalledWith('');
  });
});

describe('stringList', () => {
  it('lists each entry with its own remove control', () => {
    renderControl(def('clipboard.ignoredApps'), ['com.agilebits.onepassword7', 'com.apple.Safari']);
    expect(screen.getByText('com.agilebits.onepassword7')).toBeInTheDocument();
    expect(
      screen.getByRole('button', { name: 'Remove com.agilebits.onepassword7' }),
    ).toBeInTheDocument();
  });

  it('adds an entry on Enter', async () => {
    const { onChange, user } = renderControl(def('clipboard.ignoredApps'), []);
    await user.type(
      screen.getByRole('textbox', { name: /^Add to Never capture/ }),
      'com.apple.Terminal{Enter}',
    );
    expect(onChange).toHaveBeenCalledWith(['com.apple.Terminal']);
  });

  it('removes the entry that was asked for, not the last one', async () => {
    const { onChange, user } = renderControl(def('clipboard.ignoredApps'), ['a.one', 'b.two']);
    await user.click(screen.getByRole('button', { name: 'Remove a.one' }));
    expect(onChange).toHaveBeenCalledWith(['b.two']);
  });

  it('refuses a duplicate rather than adding it twice', async () => {
    const { onChange, user } = renderControl(def('clipboard.ignoredApps'), ['a.one']);
    await user.type(screen.getByRole('textbox', { name: /^Add to/ }), 'a.one{Enter}');
    expect(onChange).not.toHaveBeenCalled();
    expect(screen.getByRole('alert')).toHaveTextContent('already listed');
  });

  it('adds a pattern as typed, to a list that is not of apps', async () => {
    const { onChange, user } = renderControl(def('clipboard.ignoredRegexps'), ['^sk-']);
    expect(screen.getByRole('button', { name: 'Remove ^sk-' })).toBeInTheDocument();
    await user.type(screen.getByRole('textbox', { name: /^Add to Never capture text/ }), 'ghp_.*{Enter}');
    expect(onChange).toHaveBeenCalledWith(['^sk-', 'ghp_.*']);
  });
});

describe('color', () => {
  it('offers a swatch and a hex field over the same value', () => {
    renderControl(def('appearance.highlightColor'), '#1E40AF');
    expect(screen.getByLabelText('Highlight colour')).toHaveValue('#1e40af');
    expect(screen.getByRole('textbox', { name: 'Highlight colour hex value' })).toHaveValue(
      '#1E40AF',
    );
  });

  it('accepts a hex code typed by hand', async () => {
    const { onChange, user } = renderControl(def('appearance.highlightColor'), '#1E40AF');
    const hex = screen.getByRole('textbox', { name: /hex value/ });
    await user.clear(hex);
    await user.type(hex, '#b91c1c{Enter}');
    expect(onChange).toHaveBeenCalledWith('#B91C1C');
  });

  it('explains a hex code it cannot use instead of silently keeping the old one', async () => {
    const { onChange, user } = renderControl(def('appearance.highlightColor'), '#1E40AF');
    const hex = screen.getByRole('textbox', { name: /hex value/ });
    await user.clear(hex);
    await user.type(hex, 'reddish{Enter}');
    expect(onChange).not.toHaveBeenCalled();
    expect(screen.getByRole('alert')).toHaveTextContent('six-digit hex');
  });

  // The native picker reports every intermediate colour of a drag as an `input`
  // event, and each save flushes settings.json to stable storage on the main
  // thread (~6 ms; sixty in a row measured half a second). Saved per event, a
  // drag spent the main thread on the disk.
  it('shows every colour of a drag at once but saves only the one it settles on', () => {
    vi.useFakeTimers();
    try {
      const { onChange } = renderControl(def('appearance.highlightColor'), '#1E40AF');
      const swatch = screen.getByLabelText('Highlight colour');

      for (const step of ['#100000', '#200000', '#300000']) {
        fireEvent.input(swatch, { target: { value: step } });
      }
      expect(swatch).toHaveValue('#300000');
      expect(screen.getByRole('textbox', { name: /hex value/ })).toHaveValue('#300000');
      expect(onChange).not.toHaveBeenCalled();

      act(() => vi.advanceTimersByTime(SWATCH_SETTLE_MS));
      expect(onChange).toHaveBeenCalledTimes(1);
      expect(onChange).toHaveBeenCalledWith('#300000');
    } finally {
      vi.useRealTimers();
    }
  });

  // The coalescing must never cost the user the colour they chose: closing the
  // pane mid-drag is the likeliest way to leave before the drag settles.
  it('saves a drag still settling when the pane closes', () => {
    vi.useFakeTimers();
    try {
      const { onChange, unmount } = renderControl(def('appearance.highlightColor'), '#1E40AF');
      fireEvent.input(screen.getByLabelText('Highlight colour'), { target: { value: '#abcdef' } });

      unmount();

      expect(onChange).toHaveBeenCalledTimes(1);
      expect(onChange).toHaveBeenCalledWith('#ABCDEF');
    } finally {
      vi.useRealTimers();
    }
  });

  // Dismissing the hub hides the panel rather than unmounting it (`close` calls
  // `hide_surface` and nothing else), so the unmount save above never runs — and
  // a hidden WKWebView may throttle the settle timer. Hiding the page is a save.
  it('saves a drag still settling when the page is hidden', () => {
    vi.useFakeTimers();
    try {
      const { onChange } = renderControl(def('appearance.highlightColor'), '#1E40AF');
      fireEvent.input(screen.getByLabelText('Highlight colour'), { target: { value: '#abcdef' } });

      Object.defineProperty(document, 'visibilityState', { configurable: true, get: () => 'hidden' });
      document.dispatchEvent(new Event('visibilitychange'));

      expect(onChange.mock.calls).toEqual([['#ABCDEF']]);
      act(() => vi.advanceTimersByTime(SWATCH_SETTLE_MS));
      expect(onChange).toHaveBeenCalledTimes(1);
    } finally {
      Reflect.deleteProperty(document, 'visibilityState');
      vi.useRealTimers();
    }
  });

  // The page going away entirely, which no React cleanup sees.
  it('saves a drag still settling when the page is torn down', () => {
    vi.useFakeTimers();
    try {
      const { onChange } = renderControl(def('appearance.highlightColor'), '#1E40AF');
      fireEvent.input(screen.getByLabelText('Highlight colour'), { target: { value: '#abcdef' } });

      window.dispatchEvent(new Event('pagehide'));

      expect(onChange.mock.calls).toEqual([['#ABCDEF']]);
    } finally {
      vi.useRealTimers();
    }
  });

  // What the user typed is newer than wherever the drag stopped, so the drag's
  // late save must not land on top of it.
  it('a hex code typed mid-drag is not overwritten when the drag settles', () => {
    vi.useFakeTimers();
    try {
      const { onChange } = renderControl(def('appearance.highlightColor'), '#1E40AF');
      fireEvent.input(screen.getByLabelText('Highlight colour'), { target: { value: '#abcdef' } });
      const hex = screen.getByRole('textbox', { name: /hex value/ });

      fireEvent.change(hex, { target: { value: '#B91C1C' } });
      fireEvent.keyDown(hex, { key: 'Enter' });
      act(() => vi.advanceTimersByTime(SWATCH_SETTLE_MS));

      expect(onChange.mock.calls).toEqual([['#B91C1C']]);
    } finally {
      vi.useRealTimers();
    }
  });
});

/**
 * Every text-shaped control commits on ↵, and ↵ is what accepts a candidate in Japanese,
 * Chinese and Korean input — so the first candidate a user accepted in a settings field
 * used to commit the setting with the composition still in it.
 *
 * Each field is sent the accepting ↵ in both shapes it arrives in (mid-composition, and
 * WebKit's, after `compositionend` with only `keyCode` 229 to say the input method took
 * it), then the user's own ↵ as the control. `fireEvent` rather than `userEvent`, because
 * `userEvent` has no way to say "an input method handled this key".
 */
describe('a composition in a field that commits on ↵', () => {
  function acceptCandidate(field: HTMLElement): void {
    fireEvent.keyDown(field, { key: 'Enter', code: 'Enter', isComposing: true, keyCode: 229 });
    fireEvent.keyDown(field, { key: 'Enter', code: 'Enter', isComposing: false, keyCode: 229 });
  }
  function pressEnter(field: HTMLElement): void {
    fireEvent.keyDown(field, { key: 'Enter', code: 'Enter', keyCode: 13 });
  }

  it('text: commits on the user’s ↵, not the input method’s', async () => {
    const { onChange, user } = renderControl(def('ai.defaultModel'), 'claude-opus-5');
    const field = screen.getByRole('textbox', { name: 'Default model' });
    await user.clear(field);
    await user.type(field, 'モデル');

    acceptCandidate(field);
    expect(onChange).not.toHaveBeenCalled();

    pressEnter(field);
    expect(onChange).toHaveBeenCalledWith('モデル');
  });

  it('int: commits on the user’s ↵, not the input method’s', async () => {
    // Full-width digits are composed, and WebKit lets an input method into a number field —
    // only `PasswordInputType` turns them off.
    const { onChange, user } = renderControl(def('appearance.previewWidth'), 450);
    const field = screen.getByRole('spinbutton');
    await user.clear(field);
    await user.type(field, '600');

    acceptCandidate(field);
    expect(onChange).not.toHaveBeenCalled();

    pressEnter(field);
    expect(onChange).toHaveBeenCalledWith(600);
  });

  it('stringList: adds on the user’s ↵, not the input method’s', async () => {
    const { onChange, user } = renderControl(def('clipboard.ignoredApps'), []);
    const field = screen.getByRole('textbox', { name: /^Add to Never capture/ });
    await user.type(field, 'jp.co.example');

    acceptCandidate(field);
    expect(onChange).not.toHaveBeenCalled();

    pressEnter(field);
    expect(onChange).toHaveBeenCalledWith(['jp.co.example']);
  });

  it('color: commits on the user’s ↵, not the input method’s', async () => {
    const { onChange, user } = renderControl(def('appearance.highlightColor'), '#1E40AF');
    const hex = screen.getByRole('textbox', { name: /hex value/ });
    await user.clear(hex);
    await user.type(hex, '#b91c1c');

    acceptCandidate(hex);
    expect(onChange).not.toHaveBeenCalled();
    // Nor told off: a half-typed hex is not one the user asked to use yet.
    expect(screen.queryByRole('alert')).not.toBeInTheDocument();

    pressEnter(hex);
    expect(onChange).toHaveBeenCalledWith('#B91C1C');
  });
});

/**
 * An edit made the moment a field appears stays made.
 *
 * Each text-shaped control keeps a draft of what is typed and follows the stored value when it
 * changes. It followed it in `useEffect`, and React runs a commit's passive effects in a later
 * task than the commit (it yields to paint first), so on a field drawn by an update React
 * scheduled — Settings draws its rows once Rust's values arrive, Bedrock's profile field once
 * the providers are listed — an edit made in that task was put back to the stored value by the
 * mount's own effect. That was the flake in `AiProviders.test.tsx`'s "saves a profile typed into
 * its row", which saved `defaultprimary1`.
 *
 * Each edit is made from a MutationObserver that sees its field arrive, so it lands in that
 * window every time.
 */
describe('an edit made the moment its field appears', () => {
  /** Draws `children` once `ready` resolves: an update React schedules, as Rust's answer is. */
  function Later({ ready, children }: { ready: Promise<void>; children: ReactNode }) {
    const [shown, setShown] = useState(false);
    useEffect(() => {
      void ready.then(() => setShown(true));
    }, [ready]);
    return shown ? <>{children}</> : null;
  }

  async function editOnArrival(
    target: SettingDef,
    value: unknown,
    role: 'textbox' | 'spinbutton',
    name: string,
    typed: string,
  ) {
    let open: () => void = () => undefined;
    const ready = new Promise<void>((resolve) => {
      open = resolve;
    });
    const onChange = vi.fn();
    render(
      <Later ready={ready}>
        <span id="lbl">{target.label}</span>
        <SettingControl def={target} value={value} controlId="ctl" labelId="lbl" onChange={onChange} />
      </Later>,
    );
    let edited = false;
    const observer = new MutationObserver(() => {
      const field = edited ? null : screen.queryByRole(role, { name });
      if (field === null) return;
      edited = true;
      fireEvent.change(field, { target: { value: typed } });
    });
    observer.observe(document.body, { childList: true, subtree: true });
    open();
    // Found while `findByRole` waits, so the field is drawn outside `act`, as the app draws it.
    const field = await screen.findByRole(role, { name }).finally(() => observer.disconnect());
    // Whatever the mount still had to run has run.
    await act(async () => {});
    expect(edited).toBe(true);
    return { field, onChange };
  }

  it('text', async () => {
    const { field, onChange } = await editOnArrival(
      def('ai.defaultModel'),
      'claude-opus-5',
      'textbox',
      'Default model',
      'claude-sonnet-5',
    );
    expect(field).toHaveValue('claude-sonnet-5');
    fireEvent.blur(field);
    expect(onChange).toHaveBeenCalledWith('claude-sonnet-5');
  });

  it('longText', async () => {
    const { field, onChange } = await editOnArrival(def('ai.aboutMe'), '', 'textbox', 'About me', 'I work in Leeds.');
    expect(field).toHaveValue('I work in Leeds.');
    fireEvent.blur(field);
    expect(onChange).toHaveBeenCalledWith('I work in Leeds.');
  });

  it('int', async () => {
    const { field, onChange } = await editOnArrival(
      def('appearance.previewWidth'),
      450,
      'spinbutton',
      'Preview width',
      '600',
    );
    expect(field).toHaveValue(600);
    fireEvent.blur(field);
    expect(onChange).toHaveBeenCalledWith(600);
  });

  it('color', async () => {
    const { field, onChange } = await editOnArrival(
      def('appearance.highlightColor'),
      '#1E40AF',
      'textbox',
      'Highlight colour hex value',
      '#B91C1C',
    );
    expect(field).toHaveValue('#B91C1C');
    fireEvent.blur(field);
    expect(onChange).toHaveBeenCalledWith('#B91C1C');
  });
});
