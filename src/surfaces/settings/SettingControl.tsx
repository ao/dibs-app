/**
 * One renderer per `SettingKind`, dispatched on `kind.type`.
 *
 * This switch is the whole reason parity is affordable: every setting
 * `schema()` ships today is already drawn by one of these seven branches, and
 * Maccy parity (~60, spec §7.3) adds no eighth.
 *
 * The count lives in one place on purpose. It used to read "38 settings today"
 * here and in four other files in this directory, and all five were stale
 * against a schema that now ships 56 — one derived number restated five times,
 * which is the failure the spec suite calls §11.71. `src-tauri/src/settings/schema.rs`
 * is the source; `src/fixtures/settings-schema.json` is generated from it and
 * `npm run check:contracts` fails if the two disagree.
 * Adding a preference is an appended `SettingDef` in
 * `src-tauri/src/settings/schema.rs` and nothing else. Adding a *kind* is one
 * new branch here plus one component — which has happened seven times and will
 * happen rarely.
 *
 * The switch is exhaustive over `SettingKind`, so a new kind in Rust plus a
 * regenerated union is a TypeScript error rather than a blank row.
 *
 * Two exceptions go by key, not kind, and store exactly what the generic control stores:
 * `sync.settings` is a checklist of settings by their labels (`SyncedSettingsPicker`), and the
 * two lists of bundle ids show applications by name (`AppListEditor`). Both are lists of
 * identifiers nobody can type from memory.
 */
import type { SettingDef } from './schema';
import type { ChordConflict } from './hotkey';
import { asBool, asInt, asString, asStringList, unitHint, zeroMeansUnlimited } from './schema';

/** Lists of bundle ids, drawn as applications (`AppListEditor`). */
const APP_LISTS: ReadonlySet<string> = new Set(['clipboard.ignoredApps', 'sync.excludeApps']);
/** Which settings sync, drawn as a checklist of settings (`SyncedSettingsPicker`). */
const SYNCED_SETTINGS = 'sync.settings';

/**
 * The shipped default as a "No limit" field's placeholder: the number in the field's
 * own unit, and — for a byte budget — the size Settings shows under it, because
 * "2147483648" alone reads as nothing.
 */
function limitedPlaceholder(def: SettingDef): string | undefined {
  const value = asInt(def.default);
  if (value <= 0) return undefined;
  const hint = unitHint(def, value);
  return hint === null ? String(value) : `${value} ${hint}`;
}
import { AppListEditor } from './controls/AppListEditor';
import { ColorField } from './controls/ColorField';
import { EnumField } from './controls/EnumField';
import { HotkeyRecorder } from './controls/HotkeyRecorder';
import { LongTextField } from './controls/LongTextField';
import { NumberField } from './controls/NumberField';
import { StringListEditor } from './controls/StringListEditor';
import { Switch } from './controls/Switch';
import { SyncedSettingsPicker } from './controls/SyncedSettingsPicker';
import { TextField } from './controls/TextField';

export interface SettingControlProps {
  def: SettingDef;
  value: unknown;
  controlId: string;
  labelId: string;
  describedBy?: string | undefined;
  /** True while the backend is refusing this value. */
  invalid?: boolean;
  /** For hotkeys: the label of the setting already holding a chord. */
  conflictFor?: ChordConflict | undefined;
  /**
   * A control's complaint about the value just entered, for the row to render.
   *
   * Optional because only `hotkey` raises one, and because a caller rendering a
   * control in isolation — the tests here, a future preview — has no row to
   * render it in. The fallback is silence rather than a throw: a missing handler
   * should cost the message, not the control.
   */
  onMessage?: ((message: string | null) => void) | undefined;
  /**
   * The whole schema, for a control that names other settings — `sync.settings`'s checklist.
   * Without it that setting falls back to the generic list editor.
   */
  defs?: readonly SettingDef[] | undefined;
  onChange: (value: unknown) => void;
}

/** Stable, so `HotkeyRecorder`'s latest-value ref is not handed a new closure
 *  on every render of a row that has no interest in messages. */
const swallow = (_message: string | null) => {};

export function SettingControl({
  def,
  value,
  controlId,
  labelId,
  describedBy,
  invalid,
  conflictFor,
  onMessage,
  defs,
  onChange,
}: SettingControlProps) {
  const common = {
    id: controlId,
    labelledBy: labelId,
    describedBy,
    invalid,
  };

  switch (def.kind.type) {
    case 'bool':
      return (
        <Switch {...common} checked={asBool(value, asBool(def.default))} onChange={onChange} />
      );

    case 'int':
      return (
        <NumberField
          {...common}
          value={asInt(value, asInt(def.default))}
          min={def.kind.min}
          max={def.kind.max}
          zeroMeansUnlimited={zeroMeansUnlimited(def.kind, def.key)}
          limitedDefault={asInt(def.default)}
          limitedPlaceholder={limitedPlaceholder(def)}
          onCommit={onChange}
        />
      );

    case 'enum':
      return (
        <EnumField
          {...common}
          value={asString(value, asString(def.default))}
          variants={def.kind.variants}
          onChange={onChange}
        />
      );

    case 'text':
      return (
        <TextField
          {...common}
          value={asString(value, asString(def.default))}
          placeholder={asString(def.default) || undefined}
          onCommit={onChange}
        />
      );

    case 'longText':
      return (
        <LongTextField
          {...common}
          value={asString(value, asString(def.default))}
          maxChars={def.kind.maxChars}
          onCommit={onChange}
        />
      );

    case 'hotkey':
      return (
        <HotkeyRecorder
          {...common}
          accelerator={asString(value, asString(def.default))}
          conflictFor={conflictFor}
          onMessage={onMessage ?? swallow}
          onChange={onChange}
        />
      );

    case 'stringList':
      if (def.key === SYNCED_SETTINGS && defs !== undefined) {
        return (
          <SyncedSettingsPicker
            {...common}
            values={asStringList(value ?? def.default)}
            defaults={asStringList(def.default)}
            defs={defs}
            onChange={onChange}
          />
        );
      }
      if (APP_LISTS.has(def.key)) {
        return (
          <AppListEditor
            {...common}
            itemLabel={def.label}
            values={asStringList(value ?? def.default)}
            onChange={onChange}
          />
        );
      }
      return (
        <StringListEditor
          {...common}
          itemLabel={def.label}
          values={asStringList(value ?? def.default)}
          placeholder="Add an entry"
          onChange={onChange}
        />
      );

    case 'color':
      return (
        <ColorField
          {...common}
          itemLabel={def.label}
          value={asString(value, asString(def.default))}
          onChange={onChange}
        />
      );
  }
}
