/**
 * Sync's wire types — GENERATED from Rust by ts-rs (`src-tauri/src/sync/service.rs` and
 * `engine.rs`, `#[ts(export)]`), re-exported here so the surface keeps one import path. Never
 * hand-write one: the hand-written copy this file used to be had already lost `notice`, which
 * Rust sends with every status. `npm run check:contracts` fails if these go stale.
 *
 * The event Rust emits after every round, `sync:status`, is in the typed event map
 * (`src/ipc/events.ts`).
 */
export type { KeyStorage } from '@dibs/api/generated/KeyStorage';
export type { SyncDevice } from '@dibs/api/generated/SyncDevice';
export type { SyncNote } from '@dibs/api/generated/SyncNote';
export type { SyncPauseReason as PauseReason } from '@dibs/api/generated/SyncPauseReason';
export type { SyncProblem } from '@dibs/api/generated/SyncProblem';
export type { SyncProvider } from '@dibs/api/generated/SyncProvider';
export type { SyncFolderCheck } from '@dibs/api/generated/SyncFolderCheck';
export type { SyncFolderChoice } from '@dibs/api/generated/SyncFolderChoice';
export type { SyncProviderKind } from '@dibs/api/generated/SyncProviderKind';
export type { SyncState } from '@dibs/api/generated/SyncState';
export type { SyncStatusView } from '@dibs/api/generated/SyncStatusView';
