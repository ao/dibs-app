/**
 * Whether a question is about the user's own things — what they copied, saved or wrote — which
 * is when Ask, with look-ups off, offers once to turn them on (`LookupOffer`).
 *
 * Deterministic and narrow, like every parser on this side of the model: past-tense "I copied",
 * "what did I write", "my notes", "my clipboard". "How do I copy a file" is a question about
 * copying, not about something copied, and does not match.
 */
const ABOUT_THE_USERS_OWN = [
  /\bi(?:'ve| have| had)?\s+(?:just\s+)?(?:copied|pasted|saved|wrote|written|noted|clipped|kept)\b/i,
  /\bwhat\s+did\s+i\s+(?:just\s+)?(?:copy|paste|save|write|note)\b/i,
  /\bmy\s+(?:clipboard|clips?|notes?|clip\s+history)\b/i,
  /\bclipboard\s+history\b/i,
];

export function wouldLookUp(question: string): boolean {
  return ABOUT_THE_USERS_OWN.some((pattern) => pattern.test(question));
}
