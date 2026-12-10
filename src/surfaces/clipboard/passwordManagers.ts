/**
 * The password managers' bundle ids, read once from Rust (`privacy_facts`) for the hub's
 * `clipUncertain` (`format.ts`): the same table capture refuses by (`capture::secrecy`), so the hub
 * and Rust agree on which clips Ask may never read.
 *
 * A failed read leaves the list as it was. The marks Rust writes on a row (`markedConcealed`,
 * `derivedFromUncertain`) still count, and Rust's own gates refuse a password manager's clip
 * either way, with a sentence that reaches the screen.
 */
import type { PrivacyFacts } from '@dibs/api';
import { invoke } from '../../ipc/client';
import { knowPasswordManagers } from './format';

export async function loadPasswordManagers(): Promise<void> {
  try {
    const facts = await invoke<PrivacyFacts>('privacy_facts');
    knowPasswordManagers(facts.passwordManagers.map((manager) => manager.bundleId));
  } catch {
    // See the module comment: nothing worse than before, and Rust still refuses.
  }
}
