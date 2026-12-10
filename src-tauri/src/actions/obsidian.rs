//! The Obsidian verbs: a clip to today's note, to any note, or into a new one.
//!
//! `obsidian.append` was a [`super::builtin::DEFERRED`] entry — "needs a vault path setting and
//! an `Fs` write". Both exist now (`vault::`), and these three are its real form.
//!
//! ## Why each verb names a view instead of writing
//!
//! A verb here returns [`ActionResult::Reveal`] and the hub draws the rest (`VaultSheet.tsx`):
//! "Append to note…" needs a note picked from the index, "New note from clip…" a title and a
//! template, and even "Append to today's note" can take seconds — a Templater daily note is
//! created by Obsidian, and Dibs waits for it — which wants a line on screen saying so and
//! a toast with **Open** at the end, neither of which a `Toast` result can carry. The write
//! itself is `vault_append_clip` / `vault_create_from_clip`, which resolve the clip by id in
//! Rust and refuse a hidden one, like this verb's `applies_to`.
//!
//! ## The grant
//!
//! Each verb asks its context for `Permission::Fs(<vault root>)` and refuses without it. The
//! grant comes from `run_action`, scoped to the `obsidian.` namespace like `system.*`'s
//! `Shell`, so no other registry verb can borrow it.

use super::{carries_text, Action, ActionContext, ActionError, Result};
use crate::contracts::{ActionKind, ActionResult, Clip, ClipKind, Permission};
use crate::vault::Vault;
use async_trait::async_trait;
use std::sync::Arc;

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

/// `(id, title, keywords, view)`.
const VERBS: &[(&str, &str, &[&str], &str)] = &[
    (
        "obsidian.append",
        "Append to today's note",
        &["obsidian", "daily", "journal", "today", "vault", "append", "log"],
        "vault-append-today",
    ),
    (
        "obsidian.appendTo",
        "Append to note…",
        &["obsidian", "vault", "append", "add to", "note"],
        "vault-append",
    ),
    (
        "obsidian.newNote",
        "New note from clip…",
        &["obsidian", "vault", "new note", "create", "save", "capture"],
        "vault-new-note",
    ),
];

/// Every verb's id, for the tables that account for spec §9's list.
pub fn ids() -> impl Iterator<Item = &'static str> {
    VERBS.iter().map(|(id, ..)| *id)
}

/// The verbs, sharing one vault.
pub fn all(vault: Arc<Vault>) -> Vec<Arc<dyn Action>> {
    VERBS
        .iter()
        .map(|(id, title, keywords, view)| {
            Arc::new(ObsidianVerb { id, title, keywords, view, vault: vault.clone() }) as Arc<dyn Action>
        })
        .collect()
}

/// The grant `run_action` gives an `obsidian.*` verb: the vault root, and nothing else.
pub fn grants(vault: &Vault) -> super::Grants {
    match vault.root_grant() {
        Some(scope) => super::Grants::none().grant(scope),
        None => super::Grants::none(),
    }
}

pub struct ObsidianVerb {
    id: &'static str,
    title: &'static str,
    keywords: &'static [&'static str],
    view: &'static str,
    vault: Arc<Vault>,
}

#[async_trait]
impl Action for ObsidianVerb {
    fn id(&self) -> &str {
        self.id
    }

    fn title(&self) -> &str {
        self.title
    }

    fn keywords(&self) -> Vec<&str> {
        self.keywords.to_vec()
    }

    fn icon(&self) -> Option<&str> {
        Some("🪶")
    }

    fn kind(&self) -> ActionKind {
        ActionKind::Clip
    }

    /// A clip with text, not hidden, not one Ask never reads (`vault::commands::UNCERTAIN_TO_VAULT`:
    /// Ask reads the vault; the bug hunt, F2-4), and a vault to put it in. No I/O: the palette asks
    /// this for every clip it ranks.
    fn applies_to(&self, clip: &Clip) -> bool {
        !crate::store::clips::is_secret(clip)
            && !crate::capture::secrecy::clip_is_uncertain(clip)
            && carries_text(clip.kind)
            && self.vault.is_available()
    }

    /// Every kind with text, which is also what the catalogue's `appliesToKinds` says — the
    /// panel narrows on that list locally, so naming three kinds here would hide the verbs
    /// from a copied email or JSON. `every_text_kind_is_listed` holds it to `carries_text`.
    fn preferred_kinds(&self) -> &[ClipKind] {
        TEXT_KINDS
    }

    async fn run(&self, ctx: &ActionContext) -> Result<ActionResult> {
        ctx.clip().ok_or(ActionError::MissingNoun { id: self.id.to_owned(), needs: "a selected clip" })?;
        let scope = self
            .vault
            .root_grant()
            .ok_or_else(|| ActionError::Failed("no Obsidian vault was found — choose one in Settings › Obsidian".to_owned()))?;
        if !ctx.grants().allows(&scope) {
            return Err(ActionError::PermissionDenied { id: self.id.to_owned(), needed: super::permission_name(&scope) });
        }
        Ok(ActionResult::Reveal { view: self.view.to_owned() })
    }
}

/// Whether `Fs(path)` is within the granted vault: the check a write makes against the
/// verb's grant. Exposed for the tests that pin the scope.
pub fn grant_covers(grants: &super::Grants, path: &str) -> bool {
    grants.allows(&Permission::Fs(path.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::super::test_support::*;
    use super::*;
    use crate::settings::Settings;

    struct NoOpen;
    impl crate::vault::Opener for NoOpen {
        fn open(&self, _: &str, _: bool) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn vault_at(dir: &std::path::Path, data: &std::path::Path) -> Arc<Vault> {
        let settings = Arc::new(Settings::load(data));
        settings.set(crate::vault::SETTING_PATH, serde_json::json!(dir.to_string_lossy())).unwrap();
        let vault = Vault::new(&crate::vault::Dirs::in_one(data), settings, None, Arc::new(NoOpen));
        vault.start();
        vault
    }

    #[test]
    fn the_verbs_reveal_their_view_only_with_the_vault_granted() {
        let dir = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let vault = vault_at(dir.path(), data.path());
        let verbs = all(vault.clone());
        assert_eq!(verbs.len(), 3);
        // No grants, as `actions::resolve` hands a registry verb; `run_action` adds the vault's.
        let context = ActionContext::for_clip(clip(ClipKind::Text, "a clip"), "a clip");
        for verb in &verbs {
            assert!(verb.applies_to(context.clip().unwrap()), "{}", verb.id());
            let refused = block_on(verb.run(&context));
            assert!(matches!(refused, Err(ActionError::PermissionDenied { .. })), "{}: {refused:?}", verb.id());
            let granted = context.clone().with_grants(grants(&vault));
            let result = block_on(verb.run(&granted)).unwrap();
            assert!(matches!(result, ActionResult::Reveal { ref view } if view.starts_with("vault-")), "{result:?}");
        }
        let elsewhere = format!("{}-other/x.md", dir.path().display());
        assert!(!grant_covers(&grants(&vault), &elsewhere), "the grant is the vault and nothing beside it");
        assert!(grant_covers(&grants(&vault), &format!("{}/Daily/x.md", dir.path().display())));
    }

    #[test]
    fn no_verb_for_a_hidden_clip_an_image_or_no_vault() {
        let dir = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let vault = vault_at(dir.path(), data.path());
        let verbs = all(vault.clone());
        let image = ctx(ClipKind::Image, "");
        let mut secret = ctx(ClipKind::Text, "hunter2").clip().unwrap().clone();
        secret.meta = serde_json::json!({ crate::store::clips::META_SECRET_KEY: true });
        // The bug hunt (F2-4): also refuse a password manager's clip or one marked private by
        // its app, since the user can explicitly attach or choose any vault note for Ask.
        let mut manager = ctx(ClipKind::Text, "hunter2").clip().unwrap().clone();
        manager.source.bundle_id = Some("com.1password.1password".into());
        let mut marked = ctx(ClipKind::Text, "hunter2").clip().unwrap().clone();
        marked.meta = serde_json::json!({ crate::capture::secrecy::META_MARKED_CONCEALED: true });
        assert!(crate::capture::secrecy::clip_is_uncertain(&marked), "the test's mark is the one secrecy reads");
        for verb in &verbs {
            assert!(!verb.applies_to(image.clip().unwrap()));
            assert!(!verb.applies_to(&secret), "{} offered on a hidden clip", verb.id());
            assert!(!verb.applies_to(&manager), "{} offered on a password manager's clip", verb.id());
            assert!(!verb.applies_to(&marked), "{} offered on a clip marked private", verb.id());
            assert!(verb.applies_to(ctx(ClipKind::Text, "x").clip().unwrap()), "the control: {}", verb.id());
        }
        let nowhere = tempfile::tempdir().unwrap();
        let settings = Arc::new(Settings::load(nowhere.path()));
        settings.set(crate::vault::SETTING_PATH, serde_json::json!("/definitely/not/a/vault")).unwrap();
        let none = Vault::new(&crate::vault::Dirs::in_one(nowhere.path()), settings, None, Arc::new(NoOpen));
        none.start();
        for verb in all(none) {
            assert!(!verb.applies_to(ctx(ClipKind::Text, "x").clip().unwrap()));
        }
    }

    #[test]
    fn every_text_kind_is_listed() {
        let want: Vec<ClipKind> = ClipKind::ALL.iter().copied().filter(|k| carries_text(*k)).collect();
        assert_eq!(TEXT_KINDS, want.as_slice());
    }

    #[test]
    fn no_obsidian_verb_is_still_deferred() {
        for (id, ..) in VERBS {
            assert!(super::super::builtin::DEFERRED.iter().all(|d| d.id != *id), "{id} is shipped and still DEFERRED");
        }
    }
}
