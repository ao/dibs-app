/**
 * Typed wrapper over the IPC event bus (spec §5.6).
 *
 * Mirrors `src-tauri/src/ipc/events.rs` (plan Task 12): the event names there
 * are pinned by a Rust test, so a rename on that side is a compile error on
 * this side too, not a silently dead listener.
 *
 * This goes through `./client`'s `onEvent`/`emitMock`, never
 * `@tauri-apps/api` directly, so it works unmodified in the browser dev
 * harness — the same reason `./client.ts` exists at all.
 *
 * Payload types are GENERATED from Rust — see `src-tauri/src/ipc/events.rs`.
 * Never hand-write one here: a payload defined in two places drifts silently,
 * and the drift only shows up as a runtime `undefined` in whichever surface
 * happened to read the field that moved.
 */
import type {
  AccessibilityChangedPayload,
  AiDeltaPayload,
  AiErrorPayload,
  AiProvidersChangedPayload,
  AiToolPayload,
  AiVaultPayload,
  CaptureRefusal,
  Clip,
  ClipRemovedPayload,
  DatabaseDamage,
  HistoryImportedPayload,
  HistoryTrimmedPayload,
  SettingsChangedPayload,
  SurfaceVisibilityPayload,
  TransferProgress,
  UpdateStatus,
} from '@dibs/api';
import type { VaultStatus } from '@dibs/api/generated/VaultStatus';
import type { SyncStatusView } from '@dibs/api/generated/SyncStatusView';
// Ask's own wire shape, hand-written beside its commands like every Ask DTO (`ask/types.ts`);
// type-only, so the event bus imports no surface code. Swap for a generated type if one lands.
import type { OnDeviceStatus } from '../surfaces/ask/types';
import { emitMock as emitMockRaw, onEvent } from './client';

export type {
  AccessibilityChangedPayload,
  AiDeltaPayload,
  AiErrorPayload,
  AiProvidersChangedPayload,
  AiToolPayload,
  AiVaultPayload,
  ClipRemovedPayload,
  HistoryTrimmedPayload,
  SettingsChangedPayload,
  SurfaceVisibilityPayload,
};

/**
 * `ai:done` carries only the conversation id, so Rust emits it as an inline
 * object rather than a named struct. Declared here because there is no
 * generated counterpart to import.
 */
export interface AiDonePayload {
  conversationId: string;
  /** The turn it ends, as `ask_send` was told — see `AiDeltaPayload.turnId`. */
  turnId?: string;
}

/** Every event Dibs emits, and the shape of its payload (spec §5.6). */
export interface DibsEvents {
  'clip:added': Clip;
  'clip:updated': Clip;
  'clip:removed': ClipRemovedPayload;
  'history:cleared': null;
  'history:trimmed': HistoryTrimmedPayload;
  'settings:changed': SettingsChangedPayload;
  'ai:delta': AiDeltaPayload;
  'ai:done': AiDonePayload;
  'ai:error': AiErrorPayload;
  /**
   * A provider's key was stored or removed (`DibsEvent::AI_PROVIDERS_CHANGED`). Only the id:
   * a listener re-reads the catalogue, which says whether a key is stored.
   */
  'ai:providers-changed': AiProvidersChangedPayload;
  /**
   * A tool call in an Ask turn moved: started, waits for the user's ✓ or ✗, or ended
   * (`DibsEvent::AI_TOOL`). The latest card per `callId` is the one to draw.
   */
  'ai:tool': AiToolPayload;
  /** The provider gate's final sent/not-sent record for this turn's explicit Obsidian notes. */
  'ai:vault': AiVaultPayload;
  /**
   * Apple's on-device model became available or stopped being, or Dibs turned Ask on by
   * itself because it did (`ask_on_device_status`'s shape, `notice` always `null`). A listener
   * draws the payload as it is; the one-time notice is taken by asking, not from this.
   */
  'ai:on-device-changed': OnDeviceStatus;
  'perm:accessibility-changed': AccessibilityChangedPayload;
  'surface:shown': SurfaceVisibilityPayload;
  'surface:hidden': SurfaceVisibilityPayload;
  /** A copy too large for a limit the user set was not recorded (`capture/limits.rs`). */
  'capture:refused': CaptureRefusal;
  /** Damage was found in the history; the next launch repairs it (`store/integrity.rs`). */
  'database:damaged': DatabaseDamage;
  /** The updater moved: a check started or ended, or an install advanced (`updates/mod.rs`). */
  'update:status': UpdateStatus;
  /**
   * A quit the user asked for did not happen; the payload says why (`DibsEvent::QUIT_REFUSED`).
   * Sent when the tray's Quit was refused, which cannot draw the reason itself.
   */
  'app:quit-refused': string;
  /** The tray's "Clear history…": show the Clear sheet, which the tray cannot draw. */
  'tray:clear-requested': null;
  /**
   * A live answer's fetch ended (`DibsEvent::ANSWERS_READY`): ask `answer_query` again for what is
   * typed now. No payload — nothing about the query was fetched, so nothing about it returns.
   */
  'answers:ready': null;
  /** The Obsidian vault's status moved: indexed, switched, erased (`vault/commands.rs`). */
  'vault:changed': VaultStatus;
  /**
   * Sync's status after every round, and after every sync command (`sync::commands::SYNC_STATUS_EVENT`,
   * emitted by the loop in `lib.rs`): what the footer word, Settings › Sync and the Erase sheet draw.
   */
  'sync:status': SyncStatusView;
  /** An import added clips, or Undo this import removed them (`DibsEvent::HISTORY_IMPORTED`): reload. */
  'history:imported': HistoryImportedPayload;
  /** An import or export moved on, one per 200 items (`DibsEvent::TRANSFER_PROGRESS`). */
  'transfer:progress': TransferProgress;
  /**
   * "Erase everything now" erased Ask's kept conversations (`DibsEvent::CONVERSATIONS_ERASED`):
   * drop the thread held in memory. Never sent by a Clear, which keeps them — `history:cleared` is.
   */
  'conversations:erased': null;
  /** "Erase everything now" erased commands.db. Plain Clear never sends this event. */
  'shell:erased': null;
}

/** Subscribe to a typed Dibs event. Resolves to an unsubscribe function. */
export async function onDibsEvent<K extends keyof DibsEvents>(
  name: K,
  handler: (payload: DibsEvents[K]) => void,
): Promise<() => void> {
  return onEvent(name, handler as (payload: unknown) => void);
}

/**
 * Dev/test escape hatch: fire a typed event at the mock listeners, so dev
 * tooling can simulate a backend push (e.g. a new clip arriving while the
 * panel is open) without a real backend.
 */
export function emitMock<K extends keyof DibsEvents>(name: K, payload: DibsEvents[K]): void {
  emitMockRaw(name, payload);
}
