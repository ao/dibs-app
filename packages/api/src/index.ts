/**
 * Dibs's shared contracts.
 *
 * Everything under `./generated/` is produced from `src-tauri/src/contracts.rs`
 * by ts-rs when `cargo test` runs. Rust is the source of truth — do not
 * hand-edit generated files, and run `npm run check:contracts` if you suspect
 * they are stale.
 */
export type { Clip } from './generated/Clip';
export type { ClipKind } from './generated/ClipKind';
export type { ClipFlavor } from './generated/ClipFlavor';
export type { ClipSource } from './generated/ClipSource';
export type { ActionKind } from './generated/ActionKind';
export type { ActionResult } from './generated/ActionResult';
export type { Permission } from './generated/Permission';
export type { ToastVariant } from './generated/ToastVariant';
export type { SurfaceId } from './generated/SurfaceId';

// QuickNotes (`src-tauri/src/store/notes.rs`). Exported from here rather than
// re-declared in the surface, because these two are generated: a hand-written copy
// would drift the first time a column is added.
export type { Note } from './generated/Note';
export type { NoteSummary } from './generated/NoteSummary';

// OS permissions (`src-tauri/src/ipc/commands.rs`). `PrivacyPane` is an enum rather
// than a URL because the webview must never hand Rust an
// `x-apple.systempreferences:` string to launch — that scheme reaches every pane on
// the machine.
export type { PermissionsReport } from './generated/PermissionsReport';
export type { PrivacyPane } from './generated/PrivacyPane';

// Why paste-back cannot work, read before ↵ rather than after it
// (`src-tauri/src/ipc/commands.rs`). Two fields because there are two reasons and only
// one of them is a permission: a layout with no `v` on any key has no ⌘V to send, and
// `com.apple.keylayout.Turkmen` ships with macOS. Kept out of `PermissionsReport`
// because a keyboard layout is not something macOS has or has not allowed.
export type { PasteReadiness } from './generated/PasteReadiness';
// What Settings › Hotkeys says under "Tap ⌘ twice to open Dibs" (`double_tap_status`).
export type { DoubleTapStatus } from './generated/DoubleTapStatus';

// A global accelerator the OS refused (`src-tauri/src/ipc/commands.rs`). Hotkey
// registration is first-come-first-served and every new user is a switcher, so a
// refusal has to reach the screen — logging it produces an app that launches, looks
// finished, and does nothing when you press the key it told you to press.
export type { HotkeyConflict } from './generated/HotkeyConflict';

// A database that was damaged and moved aside so the app could start
// (`src-tauri/src/store/recovery.rs`). Same shape of fact as `HotkeyConflict` and the
// same reason for existing: refusing to launch over a corrupt file is Maccy's bug and
// deleting it is Tinycast's, so Dibs preserves it, starts empty, and has to *say so* —
// `quarantinedPath` is the field that turns "my history is gone" into a file the user can
// still recover.
export type { DatabaseRecovery } from './generated/DatabaseRecovery';

// Damage found in the history while Dibs runs — by the daily integrity check, or by a query —
// which the next launch repairs by moving the file aside (`src-tauri/src/store/integrity.rs`).
// Said while Dibs runs, so the empty history the next start begins (`DatabaseRecovery`, above)
// is news the user already has.
export type { DatabaseDamage } from './generated/DatabaseDamage';

// The answer row (`src-tauri/src/answers/`): calc, arithmetic in words, currency, time zones,
// dates and weather. `text` and `valueToPaste` are two fields because they have different jobs:
// the row shows `367.25 AED`, and a paste into a spreadsheet wants `367.25`.
export type { Answer } from './generated/Answer';
export type { AnswerKind } from './generated/AnswerKind';

// Query latching (`src-tauri/src/store/latch.rs`) — the learned "this query means that
// thing" preference. `LatchedTarget` carries an ordinal `rank` and deliberately no score:
// it is a tiebreak *within* a match tier, and a float on the wire would invite adding it
// to a fuzzy score, which is the bug rather than the fix.
export type { LatchedTarget } from './generated/LatchedTarget';
export type { LatchTargetKind } from './generated/LatchTargetKind';

// Event payloads (spec §5.6). Emitted by src-tauri/src/ipc/events.rs.
export type { ClipRemovedPayload } from './generated/ClipRemovedPayload';
export type { SettingsChangedPayload } from './generated/SettingsChangedPayload';
export type { AiDeltaPayload } from './generated/AiDeltaPayload';
export type { AiErrorPayload } from './generated/AiErrorPayload';
export type { AccessibilityChangedPayload } from './generated/AccessibilityChangedPayload';
export type { SurfaceVisibilityPayload } from './generated/SurfaceVisibilityPayload';

// Which build is running when it is not the one the user last asked for
// (`src-tauri/src/instance.rs`): a handover whose successor never started capturing, or an
// older copy that was opened and kept out. A banner rather than a log line for the reason
// `HotkeyConflict` is: the person who just launched a build cannot read `tracing`.
export type { InstanceNotice } from './generated/InstanceNotice';
export type { InstanceNoticeKind } from './generated/InstanceNoticeKind';
// How large a copy may be (`src-tauri/src/capture/limits.rs`). A copy too large for a limit
// the user set is refused and *said so* — `CaptureRefusal` is the banner, carrying the number
// that would have kept it (TKT-057: never "set the budget to 0"). A clipboard type shed for its
// size is recorded on the clip as `meta.droppedFlavors`, a `DroppedFlavor[]`, for the preview.
export type { CaptureRefusal } from './generated/CaptureRefusal';
export type { DroppedFlavor } from './generated/DroppedFlavor';
export type { SizeLimit } from './generated/SizeLimit';

// The updater (`src-tauri/src/updates/mod.rs`). Failures are enums rather than messages because
// the surface owns the sentence: a check that failed is one quiet line in About, an install that
// failed is a banner the user clicked on, and the same `CheckFailure` must read the same in both.
export type { UpdateStatus } from './generated/UpdateStatus';
export type { InstallPhase } from './generated/InstallPhase';
export type { LastCheck } from './generated/LastCheck';
export type { CheckResult } from './generated/CheckResult';
export type { CheckFailure } from './generated/CheckFailure';
export type { InstallFailure } from './generated/InstallFailure';
export type { InstallBlocker } from './generated/InstallBlocker';
export type { Offer } from './generated/Offer';

// The byte budget removed clips nobody asked to remove (`ipc/events.rs`).
export type { HistoryTrimmedPayload } from './generated/HistoryTrimmedPayload';

// A delete you can take back (`src-tauri/src/ipc/commands.rs`, `store::trash`). What
// `delete_clip` and `clear_history` did, in the terms the toast needs: a hidden clip is
// erased at once and every other one is held for `keepDays`, and only the store knows which.
export type { DeleteOutcome } from './generated/DeleteOutcome';
// What one ⌘Z did (`undo_delete`) — the clips put back and how many of their batch the
// history's limits left in the window — and how much the window holds (`deleted_items`).
export type { UndoOutcome } from './generated/UndoOutcome';
export type { DeletedItems } from './generated/DeletedItems';

// A screenshot's TIFF rebuilt from its PNG at paste time rather than stored (`capture::rebuild`):
// the clip lists it in `meta.rebuiltFlavors`, a `RebuiltFlavor[]`, so the preview names every type
// it pastes. And Settings › Storage's count of screenshots stored both ways from before, and what
// reclaiming them did (`store::reclaim`).
export type { RebuiltFlavor } from './generated/RebuiltFlavor';
export type { StoredTwice } from './generated/StoredTwice';
export type { Reclaimed } from './generated/Reclaimed';

// `ai:providers-changed` (`src-tauri/src/ipc/events.rs`): a provider's key was stored or removed.
// The provider id alone — Settings › Ask and the Ask tab share a window, and each re-reads the
// catalogue rather than trusting a second copy of whether a key is stored.
export type { AiProvidersChangedPayload } from './generated/AiProvidersChangedPayload';
// An Ask turn's tool calls (`src-tauri/src/ai/tools/mod.rs`): what the model looked up or asked
// to do, its policy, and what came back — drawn as cards so the user sees what the model saw.
export type { AiToolPayload } from './generated/AiToolPayload';
// `ai:vault`: the provider gate's result for each explicitly chosen Obsidian note, emitted before
// `ai:done` so a live transcript and a reopened one show the same record.
export type { AiVaultPayload } from './generated/AiVaultPayload';
export type { VaultOutcome } from './generated/VaultOutcome';
export type { ToolCard } from './generated/ToolCard';
export type { CardItem } from './generated/CardItem';
export type { Policy } from './generated/Policy';
export type { ToolPhase } from './generated/ToolPhase';

// `!` commands from the field (`src-tauri/src/shell/`, `next`'s G7): a run's request, its events
// (a Tauri `Channel` per run), how it ended, the history in `commands.db`, the classifier's verdict,
// the folder chip, and the opt-in terminal-history suggestions.
export type { ShellArmed } from './generated/ShellArmed';
export type { ShellArmRequest } from './generated/ShellArmRequest';
export type { ShellBackgroundEvent } from './generated/ShellBackgroundEvent';
export type { ShellCwd } from './generated/ShellCwd';
export type { ShellCwdOrigin } from './generated/ShellCwdOrigin';
export type { ShellEnvInfo } from './generated/ShellEnvInfo';
export type { ShellEnvSource } from './generated/ShellEnvSource';
export type { ShellEvent } from './generated/ShellEvent';
export type { ShellExit } from './generated/ShellExit';
export type { ShellExitEvent } from './generated/ShellExitEvent';
export type { ShellExpansion } from './generated/ShellExpansion';
export type { ShellFailedEvent } from './generated/ShellFailedEvent';
export type { ShellHistoryEntry } from './generated/ShellHistoryEntry';
export type { ShellOutputEvent } from './generated/ShellOutputEvent';
export type { ShellPart } from './generated/ShellPart';
export type { ShellProvenance } from './generated/ShellProvenance';
export type { ShellRisk } from './generated/ShellRisk';
export type { ShellRunDetail } from './generated/ShellRunDetail';
export type { ShellRunRequest } from './generated/ShellRunRequest';
export type { ShellRunSummary } from './generated/ShellRunSummary';
export type { ShellStarted } from './generated/ShellStarted';
export type { ShellStdin } from './generated/ShellStdin';
export type { ShellStream } from './generated/ShellStream';
export type { ShellSuggestion } from './generated/ShellSuggestion';
export type { ShellTailEvent } from './generated/ShellTailEvent';
export type { ShellTerminal } from './generated/ShellTerminal';
export type { ShellTerminalRequest } from './generated/ShellTerminalRequest';
export type { ShellUnseen } from './generated/ShellUnseen';
export type { ShellUnseenSource } from './generated/ShellUnseenSource';
export type { ShellVerdict } from './generated/ShellVerdict';

// `~` and `/` in the field (`src-tauri/src/files.rs`): a file or folder by path or Spotlight name.
export type { FileHit } from './generated/FileHit';

// Settings › Privacy and `docs/privacy.md` (`src-tauri/src/privacy/`): what Dibs refuses, what it
// cannot tell is a password, what never leaves this Mac, and every network call.
export type { NetworkCallView } from './generated/NetworkCallView';
export type { PasswordManagerView } from './generated/PasswordManagerView';
export type { PrivacyFacts } from './generated/PrivacyFacts';
export type { RouteView } from './generated/RouteView';

// Import from Maccy, Clipy and Flycut, and export to plain files (`src-tauri/src/import/`,
// `src-tauri/src/export/`): what Settings › Storage found, what an import brought and why the rest
// did not come, its undo, an export's report, and the progress both send.
export type { FoundSource } from './generated/FoundSource';
export type { ImportSource } from './generated/ImportSource';
export type { ImportReport } from './generated/ImportReport';
export type { ImportOutcome } from './generated/ImportOutcome';
export type { UndoneImport } from './generated/UndoneImport';
export type { ExportReport } from './generated/ExportReport';
export type { TransferProgress } from './generated/TransferProgress';
export type { HistoryImportedPayload } from './generated/HistoryImportedPayload';
