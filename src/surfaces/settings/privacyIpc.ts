/**
 * `privacy_facts` (`privacy::commands`): what Settings › Privacy states, from Rust's tables.
 */
import { useEffect, useState } from 'react';
import type { PrivacyFacts } from '@dibs/api';
import { invoke } from '../../ipc/client';

/** The facts, or the reason they could not be read — never nothing (AGENTS.md §1.1). */
export type PrivacyFactsState =
  | { readonly kind: 'loading' }
  | { readonly kind: 'ready'; readonly facts: PrivacyFacts }
  | { readonly kind: 'failed'; readonly error: string };

/** Read once per mount; a reply that lands after the pane closed is dropped. */
export function usePrivacyFacts(): PrivacyFactsState {
  const [state, setState] = useState<PrivacyFactsState>({ kind: 'loading' });
  useEffect(() => {
    let cancelled = false;
    invoke<PrivacyFacts>('privacy_facts').then(
      (facts) => {
        if (!cancelled) setState({ kind: 'ready', facts });
      },
      (error: unknown) => {
        if (!cancelled) setState({ kind: 'failed', error: error instanceof Error ? error.message : String(error) });
      },
    );
    return () => {
      cancelled = true;
    };
  }, []);
  return state;
}

/** The sentence a failed read is said with, where the list would be. */
export function failedText(error: string): string {
  return `Dibs could not load this list: ${error}`;
}
