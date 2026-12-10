/**
 * Every write of a setting, in turn (`clipboard/inTurn.ts`) — for every surface of this webview:
 * Settings' own rows (`useSettingsStore`), the panel's chips (`clipboard/useSettings`) and Ask's
 * remembered choices (`ask/askIpc`).
 *
 * `set_setting` runs off the main thread since 0.4.0, and two writes in flight are two tasks on
 * the async runtime: nothing makes the first asked the first done. Ask AI switched on and then off
 * could land off-then-on — the setting on and ⌥Space grabbed while the switch on screen said off
 * (final hunt 040 #8) — and a hotkey recorded twice could keep the first chord. 0.3.0 ran them on
 * the main thread, one after another, so the order was the order they were asked in; this puts it
 * back where it is known, where the keys and clicks arrive.
 *
 * A read that must see a write it follows waits for it ([`afterSettingWrites`]): the vault's status
 * after a change of `vault.path` used to be asked before the new path had landed (#9), and answered
 * for the old one.
 */
import { invoke } from '../../ipc/client';
import { commandQueue } from '../clipboard/inTurn';

const inTurn = commandQueue();

/** Store one setting, after every write asked before it has answered. Rejects with Rust's own words. */
export function writeSettingInTurn(key: string, value: unknown): Promise<void> {
  return inTurn(() => invoke<void>('set_setting', { key, value }));
}

/** Resolves once every setting write asked so far has answered — refused ones included. */
export function afterSettingWrites(): Promise<void> {
  return inTurn(() => Promise.resolve());
}
