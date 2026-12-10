//! "New snippet from clip…" — a clip's verb, by → and ⌘K (design §4.3).
//!
//! Names a view; the panel then asks `snippet_from_clip`, which reads the clip's whole text **in
//! Rust**, by id, and checks the hidden flag again (census row C1, `tests/privacy.rs`).
//!
//! Snippets sync, as notes do: a clip sync keeps on this Mac — copied from an app kept out of sync,
//! made from one, or made from something that never leaves (`stickies::from_clip::kept_here`) — is
//! neither offered the verb nor made a snippet, as it is not made a note (the re-check of img-text).

use async_trait::async_trait;

use crate::actions::{carries_text, Action, ActionContext, ActionError, Result};
use crate::contracts::{ActionKind, ActionResult, Clip, ClipKind};

/// The view the verb opens.
pub const FROM_CLIP_VIEW: &str = "snippets:new-from-clip";
const FROM_CLIP_ID: &str = "snippet.fromClip";

/// Every kind with text: what the catalogue's `appliesToKinds` says, as `actions::obsidian`'s does.
const TEXT_KINDS: &[ClipKind] = &[
    ClipKind::Text,
    ClipKind::Url,
    ClipKind::Json,
    ClipKind::Code,
    ClipKind::Color,
    ClipKind::Email,
    ClipKind::Rtf,
    ClipKind::Html,
    ClipKind::GitSha,
    ClipKind::Base64,
    ClipKind::Number,
];

pub fn ids() -> impl Iterator<Item = &'static str> {
    [FROM_CLIP_ID].into_iter()
}

/// The verb, reading `sync.excludeApps` from `settings` when the list asks.
pub fn all(settings: std::sync::Arc<crate::settings::Settings>) -> Vec<std::sync::Arc<dyn Action>> {
    vec![std::sync::Arc::new(FromClip { settings })]
}

pub struct FromClip {
    settings: std::sync::Arc<crate::settings::Settings>,
}

#[async_trait]
impl Action for FromClip {
    fn id(&self) -> &str {
        FROM_CLIP_ID
    }

    fn title(&self) -> &str {
        "New snippet from clip…"
    }

    fn keywords(&self) -> Vec<&str> {
        vec!["snippet", "template", "text expansion", "keyword", "abbreviation", "save as snippet", ";"]
    }

    fn icon(&self) -> Option<&str> {
        Some("✂️")
    }

    fn kind(&self) -> ActionKind {
        ActionKind::Clip
    }

    /// A clip with text that is not hidden, and that sync does not keep on this Mac. A hidden
    /// clip's text would become a visible, findable snippet — and one that syncs; an excluded app's
    /// would be carried to the other Macs in it.
    fn applies_to(&self, clip: &Clip) -> bool {
        !crate::store::clips::is_secret(clip) && carries_text(clip.kind)
            && crate::stickies::from_clip::kept_here(clip, &crate::stickies::from_clip::excluded_apps(&self.settings)).is_none()
    }

    fn preferred_kinds(&self) -> &[ClipKind] {
        TEXT_KINDS
    }

    async fn run(&self, ctx: &ActionContext) -> Result<ActionResult> {
        ctx.clip().ok_or(ActionError::MissingNoun { id: FROM_CLIP_ID.to_owned(), needs: "a selected clip" })?;
        Ok(ActionResult::Reveal { view: FROM_CLIP_VIEW.to_owned() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clip(kind: ClipKind, secret: bool) -> Clip {
        Clip {
            id: "c".into(),
            kind,
            hash: "h".into(),
            preview_text: String::new(),
            flavors: vec![],
            source: crate::contracts::ClipSource { bundle_id: None, app_name: None },
            first_copied_at: String::new(),
            last_copied_at: String::new(),
            copy_count: 1,
            pinned: false,
            pin_alias: None,
            meta: if secret { serde_json::json!({ "secret": true }) } else { serde_json::json!({}) },
        }
    }

    fn verb() -> FromClip {
        FromClip { settings: std::sync::Arc::new(crate::settings::Settings::load(std::path::Path::new("/nonexistent/dibs-snippet-verbs"))) }
    }

    /// Census row C1.
    #[test]
    fn from_clip_is_not_offered_on_a_hidden_clip() {
        let verb = verb();
        assert!(verb.applies_to(&clip(ClipKind::Text, false)), "the control: an ordinary clip is offered it");
        assert!(!verb.applies_to(&clip(ClipKind::Text, true)));
        assert!(!verb.applies_to(&clip(ClipKind::Image, false)), "a picture has no text to keep");
    }

    /// The re-check of img-text (#1): a snippet syncs, so a clip sync keeps on this Mac is not offered
    /// the verb — copied from an app kept out of sync, made from one (the text "Copy text from image"
    /// took out of such an app's picture), or made from something that never leaves. A clip from
    /// another app is the control.
    #[test]
    fn from_clip_is_not_offered_on_a_clip_sync_keeps_on_this_mac() {
        let dir = tempfile::tempdir().unwrap();
        let settings = crate::settings::Settings::load(dir.path());
        settings.set(crate::sync::service::EXCLUDE_APPS_KEY, serde_json::json!(["com.work.vault"])).unwrap();
        let verb = FromClip { settings: std::sync::Arc::new(settings) };
        let mut from_work = clip(ClipKind::Text, false);
        from_work.source = crate::contracts::ClipSource { bundle_id: Some("com.work.vault".into()), app_name: Some("Vault".into()) };
        assert!(!verb.applies_to(&from_work));
        let mut made_from_work = clip(ClipKind::Text, false);
        made_from_work.meta = serde_json::json!({ "derivedFromApps": ["com.work.vault"] });
        assert!(!verb.applies_to(&made_from_work));
        let mut made_from_kept = clip(ClipKind::Text, false);
        made_from_kept.meta = serde_json::json!({ "syncKeptHere": true });
        assert!(!verb.applies_to(&made_from_kept));
        let mut elsewhere = clip(ClipKind::Text, false);
        elsewhere.source = crate::contracts::ClipSource { bundle_id: Some("com.apple.Safari".into()), app_name: Some("Safari".into()) };
        assert!(verb.applies_to(&elsewhere), "the control");
    }

    #[test]
    fn every_text_kind_is_listed() {
        for kind in TEXT_KINDS {
            assert!(carries_text(*kind), "{kind:?}");
        }
    }
}
