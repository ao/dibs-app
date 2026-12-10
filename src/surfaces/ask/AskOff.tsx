/**
 * The Ask tab while Ask AI is off — which is how Dibs ships.
 *
 * The tab is on screen either way, because "otherwise users don't know it's an option", and
 * this is what is behind it: what Ask does, what turning it on means, and the switch.
 *
 * ## What this component deliberately cannot do
 *
 * Reach a provider, the network or the Keychain. It takes no handler but `onTurnOn`, and the one
 * thing it reads is Apple's on-device model's state (`OnDeviceStatusPanel`, `ask_on_device_status`)
 * — whether that model is on this Mac and switched on, which sends nothing and reads no key, and
 * which Rust answers with Ask off by design. So "while the switch is off nothing is sent and no
 * key is read" stays true by construction rather than by care: `AskSurface`, which does all of
 * those, is not mounted until the switch is on (`ClipboardSurface`).
 *
 * ## Why the state is here
 *
 * From 0.3.0 Ask is on by itself wherever Apple's model can answer (the owner, 2026-10-28), so a
 * user who sees this card is on a Mac where it cannot yet: Apple Intelligence switched off, the
 * model downloading, an Intel Mac or an older macOS — or they switched Ask off. The card says which,
 * in Rust's words, with the button that opens Apple Intelligence's settings when that is the fix,
 * and the other ways to an answer.
 *
 * The question a user typed before pressing ⌘5 is shown, not dropped. The hub empties its
 * field on the way into Ask, so the card is where the question waits until Ask is on and
 * the composer can take it.
 */
import { OnDeviceStatusPanel } from './OnDeviceStatus';

export interface AskOffProps {
  /** What was typed in the hub's field on the way in, if anything. */
  readonly question: string | null;
  readonly onTurnOn: () => void;
}

export function AskOff({ question, onTurnOn }: AskOffProps) {
  return (
    // Focusable, because this is where the hub puts the keyboard — on the card, not on its
    // switch (`focusAsk` says why).
    <section className="ask-setup ask-off" aria-label="Ask AI is off" tabIndex={-1}>
      <h2 className="ask-setup-title">Ask an AI, from Dibs</h2>
      {/* Every provider Ask has. Amazon Bedrock arrived in 0.1.7 and this card went on naming
          three plus a local model until 0.1.9's website screenshots showed it — and Bedrock is the
          one that signs in with an AWS profile rather than a key, so "your own API key" alone
          was not true of it either. */}
      <p className="ask-setup-text">
        Ask anything, or about a clip you copied — answered on this Mac by Apple's on-device model,
        by another model running on this Mac, or with your own API key for Anthropic, OpenAI or
        Google, or your AWS profile for Amazon Bedrock.
      </p>
      <OnDeviceStatusPanel variant="askOff" />
      {/* Not "nothing you copy is sent anywhere": with sync that is not this switch's to promise
          (final hunt 040, upgrade #8). What being off guarantees is the `ai.enabled` tooltip's. */}
      <p className="ask-setup-text ask-setup-note">
        While Ask AI is off, no AI provider is contacted and no API key is read. On, each question
        goes to the provider you choose with today's date, your time zone and your locale, and
        anything you attach; Ask looks in your clips and notes only if you let it.
      </p>
      {question !== null && (
        <p className="ask-setup-text ask-setup-question">
          Your question will be waiting: <q>{question}</q>
        </p>
      )}
      {/* Not the second click of a double-click: the Ask row in All opens this card on its first
          click, and the second then lands here, under the same pointer — turning on the switch
          that sends things off the machine, unasked. A deliberate click is a first click. */}
      <button
        type="button"
        className="ask-setup-action"
        onClick={(event) => {
          if (event.detail > 1) return;
          onTurnOn();
        }}
      >
        Turn on Ask AI
      </button>
    </section>
  );
}
