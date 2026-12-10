/**
 * One row: label, control, and everything the row has to say about itself.
 *
 * Three kinds of secondary text, deliberately not the same thing:
 *
 * - **hint** — derived, always visible, never authored. `= 2 GiB` under a byte
 *   count. It exists because the schema keeps that value an int.
 * - **tooltip** — the schema's own explanation. Hidden behind an ⓘ disclosure by
 *   default so the rows do not read as a wall of prose, *except* where the
 *   tooltip is a warning or where it defines the control's semantics (an int
 *   whose `0` means unlimited). Those are shown outright, because a warning
 *   behind a hover is a warning nobody read — spec §15.5.5 requires the
 *   concealed-type exception list to "state the risk plainly".
 * - **error** — the backend validator's own message, verbatim, inline, and
 *   sticky. Never a toast: a toast about `clipboard.historySize` shows up
 *   nowhere near `clipboard.historySize`.
 *
 * A row whose `requires` gate just opened is wrapped in a reveal that animates
 * its own height, so switching a parent on slides the dependent in instead of
 * shoving the rest of the section down a row.
 */
import { useState } from 'react';
import { SettingControl } from './SettingControl';
import type { ChordConflict } from './hotkey';
import { isWarning, unitHint, zeroMeansUnlimited, type SettingDef } from './schema';

export interface SettingRowProps {
  def: SettingDef;
  value: unknown;
  /** Backend rejection message for this key, if any. */
  error?: string | undefined;
  /** True when this row is only here because another setting is on. */
  dependent?: boolean;
  conflictFor?: ChordConflict | undefined;
  /** The whole schema, for a control that names other settings (`SettingControl`'s `defs`). */
  defs?: readonly SettingDef[] | undefined;
  /**
   * The tooltip shown outright rather than behind ⓘ — where the row is a decision being made, as on
   * the Tour's first-run card (`FirstRunChoices`): what off means is the thing being decided.
   */
  explain?: boolean;
  onChange: (value: unknown) => void;
}

export function SettingRow({
  def,
  value,
  error,
  dependent = false,
  conflictFor,
  defs,
  explain = false,
  onChange,
}: SettingRowProps) {
  const [tipOpen, setTipOpen] = useState(false);
  // What the *control* has to say about the value just entered — a chord another
  // Dibs hotkey owns, a chord that cannot be bound at all. Transient and owned
  // here rather than in the store, because nothing was written: the value on
  // disk is still the old one, so this is not a validation error about state.
  const [message, setMessage] = useState<string | null>(null);

  const slug = def.key.replace(/[^a-zA-Z0-9]+/g, '-');
  const controlId = `set-${slug}`;
  const labelId = `set-${slug}-label`;
  const tipId = `set-${slug}-tip`;
  const hintId = `set-${slug}-hint`;
  const errorId = `set-${slug}-error`;
  const messageId = `set-${slug}-message`;

  const warning = isWarning(def);
  const hint = unitHint(def, value);
  // A tooltip that defines what a value *means* is not a hint you go looking
  // for: `0` in `historySize` is unlimited, and the field says so only because
  // this line is always on screen.
  const tooltipAlwaysOn = explain || warning || zeroMeansUnlimited(def.kind, def.key);
  const tooltipShown = def.tooltip !== null && (tooltipAlwaysOn || tipOpen);

  // The backend's verdict wins. Once a write has actually been refused, a
  // leftover complaint about the chord you tried before it is stale, and two
  // simultaneous `role="alert"` elements in one row announce twice and read as
  // two separate problems.
  const messageShown = error === undefined && message !== null;

  const describedBy =
    [
      tooltipShown ? tipId : null,
      hint !== null ? hintId : null,
      error ? errorId : null,
      messageShown ? messageId : null,
    ]
      .filter((id): id is string => id !== null)
      .join(' ') || undefined;

  const hasDetail = hint !== null || tooltipShown || error !== undefined || messageShown;

  const row = (
    <div
      className="dibs-set-row"
      // `data-kind` lets the row give a wide control (a list editor) the whole
      // width instead of squeezing it into the control column.
      data-kind={def.kind.type}
      data-warning={warning || undefined}
      data-dependent={dependent || undefined}
    >
      <div className="dibs-set-labelcell">
        <span className="dibs-set-label" id={labelId}>
          {def.label}
        </span>
        {def.tooltip !== null && !tooltipAlwaysOn && (
          <button
            type="button"
            className="dibs-set-info"
            aria-label={`About ${def.label}`}
            aria-expanded={tipOpen}
            aria-controls={tipId}
            onClick={() => setTipOpen((open) => !open)}
          >
            ⓘ
          </button>
        )}
      </div>

      <div className="dibs-set-controlcell">
        <SettingControl
          def={def}
          value={value}
          controlId={controlId}
          labelId={labelId}
          describedBy={describedBy}
          invalid={error !== undefined}
          conflictFor={conflictFor}
          onMessage={setMessage}
          defs={defs}
          onChange={onChange}
        />
      </div>

      {/* Explanations sit under both columns, left-aligned and full width: a
          warning squeezed into the control column would wrap five times. */}
      {hasDetail && (
        <div className="dibs-set-detailcell">
          {hint !== null && (
            <p className="dibs-set-hint" id={hintId}>
              {hint}
            </p>
          )}

          {tooltipShown && (
            <p className={warning ? 'dibs-set-warning' : 'dibs-set-tip'} id={tipId}>
              {warning && (
                <span className="dibs-set-warning-glyph" aria-hidden>
                  ⚠
                </span>
              )}
              {def.tooltip}
            </p>
          )}

          {error !== undefined && (
            <p className="dibs-set-error" id={errorId} role="alert">
              {error}
            </p>
          )}

          {/* Same treatment as a backend rejection, because to the reader it is
              the same event: the value they just entered was not kept. */}
          {messageShown && (
            <p className="dibs-set-error" id={messageId} role="alert">
              {message}
            </p>
          )}
        </div>
      )}
    </div>
  );

  return dependent ? <div className="dibs-set-reveal">{row}</div> : row;
}
