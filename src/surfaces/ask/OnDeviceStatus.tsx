/**
 * Apple's on-device model's state, wherever it is shown: under Ask AI's switch on the tour's first-run
 * card (`FirstRunChoices`; the tour's Ask step when no card is drawn), the top of Settings › Ask, and
 * Ask's off card. One component, so the three cannot say three different things.
 *
 * The headline and the sentence are Rust's (`ask_on_device_status`), drawn as sent: the state is
 * Rust's to know — Apple Intelligence's switch, the model's download, the Mac it runs on — and so
 * are its words. What this adds:
 *
 * - **"Open Apple Intelligence settings"**, when Rust says it can help (`canOpenSettings`: Apple
 *   silicon and macOS 26 with the switch off). It opens System Settings at Apple Intelligence &
 *   Siri (`ask_open_settings_pane`), and a refusal is said under it rather than swallowed (§1.1).
 * - **The ways out** while the model cannot answer — your own key, a local model, or skipping
 *   Ask — as where to go rather than as buttons none of the three hosts could honour (`onDevice.ts`).
 *
 * It never shows the one-time notice: that is the hub's alone (`useOnDeviceNotice`).
 */
import { useState } from 'react';
import { askOpenSettingsPane, errorMessage } from './askIpc';
import { waysOut } from './onDevice';
import type { OnDeviceStatus } from './types';
import { useOnDeviceStatus } from './useOnDeviceStatus';
import './onDevice.css';

export interface OnDeviceStatusViewProps {
  readonly status: OnDeviceStatus;
  /** Which screen it is on — a styling hook, and the name a test or a capture can find it by. */
  readonly variant: 'tour' | 'settings' | 'askOff';
}

export function OnDeviceStatusView({ status, variant }: OnDeviceStatusViewProps) {
  const [refused, setRefused] = useState<string | null>(null);
  const ways = waysOut(status);
  return (
    <section
      className="dibs-ondevice"
      data-variant={variant}
      data-state={status.state}
      data-reason={status.reason ?? undefined}
      aria-label="Apple on-device model"
    >
      <p className="dibs-ondevice-title">{status.title}</p>
      {status.detail.trim() !== '' && <p className="dibs-ondevice-detail">{status.detail}</p>}
      {status.canOpenSettings && (
        <button
          type="button"
          className="dibs-ondevice-action"
          onClick={() => {
            setRefused(null);
            askOpenSettingsPane('appleIntelligence').catch((err: unknown) =>
              setRefused(`System Settings did not open: ${errorMessage(err)}`),
            );
          }}
        >
          Open Apple Intelligence settings
        </button>
      )}
      {refused !== null && (
        <p className="dibs-ondevice-error" role="alert">
          {refused}
        </p>
      )}
      {ways.length > 0 && (
        <ul className="dibs-ondevice-ways" aria-label="Other ways to an answer">
          {ways.map((way) => (
            <li key={way.id} className="dibs-ondevice-way" data-way={way.id}>
              <b>{way.title}</b> — {way.where}
            </li>
          ))}
        </ul>
      )}
    </section>
  );
}

/** The state as it stands now, read and kept current by `useOnDeviceStatus`; nothing until it is known. */
export function OnDeviceStatusPanel({ variant }: { readonly variant: OnDeviceStatusViewProps['variant'] }) {
  const status = useOnDeviceStatus();
  return status === null ? null : <OnDeviceStatusView status={status} variant={variant} />;
}
