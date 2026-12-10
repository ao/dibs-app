//! Frozen shared contracts — spec §5.
//!
//! Rust is the source of truth. The TypeScript in `packages/api/src/generated/`
//! is produced from these types by `ts-rs` when `cargo test` runs. Do not
//! hand-edit the generated files.
//!
//! Do not change anything in this module without a spec revision: every
//! parallel stream depends on these shapes, and six independently-invented
//! `Clip` types is the one failure mode that sinks a parallel build.
//!
//! Wire format is camelCase throughout, because TypeScript consumes it directly.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// What kind of thing a clip is. Drives which actions apply (`appliesTo`) and
/// how the row renders.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub enum ClipKind {
    Text,
    Url,
    Json,
    Code,
    Color,
    Email,
    Image,
    File,
    Rtf,
    Html,
    GitSha,
    Base64,
    Number,
}

impl ClipKind {
    /// Every variant, so tests can assert exhaustive wire coverage and fixtures
    /// can guarantee one clip per kind.
    pub const ALL: &'static [ClipKind] = &[
        ClipKind::Text,
        ClipKind::Url,
        ClipKind::Json,
        ClipKind::Code,
        ClipKind::Color,
        ClipKind::Email,
        ClipKind::Image,
        ClipKind::File,
        ClipKind::Rtf,
        ClipKind::Html,
        ClipKind::GitSha,
        ClipKind::Base64,
        ClipKind::Number,
    ];

    /// The value stored in `clips.kind`. Must match the serde representation,
    /// which `kind_round_trips_through_the_database_representation` asserts.
    pub fn as_str(&self) -> &'static str {
        match self {
            ClipKind::Text => "text",
            ClipKind::Url => "url",
            ClipKind::Json => "json",
            ClipKind::Code => "code",
            ClipKind::Color => "color",
            ClipKind::Email => "email",
            ClipKind::Image => "image",
            ClipKind::File => "file",
            ClipKind::Rtf => "rtf",
            ClipKind::Html => "html",
            ClipKind::GitSha => "git-sha",
            ClipKind::Base64 => "base64",
            ClipKind::Number => "number",
        }
    }

    pub fn from_str_opt(s: &str) -> Option<ClipKind> {
        ClipKind::ALL.iter().copied().find(|k| k.as_str() == s)
    }
}

/// One representation of a clip's content, mirroring a single `NSPasteboard`
/// type. A clip has one or more.
///
/// Modelling flavors as a list rather than a single `content` field is what
/// makes RTF and HTML round-trip into Pages and Word with formatting intact
/// instead of silently degrading to plain text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct ClipFlavor {
    /// Uniform Type Identifier, e.g. `public.utf8-plain-text`.
    pub uti: String,
    pub byte_size: u64,
    /// `true` → bytes live in SQLite; `false` → bytes live in a file on disk.
    pub inline: bool,
}

/// Which application the clip was copied from. Both fields are optional
/// because Wayland cannot report this reliably, and some macOS processes have
/// no bundle identifier.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct ClipSource {
    pub bundle_id: Option<String>,
    pub app_name: Option<String>,
}

/// A single clipboard entry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct Clip {
    /// uuidv7 — time-sortable, so id order matches insertion order.
    pub id: String,
    pub kind: ClipKind,
    /// sha256 of the primary flavor's bytes. Dedupe key; unique in the database.
    pub hash: String,
    /// Truncated to `PREVIEW_TEXT_MAX_BYTES`. FTS-indexed. Never the full blob.
    pub preview_text: String,
    pub flavors: Vec<ClipFlavor>,
    pub source: ClipSource,
    /// ISO 8601 UTC.
    pub first_copied_at: String,
    /// ISO 8601 UTC.
    pub last_copied_at: String,
    pub copy_count: u32,
    pub pinned: bool,
    /// Single character; invoked with ⌥<alias>.
    pub pin_alias: Option<String>,
    /// Kind-specific extras: image dimensions, line counts, colour hex, file
    /// paths. Deliberately loose so a new `ClipKind` needs no schema change.
    #[ts(type = "Record<string, unknown>")]
    pub meta: serde_json::Value,
}

/// Preview text is capped so the list stays fast and the FTS index stays small.
/// The detail pane reads the full flavor from disk instead.
pub const PREVIEW_TEXT_MAX_BYTES: usize = 4096;

/// Blobs at or above this size go to a file on disk rather than into SQLite.
/// Keeping large blobs out of the database is half the answer to Maccy's
/// second-biggest complaint (spec §15.1) — 10 GB databases and 1 GB of RSS.
pub const INLINE_BLOB_MAX_BYTES: u64 = 64 * 1024;

/// What an action operates on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub enum ActionKind {
    /// Operates on a selected clip.
    Clip,
    /// Operates on the typed query string. This is what lets "Ask AI" be an
    /// ordinary action rather than a special case.
    Query,
    /// Operates on an application the launcher found on disk.
    ///
    /// "for the applications in the list that appear, it would be great to have Actions
    /// for them as well.. you could 'open in Finder', 'Delete them', 'view their
    /// filesize'."
    ///
    /// A fourth kind rather than a `Clip` action with a synthetic clip, because a clip
    /// action is offered on the basis of `applies_to(&Clip)` and an application is not a
    /// clip: it has a path, a version and a size, and none of the twenty-three text
    /// transforms mean anything on it. Faking a clip would offer *Pretty-print JSON* on
    /// Safari.
    App,
    /// Operates on a file or folder the field found on disk (`/…`, `~…`, `files.rs`).
    ///
    /// A fifth kind for the reason `App` is the fourth: a path is not a clip, and none of the
    /// text transforms mean anything on `~/Downloads`. Unlike an application, the noun
    /// arrives as a **path from the webview**, so `ipc::commands::action_context` validates it
    /// before a verb sees it (`actions::FileNoun::from_wire`): absolute, no `..`, present, and
    /// never under Dibs's own data or cache folders.
    File,
    /// Operates on nothing in particular.
    Global,
}

impl ActionKind {
    /// Every variant, so a test can hold the wire to all of them — the reason
    /// `ClipKind::ALL` exists, one noun along.
    pub const ALL: &'static [ActionKind] = &[
        ActionKind::Clip,
        ActionKind::Query,
        ActionKind::App,
        ActionKind::File,
        ActionKind::Global,
    ];
}

/// A capability an extension or action must declare, and the user must grant.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub enum Permission {
    ClipboardRead,
    ClipboardWrite,
    /// Network access to one host, e.g. `api.anthropic.com`.
    Net(String),
    /// Filesystem access under one path.
    Fs(String),
    Shell,
    Ai,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub enum ToastVariant {
    Info,
    Error,
}

/// What running an action did. The UI switches on this.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "type", rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub enum ActionResult {
    /// Replace the clip's content in place.
    ReplaceClip { text: String },
    /// Add the output as a new clip at the top of the history.
    NewClip { text: String },
    Toast {
        message: String,
        variant: ToastVariant,
    },
    /// Get out of the way: hide **the window**, not merely whatever overlay is on top of
    /// it.
    ///
    /// Returned by the verbs that finish by sending the user somewhere else — `app.reveal`
    /// activates Finder, `app.<bundle>` launches an application. The window is a
    /// non-activating panel above the normal window level, so a `Close` that only unmounted
    /// the ⌘K overlay left Dibs floating on top of the destination and the verb read as
    /// having done nothing. That was a real bug, reported as "Reveal in Finder... did
    /// nothing", and the one-word doc this replaces is what allowed it.
    Close,
    /// Show something in the panel. The core has no UI, so an action that needs one
    /// **names a view** rather than opening it.
    ///
    /// This is what lets a verb be about presentation without the registry growing a
    /// dependency on the front end. Two ship with it:
    ///
    /// - `"image"` — the clip's picture, full size. "for images, another Action they
    ///   should have by default is being able to preview them Full Screen quickly. as the
    ///   current small previews are too small in most cases."
    /// - `"ask"` — the clip as the subject of a question. This is the first step of Ask
    ///   ceasing to be a mode and becoming a *verb*: a thing you do to a noun, reachable
    ///   from the same `→` as every other verb.
    ///
    /// A `String` rather than an enum, deliberately. The set of views is a *front-end*
    /// vocabulary, and an extension will one day want to name one; a frozen enum here
    /// would make every new view a change to the contract. The panel validates and
    /// ignores what it does not know, which is the same bargain `SurfaceVisibilityPayload`
    /// already makes with `mode`.
    Reveal { view: String },
    /// Nothing to show.
    None,
}

/// Which surface a hotkey or window refers to. Surfaces are peers: each has its
/// own window and its own hotkey, and shares only the core.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub enum SurfaceId {
    Clipboard,
    Ask,
    Settings,
}

impl SurfaceId {
    /// Stable id used as the Tauri window label, the hotkey id, and the
    /// settings key suffix. These three must agree, so they come from here.
    pub fn label(&self) -> &'static str {
        match self {
            SurfaceId::Clipboard => "clipboard",
            SurfaceId::Ask => "ask",
            SurfaceId::Settings => "settings",
        }
    }

    /// The settings key holding this surface's accelerator.
    pub fn hotkey_setting_key(&self) -> &'static str {
        match self {
            SurfaceId::Clipboard => "hotkey.surface.clipboard",
            SurfaceId::Ask => "hotkey.surface.ask",
            SurfaceId::Settings => "hotkey.surface.settings",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_clip() -> Clip {
        Clip {
            id: "0192f8c1-0000-7000-8000-000000000000".into(),
            kind: ClipKind::Text,
            hash: "abc123".into(),
            preview_text: "hello".into(),
            flavors: vec![ClipFlavor {
                uti: "public.utf8-plain-text".into(),
                byte_size: 5,
                inline: true,
            }],
            source: ClipSource {
                bundle_id: Some("com.apple.Safari".into()),
                app_name: Some("Safari".into()),
            },
            first_copied_at: "2026-09-14T10:00:00Z".into(),
            last_copied_at: "2026-09-14T10:00:00Z".into(),
            copy_count: 1,
            pinned: false,
            pin_alias: None,
            meta: serde_json::json!({}),
        }
    }

    #[test]
    fn clip_serialises_to_camel_case_wire_format() {
        let json = serde_json::to_value(sample_clip()).unwrap();

        assert!(
            json.get("previewText").is_some(),
            "expected camelCase previewText"
        );
        assert!(
            json.get("preview_text").is_none(),
            "snake_case must not leak to the wire"
        );
        assert_eq!(json["kind"], "text");
        assert_eq!(json["flavors"][0]["byteSize"], 5);
        assert_eq!(json["source"]["bundleId"], "com.apple.Safari");
        assert_eq!(json["copyCount"], 1);
        assert_eq!(json["firstCopiedAt"], "2026-09-14T10:00:00Z");
    }

    #[test]
    fn clip_round_trips_through_json() {
        let original = sample_clip();
        let json = serde_json::to_string(&original).unwrap();
        let back: Clip = serde_json::from_str(&json).unwrap();
        assert_eq!(original, back);
    }

    #[test]
    fn clip_kind_round_trips_every_variant() {
        // Guards against a variant being added in Rust but forgotten on the wire.
        for kind in ClipKind::ALL {
            let json = serde_json::to_string(kind).unwrap();
            let back: ClipKind = serde_json::from_str(&json).unwrap();
            assert_eq!(*kind, back, "{kind:?} failed to round-trip");
        }
    }

    #[test]
    fn kind_round_trips_through_the_database_representation() {
        // `as_str` is what lands in the `clips.kind` column, and serde is what
        // lands on the wire. If they disagree, a clip read back from SQLite
        // renders as the wrong type.
        for kind in ClipKind::ALL {
            let via_serde = serde_json::to_value(kind).unwrap();
            assert_eq!(
                via_serde.as_str().unwrap(),
                kind.as_str(),
                "{kind:?}: serde and as_str disagree"
            );
            assert_eq!(ClipKind::from_str_opt(kind.as_str()), Some(*kind));
        }
    }

    #[test]
    fn unknown_kind_string_is_rejected_rather_than_defaulted() {
        // A silent fallback to Text would hide database corruption.
        assert_eq!(ClipKind::from_str_opt("wingdings"), None);
    }

    #[test]
    fn action_kind_round_trips_every_variant() {
        // The same guard as `clip_kind_round_trips_every_variant`, for the nouns a verb can
        // take: a variant added in Rust and forgotten on the wire is a panel that can never
        // offer its verbs.
        for kind in ActionKind::ALL {
            let json = serde_json::to_string(kind).unwrap();
            let back: ActionKind = serde_json::from_str(&json).unwrap();
            assert_eq!(*kind, back, "{kind:?} failed to round-trip");
        }
    }

    #[test]
    fn a_file_noun_is_named_file_on_the_wire() {
        // `ActionTarget` in `src/surfaces/actions/types.ts` switches on this string, so the
        // name is the contract, not the Rust spelling of it.
        assert_eq!(serde_json::to_value(ActionKind::File).unwrap(), "file");
        assert!(ActionKind::ALL.contains(&ActionKind::File));
    }

    #[test]
    fn action_result_is_internally_tagged_for_typescript_narrowing() {
        let r = ActionResult::Toast {
            message: "done".into(),
            variant: ToastVariant::Info,
        };
        let json = serde_json::to_value(&r).unwrap();
        assert_eq!(json["type"], "toast");
        assert_eq!(json["message"], "done");
        assert_eq!(json["variant"], "info");

        let close = serde_json::to_value(ActionResult::Close).unwrap();
        assert_eq!(close["type"], "close");
    }

    #[test]
    fn permission_encodes_its_scope() {
        let net = serde_json::to_value(Permission::Net("api.anthropic.com".into())).unwrap();
        assert_eq!(net["net"], "api.anthropic.com");

        let read = serde_json::to_value(Permission::ClipboardRead).unwrap();
        assert_eq!(read, serde_json::json!("clipboardRead"));
    }

    #[test]
    fn surface_labels_match_the_tauri_window_labels() {
        // These must equal the `label` fields in tauri.conf.json, or
        // get_webview_window returns None at runtime.
        assert_eq!(SurfaceId::Clipboard.label(), "clipboard");
        assert_eq!(SurfaceId::Ask.label(), "ask");
        assert_eq!(
            SurfaceId::Clipboard.hotkey_setting_key(),
            "hotkey.surface.clipboard"
        );
    }

    #[test]
    fn preview_truncation_limit_is_smaller_than_the_inline_blob_limit() {
        // Otherwise a preview could be larger than the content it previews.
        assert!((PREVIEW_TEXT_MAX_BYTES as u64) < INLINE_BLOB_MAX_BYTES);
    }
}
