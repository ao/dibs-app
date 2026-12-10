/**
 * Live settings for the clipboard panel.
 *
 * Reads once via `get_settings`, then follows `settings:changed`, so a
 * preference edited in the Settings surface (or by another window) reaches this
 * panel while it is open — no reopen, no polling. That is the point of the
 * event existing.
 */
import { useCallback, useEffect, useMemo, useState } from 'react';
import { invoke } from '../../ipc/client';
import { onDibsEvent } from '../../ipc/events';
import { writeSettingInTurn } from '../settings/settingsIpc';
import {
  defaultSettingsMap,
  settingsView,
  type ClipboardSettingKey,
  type SettingsView,
} from './settings';

export interface UseSettings {
  readonly settings: SettingsView;
  /** Persist a preference. Optimistic: the panel reflects it immediately. */
  readonly setSetting: (key: ClipboardSettingKey, value: unknown) => void;
  /**
   * Whether `get_settings` has answered — or failed, after which the fallbacks are all there
   * will be. Until then every value is a fallback, and `ai.enabled` reads off for every
   * install, so a surface that would draw something different for "off" waits for this.
   */
  readonly loaded: boolean;
}

export function useSettings(): UseSettings {
  const [raw, setRaw] = useState<Record<string, unknown>>(defaultSettingsMap);
  const [loaded, setLoaded] = useState(false);

  useEffect(() => {
    let live = true;

    invoke<Record<string, unknown>>('get_settings')
      .then((loaded) => {
        // Merged over the fallbacks rather than replacing them: a backend that
        // has not yet declared a key must not blank the value this surface
        // needs to render (see settings.ts).
        if (live) setRaw((prev) => ({ ...prev, ...loaded }));
      })
      .catch((err) => console.error('[clipboard] get_settings failed', err))
      .finally(() => {
        if (live) setLoaded(true);
      });

    return () => {
      live = false;
    };
  }, []);

  useEffect(() => {
    let unlisten: (() => void) | undefined;
    let live = true;

    void onDibsEvent('settings:changed', ({ key, value }) => {
      setRaw((prev) => ({ ...prev, [key]: value }));
    }).then((off) => {
      if (live) unlisten = off;
      else off();
    });

    return () => {
      live = false;
      unlisten?.();
    };
  }, []);

  const setSetting = useCallback((key: ClipboardSettingKey, value: unknown) => {
    setRaw((prev) => ({ ...prev, [key]: value }));
    // In turn with every other write of this webview, Settings' included (`settings/settingsIpc.ts`).
    void writeSettingInTurn(key, value).catch((err) =>
      console.error(`[clipboard] set_setting ${key} failed`, err),
    );
  }, []);

  const settings = useMemo(() => settingsView(raw), [raw]);

  return { settings, setSetting, loaded };
}
