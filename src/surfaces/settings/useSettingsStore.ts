/**
 * Schema + values + per-key validation errors.
 *
 * Three commands and nothing else: `get_settings_schema` (what exists),
 * `get_settings` (what it is), `set_setting` (change one). Everything the UI
 * renders comes from the first; this hook never carries a default of its own,
 * because a default living here would be a second source of truth against
 * `src-tauri/src/settings/schema.rs` (AGENTS rule 7).
 *
 * ## Why writes are optimistic *and* errors are sticky
 *
 * The Rust validator rejects unknown keys, wrong types, out-of-range ints and
 * non-variants (`settings/store.rs`). When it does, this keeps the value the
 * user entered on screen and files the backend's own message against that key.
 * Silently snapping the field back to the old value is the worst option
 * available: it looks like the app ignored the keystroke, and it hides *why*.
 */
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { invoke } from '../../ipc/client';
import { onDibsEvent } from '../../ipc/events';
import { parseSchema, type SettingDef } from './schema';
import { writeSettingInTurn } from './settingsIpc';

export interface SettingsStore {
  readonly defs: readonly SettingDef[];
  readonly loading: boolean;
  /** Set when the schema or the values could not be read at all. */
  readonly loadError: string | null;
  /** Backend rejection messages, keyed by setting key. */
  readonly errors: Readonly<Record<string, string>>;
  /**
   * Every value, schema defaults merged under the stored overrides. Exposed as
   * data as well as through `value()` so callers can memoize on it — a lookup
   * function alone has a stable identity and would silently go stale.
   */
  readonly values: Readonly<Record<string, unknown>>;
  /** The current value, falling back to the schema default. */
  value: (key: string) => unknown;
  /** Persist one setting. Optimistic; records the error message on rejection. */
  set: (key: string, value: unknown) => void;
  reload: () => void;
}

/**
 * Whatever a rejected `invoke` threw, as text worth showing a user.
 *
 * Tauri rejects a `Result<_, String>` command with the bare string, so in
 * practice this is the `thiserror` `Display` output — e.g.
 * `clipboard.historySize: 5000000 is outside the allowed range 0..=1000000`.
 */
export function errorMessage(err: unknown): string {
  if (typeof err === 'string') return err;
  if (err instanceof Error) return err.message;
  if (err !== null && typeof err === 'object' && 'message' in err) {
    return String((err as { message: unknown }).message);
  }
  return String(err);
}

export function useSettingsStore(): SettingsStore {
  const [defs, setDefs] = useState<readonly SettingDef[]>([]);
  const [values, setValues] = useState<Record<string, unknown>>({});
  const [errors, setErrors] = useState<Record<string, string>>({});
  const [loading, setLoading] = useState(true);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [reloadToken, setReloadToken] = useState(0);

  // Schema defaults are the floor under every read: `get_settings` returns only
  // what the user has actually overridden, so most keys are absent from it.
  const defaults = useMemo(() => {
    const map: Record<string, unknown> = {};
    for (const def of defs) map[def.key] = def.default;
    return map;
  }, [defs]);

  useEffect(() => {
    let live = true;
    setLoading(true);

    void Promise.all([
      invoke<unknown>('get_settings_schema'),
      invoke<Record<string, unknown>>('get_settings'),
    ])
      .then(([rawSchema, stored]) => {
        if (!live) return;
        setDefs(parseSchema(rawSchema));
        setValues(stored ?? {});
        setLoadError(null);
      })
      .catch((err: unknown) => {
        if (live) setLoadError(errorMessage(err));
      })
      .finally(() => {
        if (live) setLoading(false);
      });

    return () => {
      live = false;
    };
  }, [reloadToken]);

  // Another window (or the tray) can change a setting while this one is open.
  // Adopting the event rather than polling is why `settings:changed` exists.
  useEffect(() => {
    let live = true;
    let unlisten: (() => void) | undefined;

    void onDibsEvent('settings:changed', ({ key, value }) => {
      setValues((prev) => ({ ...prev, [key]: value }));
    }).then((off) => {
      if (live) unlisten = off;
      else off();
    });

    return () => {
      live = false;
      unlisten?.();
    };
  }, []);

  const effective = useMemo(() => ({ ...defaults, ...values }), [defaults, values]);

  const effectiveRef = useRef(effective);
  effectiveRef.current = effective;

  const value = useCallback((key: string): unknown => effectiveRef.current[key], []);

  const set = useCallback((key: string, next: unknown) => {
    // Shell commands go on only after macOS's own dialog (`shell_enable`); `set_setting` refuses.
    // Not optimistic: the switch moves when the user has said yes, and not before.
    if (key === 'shell.enabled' && next === true) {
      void invoke<boolean>('shell_enable')
        .then((on) => setValues((prev) => ({ ...prev, [key]: on })))
        .catch((err: unknown) => setErrors((prev) => ({ ...prev, [key]: errorMessage(err) })));
      return;
    }
    setValues((prev) => ({ ...prev, [key]: next }));
    setErrors((prev) => {
      if (!(key in prev)) return prev;
      const { [key]: _dropped, ...rest } = prev;
      return rest;
    });

    // In turn with every other write of this webview (`settingsIpc.ts`): off the main thread, two
    // writes in flight could land in either order — Ask AI on then off as off-then-on.
    void writeSettingInTurn(key, next).catch((err: unknown) => {
      setErrors((prev) => ({ ...prev, [key]: errorMessage(err) }));
    });
  }, []);

  const reload = useCallback(() => setReloadToken((n) => n + 1), []);

  return { defs, loading, loadError, errors, values: effective, value, set, reload };
}
