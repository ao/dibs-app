/**
 * *What leaves this Mac*, at the end of Settings › Privacy: every network call Rust lists
 * (`privacy::network`), where it goes, what it sends, when, and its switch's state — read from the
 * settings the pane holds, so switching one on below says On at once.
 */
import type { NetworkCallView } from '@dibs/api';
import { failedText, usePrivacyFacts } from './privacyIpc';
import { NETWORK_HEADING, NETWORK_INTRO, NOT_OWN_HEADING, networkState } from './privacyFacts';

const HEADING_ID = 'dibs-network-calls-heading';

function Call({ call, values }: { readonly call: NetworkCallView; readonly values: Readonly<Record<string, unknown>> }) {
  const state = networkState(call, values);
  return (
    <li className="dibs-network-call">
      <span className="dibs-network-what">{call.what}</span>
      {state !== null && <span className="dibs-network-state">{state}</span>}
      {call.hosts.length > 0 && (
        <span className="dibs-network-hosts">
          {call.hosts.map((host) => (
            <code key={host}>{host}</code>
          ))}
        </span>
      )}
      <p className="dibs-set-hint">{call.sends}</p>
      <p className="dibs-set-hint">{call.when}</p>
    </li>
  );
}

export function NetworkCalls({ values }: { readonly values: Readonly<Record<string, unknown>> }) {
  const loaded = usePrivacyFacts();
  if (loaded.kind === 'loading') return null;
  if (loaded.kind === 'failed') {
    return (
      <div className="dibs-network-calls" role="alert">
        <p className="dibs-set-hint">{failedText(loaded.error)}</p>
      </div>
    );
  }
  const own = loaded.facts.network.filter((call) => call.connection === 'socket');
  const others = loaded.facts.network.filter((call) => call.connection !== 'socket');
  return (
    <section className="dibs-network-calls" aria-labelledby={HEADING_ID}>
      <h3 id={HEADING_ID} className="dibs-privacy-heading">
        {NETWORK_HEADING}
      </h3>
      <p>{NETWORK_INTRO}</p>
      <ul className="dibs-network-list">
        {own.map((call) => (
          <Call key={call.id} call={call} values={values} />
        ))}
      </ul>
      <h4 className="dibs-network-subheading">{NOT_OWN_HEADING}</h4>
      <ul className="dibs-network-list">
        {others.map((call) => (
          <Call key={call.id} call={call} values={values} />
        ))}
      </ul>
    </section>
  );
}
