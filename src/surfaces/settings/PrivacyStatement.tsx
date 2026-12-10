/**
 * The statement Settings › Privacy opens with (DIBS-M84): what Dibs refuses, how much the user's
 * own lists exclude, the four routes on which a copied password is still recorded, that the
 * history is not encrypted, and how to hide a clip. Above every control, with nothing to open:
 * a route behind a disclosure is a route nobody reads.
 */
import { failedText, usePrivacyFacts } from './privacyIpc';
import { statement } from './privacyFacts';

const HEADING_ID = 'dibs-privacy-statement-heading';

export function PrivacyStatement({ values }: { readonly values: Readonly<Record<string, unknown>> }) {
  const loaded = usePrivacyFacts();
  if (loaded.kind === 'loading') return null;
  if (loaded.kind === 'failed') {
    return (
      <div className="dibs-privacy-statement" role="alert">
        <p className="dibs-set-hint">{failedText(loaded.error)}</p>
      </div>
    );
  }
  // During render, from `values`: an edit to a list below changes the count at once.
  const s = statement(loaded.facts, values);
  return (
    <div className="dibs-privacy-statement" role="group" aria-labelledby={HEADING_ID}>
      <h3 id={HEADING_ID} className="dibs-privacy-heading">
        {s.heading}
      </h3>
      <p>{s.refused}</p>
      <p>{s.lists}</p>
      <p>{s.cannotTellIntro}</p>
      <ul className="dibs-privacy-routes">
        {s.cannotTell.map((says) => (
          <li key={says}>{says}</li>
        ))}
      </ul>
      <p>{s.stored}</p>
      <p>{s.hide}</p>
    </div>
  );
}
