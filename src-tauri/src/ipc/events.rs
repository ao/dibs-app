//! Typed event bus — spec §5.6.
//!
//! Emit through these constants, never a raw string literal: the TypeScript
//! listener keys off these exact strings, so a typo produces a listener that
//! never fires and no error anywhere.

use crate::contracts::Clip;
use serde::Serialize;
use tauri::{AppHandle, Emitter};
use ts_rs::TS;

/// Event names. Pinned by `event_names_match_the_spec` so a rename cannot
/// silently orphan the frontend.
pub struct DibsEvent;

impl DibsEvent {
    pub const CLIP_ADDED: &'static str = "clip:added";
    pub const CLIP_UPDATED: &'static str = "clip:updated";
    pub const CLIP_REMOVED: &'static str = "clip:removed";
    pub const HISTORY_CLEARED: &'static str = "history:cleared";
    pub const SETTINGS_CHANGED: &'static str = "settings:changed";
    pub const AI_DELTA: &'static str = "ai:delta";
    pub const AI_DONE: &'static str = "ai:done";
    pub const AI_ERROR: &'static str = "ai:error";
    pub const ACCESSIBILITY_CHANGED: &'static str = "perm:accessibility-changed";
    pub const SURFACE_SHOWN: &'static str = "surface:shown";
    pub const SURFACE_HIDDEN: &'static str = "surface:hidden";
    /// The byte budget removed clips the user did not ask to remove.
    pub const HISTORY_TRIMMED: &'static str = "history:trimmed";

    /// The tray's "Clear history…" item was chosen.
    ///
    /// The tray cannot show a confirmation dialog, and clearing history is
    /// destructive — recoverable only for the delete window, which §1.2 still
    /// counts — so the tray asks the UI to confirm rather than doing it.
    pub const TRAY_CLEAR_REQUESTED: &'static str = "tray:clear-requested";

    /// The updater's state moved — a check started or finished, or an install advanced.
    /// Payload: `updates::UpdateStatus`. The hub's banner and About both listen, so an update
    /// found while the panel is open appears without the user reopening it.
    pub const UPDATE_STATUS: &'static str = "update:status";

    /// A copy was too large for a limit the user set and was not recorded.
    ///
    /// Carries the `CaptureRefusal` itself, so a panel that is already open can
    /// draw the banner without asking; `capture_refusal` answers the one that
    /// opens later.
    pub const CAPTURE_REFUSED: &'static str = "capture:refused";

    /// Damage was found in the history while Dibs runs, and the next launch will repair it.
    /// Payload: `store::integrity::DatabaseDamage`. Sent once, by the daily check's loop, for a
    /// panel that is already open; `database_damage` answers the one that opens later.
    pub const DATABASE_DAMAGED: &'static str = "database:damaged";

    /// A quit the user asked for did not happen, and the payload (a sentence) says why —
    /// today only `clipboard.clearHistoryOnQuit` failing to erase the history. The tray's
    /// Quit cannot show it, so it opens the panel and the panel does.
    pub const QUIT_REFUSED: &'static str = "app:quit-refused";

    /// A provider's API key was stored or removed. Payload: [`AiProvidersChangedPayload`].
    ///
    /// Settings › Ask and the Ask tab live in the same window, and Ask stays mounted behind
    /// Settings, so a key added in one had to reach the other: without this, the Ask tab kept
    /// the catalogue it loaded at mount and went on saying "No key" — or sending with a key
    /// that had just been removed — until its cache aged out two minutes later.
    pub const AI_PROVIDERS_CHANGED: &'static str = "ai:providers-changed";

    /// A live answer's fetch ended — the day's rates or a forecast arrived, or failed. No
    /// payload: the panel asks `answer_query` again for whatever is typed now, which is a cache hit,
    /// so the row it reserved (`pending`) becomes the answer without the list moving
    /// (`answers::live`). Nothing about the query is in it, because nothing about the query
    /// was fetched.
    pub const ANSWERS_READY: &'static str = "answers:ready";

    /// A tool call in an Ask turn started, waits for the user's ✓ or ✗, or ended. Payload:
    /// [`AiToolPayload`]. The panel draws it as a card in the turn, so the user sees what the
    /// model looked up and what it got back, and answers an ask-first call with
    /// `ask_tool_decision`.
    pub const AI_TOOL: &'static str = "ai:tool";

    /// The provider-boundary result for this turn's explicitly chosen Obsidian notes. Payload:
    /// [`AiVaultPayload`]. Emitted before `ai:done`, so the live transcript settles its promise
    /// to the same sent/not-sent record that conversation history keeps.
    pub const AI_VAULT: &'static str = "ai:vault";

    /// An import added clips, or Undo this import removed them. Payload: [`HistoryImportedPayload`].
    /// The list reloads: thousands of `clip:added` would re-sort it once per clip.
    pub const HISTORY_IMPORTED: &'static str = "history:imported";

    /// An import or export moved on. Payload: `import::TransferProgress`, one per 200 items.
    pub const TRANSFER_PROGRESS: &'static str = "transfer:progress";

    /// "Erase everything now" erased Ask's kept conversations (`erase_history`, the owner's
    /// decision of 2026-11-05). No payload. A name of its own because `history:cleared` is sent by
    /// a Clear too, which keeps them: the Ask panel, the field's answer card and the shell's ⌘↵
    /// card drop the thread they hold on this, and on nothing a Clear sends.
    pub const CONVERSATIONS_ERASED: &'static str = "conversations:erased";

    /// "Erase everything now" successfully erased commands.db. Plain Clear never sends this,
    /// because it leaves shell history intact.
    pub const SHELL_ERASED: &'static str = "shell:erased";
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct ClipRemovedPayload {
    pub id: String,
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct SettingsChangedPayload {
    pub key: String,
    #[ts(type = "unknown")]
    pub value: serde_json::Value,
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct AiDeltaPayload {
    pub conversation_id: String,
    /// Which turn of the conversation this belongs to: the `turn_id` `ask_send` was given,
    /// echoed on every event of that turn. Absent when the caller sent none.
    ///
    /// One conversation has many turns, and a stopped one still ends — with `ai:done`, so a
    /// panel left streaming hears the end. Matched on the conversation alone, that late end
    /// closed the follow-up the user had already sent, and its answer was dropped.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub turn_id: Option<String>,
    /// The next piece of the answer — or `""`, which says only that the turn is alive: the model
    /// is thinking, or the ask is being sent again (`ai::provider::StreamEvent::Alive`, at most once
    /// a second). The panel re-arms its watchdog on it and draws nothing.
    pub delta: String,
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct AiErrorPayload {
    pub conversation_id: String,
    /// As [`AiDeltaPayload::turn_id`].
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub turn_id: Option<String>,
    /// The provider's real message, never swallowed or replaced with something
    /// generic — a 401 and a rate limit need different responses from the user
    /// (spec §10).
    pub message: String,
    pub status: Option<u16>,
}

/// `ai:tool`: one tool call's card, as it now stands.
#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct AiToolPayload {
    pub conversation_id: String,
    /// As [`AiDeltaPayload::turn_id`].
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub turn_id: Option<String>,
    pub card: crate::ai::tools::ToolCard,
}

/// `ai:vault`: what the provider gate sent or refused for this turn's explicit notes.
#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct AiVaultPayload {
    pub conversation_id: String,
    /// As [`AiDeltaPayload::turn_id`].
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub turn_id: Option<String>,
    pub outcomes: Vec<crate::vault::ask::VaultOutcome>,
}

/// `ai:providers-changed`: which provider's key was stored or removed.
///
/// Only the id. Whether a key is now stored is the catalogue's to say (`list_ai_providers`),
/// so a listener re-reads it rather than trusting a second copy of the fact — and nothing
/// about the key itself ever travels to a webview (AGENTS.md §1.4).
#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct AiProvidersChangedPayload {
    pub provider: String,
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct AccessibilityChangedPayload {
    pub granted: bool,
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct SurfaceVisibilityPayload {
    pub surface: String,
    /// Which mode the hub should show, when the caller has an opinion.
    ///
    /// The clipboard window is the hub, and Ask and the launcher are modes inside
    /// it rather than windows of their own — so `⌥Space` is not "show the Ask
    /// window", it is "show the hub, in Ask mode". Two doors into one room.
    ///
    /// `None` means "leave the mode alone", which is what an ordinary re-show of
    /// the hub wants: pressing ⌘⇧M twice should not throw away the mode the user
    /// switched to.
    #[ts(optional)]
    pub mode: Option<String>,
    /// Which application pane the hub should raise over its modes — `"settings"`,
    /// `"permissions"`, `"tour"`, or a settings section name.
    ///
    /// Separate from `mode` rather than a fifth mode value, because the two mean
    /// different things: a mode is *where your content is* and the tab strip owns
    /// those, while a pane is a screen about the application and covers whichever
    /// mode you were in. Folding them together would mean leaving Settings had to
    /// guess which mode to restore.
    ///
    /// `None` means "no pane", which is what every ordinary show wants — including a
    /// re-show, since coming back to the hub must not reopen a pane the user closed.
    #[ts(optional)]
    pub pane: Option<String>,
}

/// `history:trimmed`, and the answer to `history_trim`: the byte budget's notice as
/// it now stands (`store::clips::TrimLedger`). `StorageTrimBanner` says so with a way
/// to the setting, because "keeps everything" must not quietly become "deletes the
/// oldest". It carries the running state, not one pass's delta, so a banner can show
/// whatever arrives last and a window opened late reads the same thing.
#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct HistoryTrimmedPayload {
    /// Clips removed since the notice was last dismissed. Each had its own
    /// `clip:removed`.
    pub removed: u32,
    /// `clipboard.maxTotalBytes`, the budget enforced.
    #[ts(type = "number")]
    pub budget_bytes: u64,
    /// The history is still over the budget: more will go.
    pub still_over: bool,
}

impl From<crate::store::clips::TrimNotice> for HistoryTrimmedPayload {
    fn from(notice: crate::store::clips::TrimNotice) -> Self {
        Self {
            removed: u32::try_from(notice.removed).unwrap_or(u32::MAX),
            budget_bytes: notice.budget,
            still_over: notice.over,
        }
    }
}

/// Emit an event, logging rather than propagating a failure.
///
/// A dropped UI notification must never fail the operation that produced it: if
/// a clip was captured, it stays captured whether or not the panel heard about
/// it.
pub fn emit<P: Serialize + Clone>(app: &AppHandle, event: &str, payload: P) {
    if let Err(e) = app.emit(event, payload) {
        tracing::warn!("failed to emit {event}: {e}");
    }
}

pub fn emit_clip_added(app: &AppHandle, clip: &Clip) {
    emit(app, DibsEvent::CLIP_ADDED, clip.clone());
}

pub fn emit_clip_updated(app: &AppHandle, clip: &Clip) {
    emit(app, DibsEvent::CLIP_UPDATED, clip.clone());
}

pub fn emit_history_trimmed(app: &AppHandle, notice: crate::store::clips::TrimNotice) {
    emit(app, DibsEvent::HISTORY_TRIMMED, HistoryTrimmedPayload::from(notice));
}

pub fn emit_clip_removed(app: &AppHandle, id: &str) {
    emit(
        app,
        DibsEvent::CLIP_REMOVED,
        ClipRemovedPayload { id: id.into() },
    );
}

/// `history:imported`: what an import added, or its undo removed.
#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct HistoryImportedPayload {
    pub added: u32,
    pub removed: u32,
}

pub fn emit_history_imported(app: &AppHandle, added: u32, removed: u32) {
    emit(app, DibsEvent::HISTORY_IMPORTED, HistoryImportedPayload { added, removed });
}

pub fn emit_capture_refused(app: &AppHandle, refusal: &crate::capture::limits::CaptureRefusal) {
    emit(app, DibsEvent::CAPTURE_REFUSED, refusal.clone());
}

pub fn emit_database_damaged(app: &AppHandle, damage: &crate::store::integrity::DatabaseDamage) {
    emit(app, DibsEvent::DATABASE_DAMAGED, damage.clone());
}

/// `answers:ready`: a live answer's fetch ended (`DibsEvent::ANSWERS_READY`).
pub fn emit_answers_ready(app: &AppHandle) {
    emit(app, DibsEvent::ANSWERS_READY, ());
}

pub fn emit_ai_providers_changed(app: &AppHandle, provider: &str) {
    emit(
        app,
        DibsEvent::AI_PROVIDERS_CHANGED,
        AiProvidersChangedPayload {
            provider: provider.into(),
        },
    );
}

/// Tell the webview the Accessibility grant changed.
///
/// Called by the grant poll in `platform::macos::double_tap::start`, when [`GrantWatch`] sees a
/// change. Until that call existed this had no caller, so `usePasteReadiness.ts` never heard a
/// grant land while the panel was open: it kept the "denied" it read on mount, and a paste that
/// had just worked was toasted as "Copied — press ⌘V yourself".
pub fn emit_accessibility_changed(app: &AppHandle, granted: bool) {
    emit(
        app,
        DibsEvent::ACCESSIBILITY_CHANGED,
        AccessibilityChangedPayload { granted },
    );
}

/// The last Accessibility grant seen, so the poll announces changes and not readings.
///
/// A poll that emitted every reading would re-render every listener every few seconds for a
/// fact that did not move; one that only emitted grants would leave a revocation unheard, and a
/// banner saying paste works over a paste that cannot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GrantWatch {
    last: bool,
}

impl GrantWatch {
    /// Start from the reading the poll began with — the webview reads its own on mount, so that
    /// one is not news.
    pub fn new(granted: bool) -> Self {
        Self { last: granted }
    }

    /// The grant as of the latest reading.
    pub fn granted(&self) -> bool {
        self.last
    }

    /// `Some(granted)` when this reading differs from the last one, which is when to emit.
    pub fn observe(&mut self, granted: bool) -> Option<bool> {
        (granted != std::mem::replace(&mut self.last, granted)).then_some(granted)
    }
}

/// Announce that a surface became visible, optionally asking for a hub mode.
///
/// Worth knowing: until now **nothing called this**, so `surface:shown` never
/// fired at all — and the Ask surface refreshes its provider catalogue on that
/// event, so that refresh was dead code reacting to an event that did not exist.
/// A declared event with no emitter is indistinguishable from a working one from
/// either side of the boundary, which is the same class of gap the IPC contract
/// test was written for.
pub fn emit_surface_shown(app: &AppHandle, surface: &str, mode: Option<&str>) {
    emit_surface_shown_with_pane(app, surface, mode, None);
}

/// As [`emit_surface_shown`], plus a request to raise an application pane.
///
/// A separate function rather than a fourth argument on the common path, because
/// every existing caller means "no pane" and adding a parameter they all pass `None`
/// to invites someone to pass the mode there by mistake.
pub fn emit_surface_shown_with_pane(
    app: &AppHandle,
    surface: &str,
    mode: Option<&str>,
    pane: Option<&str>,
) {
    emit(
        app,
        DibsEvent::SURFACE_SHOWN,
        SurfaceVisibilityPayload {
            surface: surface.into(),
            mode: mode.map(str::to_owned),
            pane: pane.map(str::to_owned),
        },
    );
}

pub fn emit_surface_hidden(app: &AppHandle, surface: &str) {
    emit(
        app,
        DibsEvent::SURFACE_HIDDEN,
        SurfaceVisibilityPayload {
            surface: surface.into(),
            // Both always `None`. Hiding has nothing to ask for, and the two events
            // share a payload type because they describe the same thing happening
            // in two directions — a second struct differing by two always-absent
            // fields would be worse.
            mode: None,
            pane: None,
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_names_match_the_spec() {
        // Spec §5.6. The TS listener in src/ipc/events.ts keys off these exact
        // strings, so a rename here breaks the UI with no error anywhere.
        assert_eq!(DibsEvent::CLIP_ADDED, "clip:added");
        assert_eq!(DibsEvent::CLIP_UPDATED, "clip:updated");
        assert_eq!(DibsEvent::CLIP_REMOVED, "clip:removed");
        assert_eq!(DibsEvent::HISTORY_CLEARED, "history:cleared");
        assert_eq!(DibsEvent::SETTINGS_CHANGED, "settings:changed");
        assert_eq!(DibsEvent::AI_DELTA, "ai:delta");
        assert_eq!(DibsEvent::AI_DONE, "ai:done");
        assert_eq!(DibsEvent::AI_ERROR, "ai:error");
        assert_eq!(
            DibsEvent::ACCESSIBILITY_CHANGED,
            "perm:accessibility-changed"
        );
        assert_eq!(DibsEvent::SURFACE_SHOWN, "surface:shown");
        assert_eq!(DibsEvent::UPDATE_STATUS, "update:status");
        assert_eq!(DibsEvent::SURFACE_HIDDEN, "surface:hidden");
        assert_eq!(DibsEvent::CAPTURE_REFUSED, "capture:refused");
        assert_eq!(DibsEvent::DATABASE_DAMAGED, "database:damaged");
        assert_eq!(DibsEvent::HISTORY_TRIMMED, "history:trimmed");
        assert_eq!(DibsEvent::QUIT_REFUSED, "app:quit-refused");
        assert_eq!(DibsEvent::AI_PROVIDERS_CHANGED, "ai:providers-changed");
        assert_eq!(DibsEvent::ANSWERS_READY, "answers:ready");
        assert_eq!(DibsEvent::AI_TOOL, "ai:tool");
        assert_eq!(DibsEvent::AI_VAULT, "ai:vault");
        assert_eq!(DibsEvent::HISTORY_IMPORTED, "history:imported");
        assert_eq!(DibsEvent::TRANSFER_PROGRESS, "transfer:progress");
        assert_eq!(DibsEvent::CONVERSATIONS_ERASED, "conversations:erased");
        assert_eq!(DibsEvent::SHELL_ERASED, "shell:erased");
    }

    #[test]
    fn the_grant_poll_announces_each_change_and_nothing_else() {
        let mut watch = GrantWatch::new(false);
        assert_eq!(watch.observe(false), None, "a reading that did not move is not news");
        assert_eq!(watch.observe(true), Some(true), "granted with the panel open");
        assert!(watch.granted());
        assert_eq!(watch.observe(true), None);
        assert_eq!(
            watch.observe(false),
            Some(false),
            "a revocation must be heard too, or the banner says paste works when it cannot"
        );
    }

    #[test]
    fn a_key_change_names_the_provider_and_nothing_else() {
        // The payload is the provider id and no more: a listener re-reads the catalogue,
        // which says whether a key is stored. Anything about the key itself on this
        // event would be the one place a webview could hear of one (AGENTS.md §1.4).
        let payload = AiProvidersChangedPayload {
            provider: "gemini".into(),
        };
        let json = serde_json::to_value(&payload).unwrap();
        assert_eq!(json, serde_json::json!({ "provider": "gemini" }));
    }

    #[test]
    fn ai_delta_payload_serialises_with_a_conversation_id() {
        let payload = AiDeltaPayload {
            conversation_id: "conv-1".into(),
            turn_id: None,
            delta: "hel".into(),
        };
        let json = serde_json::to_value(&payload).unwrap();
        assert_eq!(json["conversationId"], "conv-1");
        assert_eq!(json["delta"], "hel");
        // Absent rather than `null`, which is what the generated `turnId?: string` promises.
        assert!(json.get("turnId").is_none(), "{json}");
    }

    #[test]
    fn ai_events_carry_the_turn_they_belong_to() {
        // A stopped turn's late `ai:done` closed the follow-up in the same conversation when the
        // panel could match on the conversation alone. The turn id is what tells them apart.
        let delta = AiDeltaPayload {
            conversation_id: "conv-1".into(),
            turn_id: Some("turn-2".into()),
            delta: "hel".into(),
        };
        let error = AiErrorPayload {
            conversation_id: "conv-1".into(),
            turn_id: Some("turn-2".into()),
            message: "overloaded".into(),
            status: Some(529),
        };
        assert_eq!(serde_json::to_value(&delta).unwrap()["turnId"], "turn-2");
        assert_eq!(serde_json::to_value(&error).unwrap()["turnId"], "turn-2");
    }

    #[test]
    fn settings_changed_payload_carries_key_and_value() {
        let payload = SettingsChangedPayload {
            key: "clipboard.historySize".into(),
            value: serde_json::json!(250),
        };
        let json = serde_json::to_value(&payload).unwrap();
        assert_eq!(json["key"], "clipboard.historySize");
        assert_eq!(json["value"], 250);
    }

    #[test]
    fn ai_error_payload_preserves_the_provider_status() {
        // A 401 and a 429 call for different user action, so the status must
        // survive the trip to the UI rather than collapsing into "AI failed".
        let payload = AiErrorPayload {
            conversation_id: "c".into(),
            turn_id: None,
            message: "invalid x-api-key".into(),
            status: Some(401),
        };
        let json = serde_json::to_value(&payload).unwrap();
        assert_eq!(json["status"], 401);
        assert_eq!(json["message"], "invalid x-api-key");
    }
}
