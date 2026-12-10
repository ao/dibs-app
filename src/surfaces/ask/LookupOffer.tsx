import './tools.css';

export interface LookupOfferProps {
  /** Who the results would go to, as the catalogue names it. */
  providerName: string;
  onTurnOn: () => void;
  onNotNow: () => void;
}

/**
 * The once-only question, when a question needs look-ups and they are off: whether Ask may search
 * the user's clips and notes, said with where the results would go. Nothing is sent until the
 * user answers; either answer sends the question, and neither is asked again (`ai.tools` on, or
 * `ai.offerLookups` off).
 */
export function LookupOffer({ providerName, onTurnOn, onNotNow }: LookupOfferProps) {
  return (
    <div className="ask-lookup-offer" role="group" aria-label="Turn on look-ups?">
      <p className="ask-lookup-text">
        Let Ask look things up in your clips and notes? What it finds is sent to {providerName}, with your question.
      </p>
      <div className="ask-tool-actions">
        <button type="button" className="ask-tool-allow" onClick={onTurnOn}>
          Turn on
        </button>
        <button type="button" className="ask-tool-deny" onClick={onNotNow}>
          Not now
        </button>
        <span className="ask-tool-note">Hidden clips are never searched, and every look-up is shown in the answer.</span>
      </div>
    </div>
  );
}
