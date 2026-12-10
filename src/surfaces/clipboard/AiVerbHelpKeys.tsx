/**
 * The `?` Help sheet's line for the one-key verbs: ⌘⇧R, ⌘⇧S, ⌘⇧T, which work from every row —
 * on the row's own text where it has some, on what is typed where it has none (`aiVerbs.ts`).
 *
 * Beside the per-row keys (`keymap/HelpKeys`) rather than in their table: those are keys whose
 * meaning depends on the row, and the table refuses a key twice on one row kind — these mean the
 * same thing everywhere, as ⌘↵ does. Read from `VERB_KEYS`, the list `verbChord` matches, so the
 * sheet cannot name a chord the keymap does not answer. Not rows, for `HelpKeys`' reason: nothing
 * here is chosen with ↵.
 */
import { VERB_KEYS } from './aiVerbs';

export function AiVerbHelpKeys() {
  return (
    <section className="dibs-hub-helpkeys" aria-label="Keys on every row">
      <div className="dibs-hub-groupheader">Keys on every row</div>
      <dl className="dibs-hub-helpkeys-kinds">
        <div className="dibs-hub-helpkeys-kind" data-kind="every">
          <dt>Any row, with AI</dt>
          <dd>
            {VERB_KEYS.map((entry) => (
              <span key={entry.verb} className="dibs-hub-helpkey">
                <kbd>{entry.keys}</kbd> {entry.label}
              </span>
            ))}
          </dd>
        </div>
      </dl>
    </section>
  );
}
