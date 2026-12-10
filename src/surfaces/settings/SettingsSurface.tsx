/**
 * The settings surface — a loop over the schema, not sixty components.
 *
 * Sidebar of sections, one card of rows per section, and a filter over label,
 * key, section and tooltip because the shipped schema already outruns scanning
 * and parity takes it to ~60 (spec §7.3). The count itself is `schema()`'s, not
 * this comment's — see `SettingControl.tsx`'s note on why no file here states it.
 *
 * Everything that could have been hardcoded is read from
 * `get_settings_schema` instead: which settings exist, what kind of control each
 * one needs, its range, its variants, its default, its explanation, and which
 * other setting it depends on. Appending a preference in
 * `src-tauri/src/settings/schema.rs` makes it appear here, in the right section,
 * with the right control — no edit to this file.
 *
 * Except where a few settings are only meaningful together: `settingBlock` names the ones a
 * bespoke block draws instead, today Ask's provider and model (`AiProviders`).
 *
 * Loaded by `src/main.tsx` as `?surface=settings`. That router is
 * orchestrator-owned, so this file is a default export waiting to be wired in.
 */
import { useEffect, useMemo, useRef, useState } from 'react';
import { OnDeviceStatusPanel } from '../ask/OnDeviceStatus';
import { AiProviders } from './AiProviders';
import { DeletedItemsRow } from './DeletedItemsRow';
import { DoubleTapStatus } from './DoubleTapStatus';
import { NetworkCalls } from './NetworkCalls';
import { PrivacyStatement } from './PrivacyStatement';
import { ReclaimRow } from './ReclaimRow';
import { ImportRow } from './ImportRow';
import { ExportRow } from './ExportRow';
import { VaultSettingsRow } from './VaultSettingsRow';
import { SyncSettingsRow } from '../sync/SyncSettingsRow';
import { PermissionsPane } from './PermissionsPane';
import { SettingRow } from './SettingRow';
import { TourPane } from './TourPane';
import {
  asString,
  groupBySection,
  isEnabledBy,
  matchesQuery,
  settingBlock,
  type SettingDef,
} from './schema';
import { formatAccelerator, sameChord, type ChordConflict } from './hotkey';
import { fixedChordsFor, type FixedChord } from '../clipboard/keymap/fixedChords';
import { EXTRA_PANES, isExtraPane, paneFromRequest } from './panes';
import { useSettingsStore } from './useSettingsStore';
import './settings.css';

/**
 * The chord the panel keeps for itself that `typed`, the keystroke being recorded, is — by the
 * panel's own matcher alone, which knows what that key types on this layout — or, for a stored
 * `accelerator` with no keystroke to ask, that it is by key among those the panel matches by key.
 */
function fixedChordUnder(key: string, accelerator: string, typed?: KeyboardEvent): FixedChord | undefined {
  const chords = fixedChordsFor(key);
  if (typed !== undefined) return chords.find((chord) => chord.matches(typed));
  return chords.find((chord) => chord.stored.some((stored) => sameChord(stored, accelerator)));
}

export interface SettingsSurfaceProps {
  /**
   * Which screen to open on — a section name, `"tour"`, or `"permissions"`.
   *
   * Comes from Rust's `surface:shown` payload, which is how the status item, ⌘, and
   * the first-run tour all land somewhere specific.
   */
  readonly initialPane?: string | null;
  /**
   * Leave Settings. Present when this is a pane of the hub, absent in the browser
   * dev harness where there is nothing to go back to — so the Done button appears
   * exactly when it can do something.
   */
  readonly onClose?: () => void;
  /**
   * Told once the Tour pane has mounted — the hub's ack for the first-run Tour (`tour_shown`).
   * Passed only while that Tour is waiting to be acknowledged, so a Tour opened from General
   * says nothing.
   */
  readonly onTourShown?: () => void;
}

export function SettingsSurface({ initialPane, onClose, onTourShown }: SettingsSurfaceProps = {}) {
  const store = useSettingsStore();
  const [query, setQuery] = useState('');
  const [chosenSection, setChosenSection] = useState<string | null>(
    () => paneFromRequest(initialPane) ?? null,
  );

  const { defs, values, errors, value, set } = store;
  const searching = query.trim() !== '';

  /**
   * A later pane request wins.
   *
   * The hub keeps this component mounted across opens, so a second ⌘, or a tray click
   * naming a different pane arrives as a prop change rather than as a fresh mount. An
   * initial-state-only read would honour the first request of the session and ignore
   * every one after it.
   */
  // The nav lists every section, whatever the filter shows, so it never reshuffles
  // under the pointer while typing. Tour and Permissions lead — see `panes.ts`.
  const sectionNames = useMemo(
    () => [...EXTRA_PANES, ...groupBySection(defs).map((g) => g.name)],
    [defs],
  );

  useEffect(() => {
    if (typeof initialPane !== 'string' || initialPane.trim() === '') return;
    // Matched against the schema's own section names as well as the two extra panes,
    // because Rust documents `pane` as either — so a future "take me to Hotkeys" needs
    // no new wire vocabulary. Case-insensitively, since Rust sends `"tour"` and the
    // sidebar says `"Tour"`: the section names are user-visible copy and must stay free
    // to change without breaking the wire.
    const wanted = initialPane.trim().toLowerCase();
    const resolved =
      paneFromRequest(initialPane) ??
      sectionNames.find((name) => name.toLowerCase() === wanted) ??
      null;
    if (resolved === null) return;
    setChosenSection(resolved);
    // A pane and a filter are two different intentions; landing on Permissions with a
    // stale search still in the box would show search results instead.
    setQuery('');
  }, [initialPane, sectionNames]);
  const activeSection = chosenSection ?? sectionNames[0] ?? null;
  const showingExtra = !searching && isExtraPane(activeSection);

  const groups = useMemo(() => {
    // The two non-schema panes have no rows to filter, and asking for them would
    // render an empty card under the pane.
    if (showingExtra) return [];
    const visible = defs.filter(
      (def) =>
        matchesQuery(def, query) &&
        isEnabledBy(def, (key) => values[key]) &&
        (searching || def.section === activeSection),
    );
    return groupBySection(visible);
  }, [activeSection, defs, query, searching, showingExtra, values]);

  const matchCount = groups.reduce((n, g) => n + g.defs.length, 0);

  /** Whether `def`'s row is drawn: its `requires` gate is open. */
  const drawn = (def: SettingDef) => isEnabledBy(def, (key) => values[key]);
  const defByKey = useMemo(() => new Map(defs.map((def) => [def.key, def])), [defs]);

  /**
   * Chord collisions inside Dibs, caught before the write.
   *
   * The backend catches the other half — a chord another *application* already
   * owns is refused by `GlobalShortcut` and comes back as an inline error on the
   * row. Neither case silently wins.
   *
   * Only against rows that are drawn. A row behind a closed gate holds no chord Rust
   * honours — Ask's ⌥Space is not registered while Ask AI is off — and "already used by
   * Ask AI" over a pane with no such row named a control the user could not find. What
   * that permits, a clash that appears when the gate opens, is reported by
   * `standingConflict` below and, for a global chord, by the hotkey banner.
   */
  const conflictFor =
    (key: string): ChordConflict =>
    (accelerator, typed) => {
      // And the panel's own chords that are no setting, for every hotkey of the panel's: one rule,
      // and the row says why (`keymap/fixedChords.ts`). The keystroke being recorded is judged by
      // the panel's own matchers, as this layout types it — ⌘. is whichever key types a full stop.
      const fixed = fixedChordUnder(key, accelerator, typed);
      if (fixed !== undefined) {
        return `${formatAccelerator(accelerator)} is the panel's own key for “${fixed.label}”, so a shortcut set here cannot use it — record a different chord.`;
      }
      for (const def of defs) {
        if (def.kind.type !== 'hotkey' || def.key === key || !drawn(def)) continue;
        const other = asString(value(def.key), asString(def.default));
        if (other !== '' && sameChord(other, accelerator)) return `${formatAccelerator(accelerator)} is already used by “${def.label}”.`;
      }
      return null;
    };

  /**
   * A chord this drawn row shares with another drawn row, said on the row.
   *
   * `conflictFor` stops a clash being *recorded*; this is for one that already exists —
   * because opening a gate revealed it (⌘⇧A taken by Pin while Ask AI was off), or because
   * settings.json was edited by hand. An in-window chord is registered with nobody, so
   * without this the hub would simply honour one of the two and the other would do
   * nothing (AGENTS.md §1.1).
   */
  const standingConflict = (def: SettingDef): string | undefined => {
    if (def.kind.type !== 'hotkey') return undefined;
    const mine = asString(value(def.key), asString(def.default));
    if (mine === '') return undefined;
    // One the panel keeps for itself, from before the rule or from a hand-edited settings.json.
    const fixed = fixedChordUnder(def.key, mine);
    if (fixed !== undefined) {
      return `${formatAccelerator(mine)} is the panel's own key for “${fixed.label}”, so only one of them can work — record a different chord.`;
    }
    for (const other of defs) {
      if (other.key === def.key || other.kind.type !== 'hotkey' || !drawn(other)) continue;
      const theirs = asString(value(other.key), asString(other.default));
      if (theirs !== '' && sameChord(theirs, mine)) {
        return `${formatAccelerator(mine)} is also used by “${other.label}”, so only one of them can work — record a different chord for one of them.`;
      }
    }
    return undefined;
  };

  return (
    <div className="dibs-root dibs-settings">
      <aside className="dibs-set-sidebar">
        {/* The pane covers the hub, its footer and action bar included, so this row is what moves
            the window here: the title and the space beside it, never Done, which takes its own
            press. A drag region, deep, as the hub's chrome is (`ClipboardSurface`'s field row says
            how Tauri's walk goes).

            The row, not the sidebar. The sidebar was, and it was also the scroll container: at the
            400 px minimum the sections overflow it, and a press on its scrollbar moved the window
            instead (re-check of fx-drag, #12). The sections scroll on their own now, under this
            row, which never scrolls away (`settings.css`). And a press on the sidebar's blank space
            takes the focus from a field again, which commits its draft, as it did before. */}
        <div className="dibs-set-titlerow" data-tauri-drag-region="deep">
          <h1 className="dibs-set-title">Settings</h1>
          {/* Only when there is somewhere to go back to. This is a pane of the hub now,
              so there is no title bar and no close button — ⎋ works, and a visible
              button is what a pointer user needs. */}
          {onClose !== undefined && (
            <button type="button" className="dibs-set-close" onClick={onClose}>
              Done <kbd>⎋</kbd>
            </button>
          )}
        </div>

        <input
          className="dibs-input dibs-set-search"
          type="search"
          placeholder="Search"
          aria-label="Search settings"
          value={query}
          onChange={(e) => setQuery(e.target.value)}
          spellCheck={false}
          autoFocus
        />

        <SectionNav
          sections={sectionNames}
          // Nothing is selected while filtering: results span sections, so a
          // highlighted "General" would be claiming something untrue.
          active={searching ? null : activeSection}
          onSelect={(name) => {
            setChosenSection(name);
            setQuery('');
          }}
        />
      </aside>

      <main
        className="dibs-set-main"
        role="tabpanel"
        {...(searching || activeSection === null
          ? { 'aria-label': 'Search results' }
          : { 'aria-labelledby': tabId(activeSection) })}
      >
        {store.loading && <p className="dibs-set-status">Loading settings…</p>}

        {showingExtra && activeSection === 'Tour' && (
          <TourPane
            values={values}
            // No `set` for the pane itself. It is mounted for one render whenever Settings opens
            // to any other section — Tour is the sidebar's first entry, so it is the fallback
            // until the requested pane resolves — and anything it wrote on mount would be
            // written for someone who only came to change a preference. `set` reaches only the
            // first-run card (`choices`, below), and only on a press of one of its four switches.
            // Finishing the tour leaves Settings altogether when there is somewhere to
            // go — the point of the tour is to get you *into* the app.
            onDone={onClose ?? (() => setChosenSection('Permissions'))}
            onShowPermissions={() => setChosenSection('Permissions')}
            onShown={onTourShown}
            // The first-run card: the schema's rows and the one setter every pane uses, so a
            // switch there is the same write as its row in General or Ask. Written only on a
            // press (`FirstRunChoices` has no effect); the keys are the card's four, by type.
            choices={{ defs, values, errors, onChoose: (key, on) => set(key, on) }}
          />
        )}

        {showingExtra && activeSection === 'Permissions' && (
          <PermissionsPane onShowTour={() => setChosenSection('Tour')} />
        )}

        {!store.loading && searching && (
          <p className="dibs-set-status" role="status">
            {matchCount === 0
              ? `No settings match “${query.trim()}”.`
              : `${matchCount} of ${defs.length} settings match “${query.trim()}”.`}
          </p>
        )}

        {groups.map((group) => (
          <section key={group.name} className="dibs-set-section">
            <h2 className="dibs-set-section-title">{group.name}</h2>
            <div className="dibs-settings-card">
              {/* What Dibs does with a copied password, above every Privacy control (DIBS-M84). */}
              {group.name === 'Privacy' && <PrivacyStatement values={values} />}
              {/* How Apple's on-device model stands, first in Ask — drawn here only while the
                  provider list is not, which draws it at its own top: the list is behind Ask's
                  switch, and the owner's first-run case is exactly Ask off with Apple
                  Intelligence off, where Settings › Ask said nothing about the model at all. */}
              {group.name === 'Ask' && !group.defs.some((def) => settingBlock(def) === 'aiProviders') && (
                <OnDeviceStatusPanel variant="settings" />
              )}
              {group.defs.map((def, i) => {
                // Indented under its parent only when the parent is in this section: the
                // Ask chords live under Hotkeys but switch with Ask AI, and indenting them
                // made them read as part of whichever hotkey happened to sit above.
                const dependent =
                  def.requires !== null && defByKey.get(def.requires)?.section === def.section;
                const block = settingBlock(def);
                // The sync folder is drawn by Settings › Sync's own row, below, and only moved
                // through its Choose folder… (`settingBlock`).
                if (block === 'syncFolder') return null;
                if (block !== null) {
                  // Drawn once, where the first of its settings would have been — so a search
                  // that matched only the model still finds the list, in the list's place.
                  if (group.defs.findIndex((d) => settingBlock(d) === block) !== i) return null;
                  return (
                    <AiProviders
                      key={`block:${block}`}
                      values={values}
                      errors={errors}
                      onChange={set}
                      dependent={dependent}
                      defs={defByKey}
                    />
                  );
                }
                return (
                  <SettingRow
                    key={def.key}
                    def={def}
                    value={value(def.key)}
                    error={errors[def.key] ?? standingConflict(def)}
                    dependent={dependent}
                    conflictFor={def.kind.type === 'hotkey' ? conflictFor(def.key) : undefined}
                    defs={defs}
                    onChange={(next) => set(def.key, next)}
                  />
                );
              })}
              {/* Not a preference, so not a schema row: a count to read and a verb to run
                  (`DeletedItemsRow`). Under Storage because it is the disk a delete has not
                  given back yet. */}
              {/* Whether "Tap ⌘ twice" is working right now, and why not (`DoubleTapStatus`). */}
              {group.name === 'Hotkeys' && (
                <DoubleTapStatus
                  values={values}
                  onShowPermissions={() => setChosenSection('Permissions')}
                />
              )}
              {group.name === 'Storage' && <DeletedItemsRow />}
              {/* The same kind of row: screenshots stored as a PNG and a TIFF from before the
                  TIFF was rebuilt instead (`ReclaimRow`). */}
              {group.name === 'Storage' && <ReclaimRow />}
              {/* Every network call and its switch, after the Privacy controls (`privacy::network`). */}
              {group.name === 'Privacy' && <NetworkCalls values={values} />}
              {/* Bring a history from Maccy, Clipy or Flycut, and Undo it (`ImportRow`); and
                  everything to a folder of plain files (`ExportRow`). */}
              {group.name === 'Storage' && <ImportRow />}
              {group.name === 'Storage' && <ExportRow />}
              {/* Which vault, what is indexed, and its verbs (`VaultSettingsRow`). */}
              {group.name === 'Obsidian' && <VaultSettingsRow values={values} onSet={set} />}
              {/* The folder, the Macs, the recovery code, joining and "Erase synced data"
                  (`SyncSettingsRow`). */}
              {group.name === 'Sync' && <SyncSettingsRow values={values} onSet={set} />}
            </div>
          </section>
        ))}
      </main>

      {store.loadError !== null && (
        // `useSettingsStore` has always had `reload`; leaving it unwired made a transient read
        // failure an empty pane whose only action was Dismiss. The backend reason and the action
        // that can change it stay together, as the hotkey-conflict banner does.
        <div className="dibs-toast" data-variant="error" role="alert" aria-live="assertive">
          Could not load settings — {store.loadError}{' '}
          <button type="button" className="dibs-toast-action" onClick={store.reload}>
            Retry
          </button>
        </div>
      )}
    </div>
  );
}

function tabId(section: string): string {
  return `dibs-set-tab-${section.replace(/[^a-zA-Z0-9]+/g, '-')}`;
}

interface SectionNavProps {
  sections: readonly string[];
  active: string | null;
  onSelect: (section: string) => void;
}

/**
 * Vertical tablist with a roving tabindex: one Tab stop for the whole sidebar,
 * arrows to move inside it, Home/End to jump. Sixty preferences are only
 * reachable by keyboard if the *navigation* is.
 */
function SectionNav({ sections, active, onSelect }: SectionNavProps) {
  const refs = useRef<(HTMLButtonElement | null)[]>([]);
  const current = active === null ? -1 : sections.indexOf(active);

  const moveTo = (index: number) => {
    const clamped = Math.max(0, Math.min(index, sections.length - 1));
    const next = sections[clamped];
    if (next === undefined) return;
    onSelect(next);
    refs.current[clamped]?.focus();
  };

  return (
    <div
      className="dibs-set-nav"
      role="tablist"
      aria-orientation="vertical"
      aria-label="Settings sections"
      onKeyDown={(e) => {
        if (e.key === 'ArrowDown') {
          e.preventDefault();
          moveTo(current + 1);
        } else if (e.key === 'ArrowUp') {
          e.preventDefault();
          moveTo(current - 1);
        } else if (e.key === 'Home') {
          e.preventDefault();
          moveTo(0);
        } else if (e.key === 'End') {
          e.preventDefault();
          moveTo(sections.length - 1);
        }
      }}
    >
      {sections.map((section, i) => {
        const selected = section === active;
        return (
          <button
            key={section}
            ref={(el) => {
              refs.current[i] = el;
            }}
            type="button"
            role="tab"
            id={tabId(section)}
            aria-selected={selected}
            tabIndex={selected || (current === -1 && i === 0) ? 0 : -1}
            className="dibs-set-tab"
            onClick={() => onSelect(section)}
          >
            {section}
          </button>
        );
      })}
    </div>
  );
}

/** Named export for tests; default export for the surface router. */
export default SettingsSurface;
