/**
 * `sync.settings` — which settings sync — as a checklist of settings by their labels.
 *
 * The setting stores setting keys, and nobody knows them: "Add an entry" asked for
 * `clipboard.searchMode`. This draws the same list as the settings it names, by the labels the
 * rest of Settings shows, grouped by section, and stores the same keys, so nothing about the
 * setting changed (`syncScope.ts` says why each rule holds):
 *
 * - **Only what can sync is offered.** A key in `local::NEVER_SYNCED` never syncs whatever the
 *   list says, so it is not a choice here.
 * - **The ignored apps and their allowlist switch are one choice**, because they sync as one pair:
 *   on stores both keys, off removes both.
 * - **Nothing else in the list is touched.** A key this build does not know, or one that never
 *   syncs, stays in the stored list as it was.
 * - **"Use the defaults"** stores the schema's default, `local::DEFAULT_SYNCED_SETTINGS`.
 *
 * Folded by default to one line — how many sync — because the list is long (every setting that can
 * sync), with a field that finds a setting by its label or section.
 */
import { useMemo, useState } from 'react';
import { groupBySection, type SettingDef } from '../schema';
import { isChosen, isDefault, syncChoices, withChoice, type SyncChoice } from '../syncScope';

export interface SyncedSettingsPickerProps {
  id: string;
  labelledBy: string;
  describedBy?: string | undefined;
  /** The stored keys. */
  values: readonly string[];
  /** The schema's default for `sync.settings`. */
  defaults: readonly string[];
  /** The whole schema: the settings to offer, by label and section. */
  defs: readonly SettingDef[];
  invalid?: boolean;
  onChange: (next: string[]) => void;
}

function matches(choice: SyncChoice, query: string): boolean {
  const words = query.trim().toLowerCase().split(/\s+/).filter((w) => w !== '');
  const hay = `${choice.label} ${choice.with ?? ''} ${choice.section} ${choice.keys.join(' ')}`.toLowerCase();
  return words.every((w) => hay.includes(w));
}

/** "16 of 49 settings sync", and whether that is the shipped choice. */
export function summary(chosen: number, offered: number, shipped: boolean): string {
  const counted = chosen === 1 ? `1 of ${offered} settings syncs` : `${chosen} of ${offered} settings sync`;
  return shipped ? `${counted} (the defaults).` : `${counted}.`;
}

export function SyncedSettingsPicker({
  id,
  labelledBy,
  describedBy,
  values,
  defaults,
  defs,
  invalid,
  onChange,
}: SyncedSettingsPickerProps) {
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState('');

  const choices = useMemo(() => syncChoices(defs), [defs]);
  const chosenCount = choices.filter((c) => isChosen(c, values)).length;
  const shipped = isDefault(values, defaults);

  // Grouped as Settings' own sections are ordered (`groupBySection`), through a stand-in def per
  // choice so the section order is the one rule both use.
  const groups = useMemo(() => {
    const shown = choices.filter((c) => matches(c, query));
    const byKey = new Map(shown.map((c) => [c.keys[0]!, c]));
    const stand = shown.map((c) => ({ ...defs.find((d) => d.key === c.keys[0])!, section: c.section }));
    return groupBySection(stand).map((g) => ({ name: g.name, choices: g.defs.map((d) => byKey.get(d.key)!) }));
  }, [choices, defs, query]);

  const listId = `${id}-list`;

  return (
    <div
      className="dibs-set-listedit"
      id={id}
      role="group"
      aria-labelledby={labelledBy}
      aria-describedby={describedBy}
      aria-invalid={invalid || undefined}
    >
      <div className="dibs-set-inline">
        <span className="dibs-set-hint">{summary(chosenCount, choices.length, shipped)}</span>
        <button
          type="button"
          className="dibs-set-button"
          aria-expanded={open}
          aria-controls={open ? listId : undefined}
          onClick={() => setOpen((was) => !was)}
        >
          {open ? 'Done' : 'Choose…'}
        </button>
        {!shipped && (
          <button type="button" className="dibs-set-button" onClick={() => onChange([...defaults])}>
            Use the defaults
          </button>
        )}
      </div>

      {open && (
        <div className="dibs-set-synclist" id={listId}>
          <input
            type="search"
            className="dibs-input dibs-input-text"
            aria-label="Find a setting"
            placeholder="Find a setting"
            value={query}
            spellCheck={false}
            autoComplete="off"
            onChange={(e) => setQuery(e.target.value)}
          />
          {groups.length === 0 && <p className="dibs-set-hint">No setting that can sync matches “{query.trim()}”.</p>}
          {groups.map((group) => (
            <fieldset key={group.name} className="dibs-set-syncgroup">
              <legend>{group.name}</legend>
              {group.choices.map((choice) => (
                <label key={choice.keys.join('+')} className="dibs-set-syncchoice">
                  <input
                    type="checkbox"
                    checked={isChosen(choice, values)}
                    onChange={(e) => onChange(withChoice(values, choice, e.target.checked))}
                  />
                  <span>
                    {choice.label}
                    {choice.with !== null && (
                      <span className="dibs-set-syncwith"> — with “{choice.with}”: the two sync together</span>
                    )}
                  </span>
                </label>
              ))}
            </fieldset>
          ))}
        </div>
      )}
    </div>
  );
}
