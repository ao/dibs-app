/**
 * The Help sheet's key list: what each kind of row answers to, read from the chord table
 * (`rowChords.ts`) at the user's own chords — so rebinding pin to ⌥K changes this line, and a key
 * added to the table appears here without anyone remembering to.
 *
 * **Not rows.** The prefix rows above it are chosen with ↵; nothing here is, so nothing here is
 * in the listbox — a row the cursor can land on and ↵ cannot act on is AGENTS.md §1.1's dead
 * control. A description list under the rows, read by a screen reader as one.
 */
import { useEffect, useState } from 'react';
import { invoke } from '../../../ipc/client';
import type { EveryRowKey } from './everyRow';
import { LEVEL_KEYS, type LevelKey } from './levelKeys';
import type { HelpKeyGroup } from './rowChords';

export function HelpKeys({ groups }: { readonly groups: readonly HelpKeyGroup[] }) {
  if (groups.length === 0) return null;
  return (
    <section className="dibs-hub-helpkeys" aria-label="Keys on a row">
      <div className="dibs-hub-groupheader">Keys on a row</div>
      <dl className="dibs-hub-helpkeys-kinds">
        {groups.map((group) => (
          <div key={group.kind} className="dibs-hub-helpkeys-kind" data-kind={group.kind}>
            <dt>{group.title}</dt>
            <dd>
              {group.keys.map((key) => (
                <span key={key.id} className="dibs-hub-helpkey">
                  <kbd>{key.keys}</kbd> {key.label}
                </span>
              ))}
            </dd>
          </div>
        ))}
      </dl>
    </section>
  );
}

/**
 * The keys every row answers the same way (`everyRow.ts`): ⌘↵, ⌘Z, ⌘6–⌘9, and the one-key AI verbs
 * — on two lines, the second only where it does something.
 */
export function EveryRowHelpKeys({ keys }: { readonly keys: readonly EveryRowKey[] }) {
  const lines = [
    { id: 'any', title: 'Any row', keys: keys.filter((key) => key.group === 'any') },
    { id: 'ai', title: 'Any row, with AI', keys: keys.filter((key) => key.group === 'ai') },
  ].filter((line) => line.keys.length > 0);
  if (lines.length === 0) return null;
  return (
    <section className="dibs-hub-helpkeys" aria-label="Keys on every row">
      <div className="dibs-hub-groupheader">Keys on every row</div>
      <dl className="dibs-hub-helpkeys-kinds">
        {lines.map((line) => (
          <div key={line.id} className="dibs-hub-helpkeys-kind" data-kind={line.id === 'any' ? 'every' : 'ai'}>
            <dt>{line.title}</dt>
            <dd>
              {line.keys.map((key) => (
                <span key={key.id} className="dibs-hub-helpkey">
                  <kbd>{key.keys}</kbd> {key.label}
                </span>
              ))}
            </dd>
          </div>
        ))}
      </dl>
    </section>
  );
}

/**
 * The keys every row of a level shares — an open board's, and `;`'s (`levelKeys.ts`) — from the
 * matchers the hooks answer them with.
 */
export function LevelHelpKeys({ keys = LEVEL_KEYS }: { readonly keys?: readonly LevelKey[] }) {
  const lines = [
    { id: 'board', title: 'In a board', keys: keys.filter((key) => key.level === 'board') },
    { id: 'snippets', title: 'In ;', keys: keys.filter((key) => key.level === 'snippets') },
  ].filter((line) => line.keys.length > 0);
  if (lines.length === 0) return null;
  return (
    <section className="dibs-hub-helpkeys" aria-label="Keys in a board and in ;">
      <div className="dibs-hub-groupheader">Keys in a board and in ;</div>
      <dl className="dibs-hub-helpkeys-kinds">
        {lines.map((line) => (
          <div key={line.id} className="dibs-hub-helpkeys-kind" data-kind={`level-${line.id}`}>
            <dt>{line.title}</dt>
            <dd>
              {line.keys.map((key) => (
                <span key={key.id} className="dibs-hub-helpkey">
                  <kbd>{key.keys}</kbd> {key.label}
                </span>
              ))}
            </dd>
          </div>
        ))}
      </dl>
    </section>
  );
}

/**
 * Whether ⌘⇧T does anything on this Mac, for the Help sheet: with Ask on a model translates; with
 * it off, only macOS 26's on-device translation does (`translate::route`). Asked of Rust only while
 * the sheet is up and Ask is off — the one case the answer is not already known.
 */
export function useTranslates(sheetUp: boolean, askOn: boolean): boolean {
  const [onDevice, setOnDevice] = useState<boolean | null>(null);
  const asking = sheetUp && !askOn && onDevice === null;
  useEffect(() => {
    if (!asking) return;
    let gone = false;
    invoke<{ osVersion?: string }>('permissions_state')
      .then((report) => {
        if (!gone) setOnDevice((Number.parseInt(report.osVersion ?? '', 10) || 0) >= 26);
      })
      .catch(() => {
        if (!gone) setOnDevice(false);
      });
    return () => {
      gone = true;
    };
  }, [asking]);
  return askOn || onDevice === true;
}
