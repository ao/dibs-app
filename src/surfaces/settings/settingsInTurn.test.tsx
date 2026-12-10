/**
 * Every setting write goes to Rust one at a time, in the order it was asked — from Settings, from
 * the panel's chips and from Ask alike (final hunt 040 #8, #9).
 *
 * `set_setting` runs off the main thread since 0.4.0. Two writes in flight are two tasks, and
 * nothing makes the first asked the first done: Ask AI switched on then off could land off-then-on,
 * leaving the setting on and ⌥Space grabbed system-wide under a switch that said off; a hotkey
 * recorded twice could keep the first chord. And a read that follows a write — the vault's status
 * after `vault.path` changed — was asked before the write had landed, and answered for the old path.
 */
import { act, fireEvent, render, renderHook, screen } from '@testing-library/react';
import { afterEach, describe, expect, it } from 'vitest';

vi.mock('../../ipc/client', () => import('../clipboard/testing'));

import { callsTo, fake, holdCommand, resetFake } from '../clipboard/testing';
import { useSettings } from '../clipboard/useSettings';
import { writeSetting } from '../ask/askIpc';
import { useSettingsStore } from './useSettingsStore';
import { VaultSettingsRow } from './VaultSettingsRow';

const tick = () => act(() => new Promise<void>((done) => setTimeout(done, 30)));

afterEach(() => resetFake());

describe('Scenario: setting writes are sent in turn', () => {
  it('Settings: Ask AI on then off — the off waits for the on, and off is what is stored', async () => {
    resetFake();
    const { result } = renderHook(() => useSettingsStore());
    await tick();
    const release = holdCommand('set_setting');
    act(() => result.current.set('ai.enabled', true));
    act(() => result.current.set('ai.enabled', false));
    await tick();
    expect(callsTo('set_setting')).toHaveLength(1);
    release();
    await tick();
    expect(callsTo('set_setting').map((c) => c.args.value)).toEqual([true, false]);
    expect(fake.settings['ai.enabled']).toBe(false);
  });

  it('Settings: a hotkey recorded twice keeps the second chord', async () => {
    resetFake();
    const { result } = renderHook(() => useSettingsStore());
    await tick();
    const release = holdCommand('set_setting');
    act(() => result.current.set('hotkey.surface.clipboard', 'CmdOrCtrl+Shift+V'));
    act(() => result.current.set('hotkey.surface.clipboard', 'CmdOrCtrl+Shift+B'));
    await tick();
    expect(callsTo('set_setting')).toHaveLength(1);
    release();
    await tick();
    expect(fake.settings['hotkey.surface.clipboard']).toBe('CmdOrCtrl+Shift+B');
  });

  it('The panel and Settings share one turn: a chip write waits for a write from Settings', async () => {
    resetFake();
    const store = renderHook(() => useSettingsStore());
    const panel = renderHook(() => useSettings());
    await tick();
    const release = holdCommand('set_setting');
    act(() => store.result.current.set('clipboard.searchMode', 'exact'));
    act(() => panel.result.current.setSetting('clipboard.searchMode', 'regex'));
    await tick();
    expect(callsTo('set_setting')).toHaveLength(1);
    release();
    await tick();
    expect(fake.settings['clipboard.searchMode']).toBe('regex');
  });

  it("Ask's remembered choice waits for the write before it", async () => {
    resetFake();
    const release = holdCommand('set_setting');
    const first = writeSetting('ai.provider', 'anthropic');
    const second = writeSetting('ai.provider', 'openai');
    await tick();
    expect(callsTo('set_setting')).toHaveLength(1);
    release();
    await first;
    await second;
    expect(fake.settings['ai.provider']).toBe('openai');
  });

  it("A refused write holds nothing up, and is still said against its key", async () => {
    resetFake();
    const { result } = renderHook(() => useSettingsStore());
    await tick();
    fake.failures.set('set_setting', 'clipboard.historySize: 5000000 is outside the allowed range');
    act(() => result.current.set('clipboard.historySize', 5_000_000));
    await tick();
    expect(result.current.errors['clipboard.historySize']).toContain('outside the allowed range');
    fake.failures.delete('set_setting');
    act(() => result.current.set('clipboard.historySize', 500));
    await tick();
    expect(fake.settings['clipboard.historySize']).toBe(500);
  });
});

describe('Scenario: the vault status follows the vault.path write', () => {
  function Harness() {
    const store = useSettingsStore();
    return (
      <>
        <button type="button" onClick={() => store.set('vault.path', '/Users/me/Notes')}>
          set path
        </button>
        <VaultSettingsRow values={store.values} onSet={store.set} />
      </>
    );
  }

  it('When vault.path changes, Then its status is asked only after the write has landed', async () => {
    resetFake();
    render(<Harness />);
    await tick();
    const release = holdCommand('set_setting');
    const before = callsTo('vault_status').length;
    fireEvent.click(screen.getByRole('button', { name: 'set path' }));
    await tick();
    // The status for the new path is not asked while the path is still unsaved.
    expect(callsTo('vault_status')).toHaveLength(before);
    release();
    await tick();
    const order = fake.calls.map((c) => c.cmd);
    expect(order.lastIndexOf('vault_status')).toBeGreaterThan(order.lastIndexOf('set_setting'));
  });
});
