/**
 * "Turn on what you use" — the card at the top of the Tour (spec 0.5.0 §6 item 5): the clipboard,
 * which is always on, then one switch for each thing a first run is offered (`firstRun.ts`).
 *
 * Each switch is the schema's own row (`SettingRow`) — its label, its tooltip shown outright, and
 * the backend's refusal on the row it is about — so the card and Settings › General cannot say
 * different things. Every value is read from `values` during render, and the card has no effect
 * and no listener: it writes only when a switch is pressed, through `onChoose`, whose key is a
 * [`FirstRunKey`] — the Tour still cannot be handed its own flag (`TourPane.tsx`'s NOTE).
 *
 * Under Ask AI, how Apple's on-device model stands on this Mac (`OnDeviceStatusPanel`): Dibs
 * turns Ask on by itself where that model answers (`ai::on_device`, the owner's decision of
 * 2026-10-28), so the switch can read on before anyone pressed it, and the panel says why. Then
 * what Ask keeps — its conversations, on this Mac, unless `ai.keepConversationHistory` is off
 * (`askKeepsLine`) — since the card names what Dibs keeps.
 */
import { Fragment } from 'react';
import { OnDeviceStatusPanel } from '../ask/OnDeviceStatus';
import { askKeepsLine, clipboardLine, firstRunDefs, isFirstRunKey, type FirstRunKey } from './firstRun';
import type { SettingDef } from './schema';
import { SettingRow } from './SettingRow';

export interface FirstRunChoicesProps {
  readonly defs: readonly SettingDef[];
  readonly values: Readonly<Record<string, unknown>>;
  readonly errors: Readonly<Record<string, string>>;
  readonly onChoose: (key: FirstRunKey, on: boolean) => void;
}

const TITLE_ID = 'dibs-tour-choices-title';

export function FirstRunChoices({ defs, values, errors, onChoose }: FirstRunChoicesProps) {
  const clipboard = clipboardLine(values, defs);
  const askKeeps = askKeepsLine(values, defs);
  return (
    <section className="dibs-tour-group dibs-tour-choices" aria-labelledby={TITLE_ID}>
      <h3 className="dibs-tour-group-title" id={TITLE_ID}>
        Turn on what you use
      </h3>
      <p className="dibs-tour-lede">Dibs keeps what you copy. The rest is yours to choose, here or later in Settings.</p>
      <div className="dibs-settings-card">
        {/* Not a control: there is nothing to turn off. What it keeps, and up to what size. */}
        <div className="dibs-set-row" data-kind="always">
          <div className="dibs-set-labelcell">
            <span className="dibs-set-label">Clipboard history</span>
          </div>
          {/* Nothing until the cap is known (`clipboardLine`). */}
          {clipboard !== null && (
            <div className="dibs-set-detailcell">
              <p className="dibs-set-tip">{clipboard}</p>
            </div>
          )}
        </div>
        {firstRunDefs(defs).map((def) => (
          <Fragment key={def.key}>
            <SettingRow
              def={def}
              value={values[def.key]}
              error={errors[def.key]}
              defs={defs}
              explain
              onChange={(next) => {
                if (isFirstRunKey(def.key)) onChoose(def.key, next === true);
              }}
            />
            {def.key === 'ai.enabled' && <OnDeviceStatusPanel variant="tour" />}
            {/* What Ask keeps, where, and how to stop it (`askKeepsLine`): the card names what Dibs keeps. */}
            {def.key === 'ai.enabled' && askKeeps !== null && (
              <div className="dibs-set-row" data-kind="note">
                <div className="dibs-set-detailcell">
                  <p className="dibs-set-tip">{askKeeps}</p>
                </div>
              </div>
            )}
          </Fragment>
        ))}
      </div>
    </section>
  );
}
