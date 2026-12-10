//! Verbs that hand a clip to the operating system: reveal a file, open a link.
//!
//! "how do i access files/folders, go to links, go to urls, all that sort of thing?"
//!
//! The answer before this module was **you cannot**. `file.open`, `file.reveal` and
//! `file.quickLook` were all in [`super::builtin::DEFERRED`], so a `File` clip had no verbs at
//! all and a `Url` clip could only be pasted. Copying a path or a link into Dibs and then
//! wanting to go there is close to the most obvious thing a user would try.
//!
//! ## Two of the three shipped, and the split is the point
//!
//! The deferral note for `file.open` and `file.reveal` gave a real reason, not a shrug: a
//! clip's path is **arbitrary user content**, unlike a bundle `apps::AppCatalog` discovered by
//! scanning known directories, so it wanted the `Fs` permission prompt that still does not
//! exist. That reasoning survives contact — but it does not apply equally to both verbs:
//!
//! | verb | ships | why |
//! |---|---|---|
//! | `file.reveal` | **yes** | Shows a location in Finder. Reads no content, runs nothing, and is what the user asked for by copying the path. |
//! | `url.open` | **yes** | Allowlisted to `http`/`https`/`mailto` in the platform layer, so a hostile scheme cannot reach Launch Services. |
//! | `file.open` | **no** | Hands the file to whatever application claims it — for a `.app`, a script or an installer that is *execution*, from a string that arrived on the pasteboard from another program. That is the one that genuinely wants a prompt, and it stays in `DEFERRED` with its reason rewritten rather than quietly widened. |
//!
//! ## Why these hold a platform handle
//!
//! Same shape as [`super::appverbs`]: a `Transform` is `fn(&str) -> Result<ActionResult>` and
//! cannot reach the OS, so each verb carries an `Arc<dyn Bundles>` and is testable against
//! `FakeBundles`, which *records* what it was asked to open. For `url.open` that recording is
//! the security assertion — `a_hostile_scheme_is_refused_before_it_reaches_the_os` asserts the
//! call never happened, which a fake returning `Ok(())` could not show.

use super::{Action, ActionContext, ActionError, Result};
use crate::contracts::{ActionKind, ActionResult, Clip, ClipKind};
use crate::platform::Bundles;
use async_trait::async_trait;
use std::path::PathBuf;
use std::sync::Arc;

/// One verb that hands a clip to the OS.
pub struct Opener {
    id: &'static str,
    title: &'static str,
    keywords: &'static [&'static str],
    icon: Option<&'static str>,
    applies: fn(&Clip) -> bool,
    prefers: &'static [ClipKind],
    run: fn(&Clip, &str, &dyn Bundles) -> Result<ActionResult>,
    bundles: Arc<dyn Bundles>,
}

#[async_trait]
impl Action for Opener {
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
        self.icon
    }

    fn kind(&self) -> ActionKind {
        ActionKind::Clip
    }

    fn applies_to(&self, clip: &Clip) -> bool {
        // A secret is excluded for the same reason every `Transform` excludes one: the whole
        // point of hiding a clip is that its contents stop being acted on. Revealing the path
        // of a hidden clip would put it in a Finder window title.
        !crate::store::clips::is_secret(clip) && (self.applies)(clip)
    }

    fn preferred_kinds(&self) -> &[ClipKind] {
        self.prefers
    }

    async fn run(&self, ctx: &ActionContext) -> Result<ActionResult> {
        let clip = ctx.clip().ok_or(ActionError::MissingNoun {
            id: self.id.to_owned(),
            needs: "a selected clip",
        })?;
        (self.run)(clip, ctx.text(), self.bundles.as_ref())
    }
}

/// Every opener, bound to one platform handle.
pub fn all(bundles: Arc<dyn Bundles>) -> Vec<Arc<dyn Action>> {
    OPENERS
        .iter()
        .map(|spec| {
            Arc::new(Opener {
                id: spec.id,
                title: spec.title,
                keywords: spec.keywords,
                icon: spec.icon,
                applies: spec.applies,
                prefers: spec.prefers,
                run: spec.run,
                bundles: bundles.clone(),
            }) as Arc<dyn Action>
        })
        .collect()
}

struct Spec {
    id: &'static str,
    title: &'static str,
    keywords: &'static [&'static str],
    icon: Option<&'static str>,
    applies: fn(&Clip) -> bool,
    prefers: &'static [ClipKind],
    run: fn(&Clip, &str, &dyn Bundles) -> Result<ActionResult>,
}

static OPENERS: &[Spec] = &[
    Spec {
        id: "file.reveal",
        title: "Reveal in Finder",
        keywords: &["finder", "show", "open in finder", "folder", "locate", "where"],
        icon: Some("📁"),
        applies: is_file,
        prefers: &[ClipKind::File],
        run: |clip, text, bundles| {
            let path = first_path(clip, text, bundles).ok_or_else(|| {
                // A `File` clip whose text holds no path is a classification that has gone
                // wrong; reporting it beats revealing the user's home directory.
                ActionError::Input("that clip does not name a file".to_owned())
            })?;
            bundles
                .reveal(&path)
                .map_err(|err| ActionError::Failed(err.to_string()))?;
            Ok(ActionResult::Close)
        },
    },
    Spec {
        id: "url.open",
        title: "Open link",
        keywords: &["open", "browser", "visit", "go", "url", "link", "web"],
        icon: Some("🔗"),
        applies: is_link,
        prefers: &[ClipKind::Url, ClipKind::Email],
        run: |clip, text, bundles| {
            let target = link_target(clip, text)
                .ok_or_else(|| ActionError::Input("that clip is not a link".to_owned()))?;
            bundles
                .open_url(&target)
                // The platform layer's allowlist rejection arrives here as an ordinary
                // failure, and it says which schemes are allowed — a refusal the user cannot
                // read is the same as a verb that does nothing.
                .map_err(|err| ActionError::Failed(err.to_string()))?;
            Ok(ActionResult::Close)
        },
    },
];

fn is_file(clip: &Clip) -> bool {
    clip.kind == ClipKind::File
}

/// A link, which is a `Url` clip or an `Email` one.
///
/// Email is included because "go to this address" is the same gesture — `mailto:` is on the
/// platform allowlist precisely so it can be.
fn is_link(clip: &Clip) -> bool {
    matches!(clip.kind, ClipKind::Url | ClipKind::Email)
}

/// The first path a `File` clip names.
///
/// `meta.filePaths` first, because the capture pipeline puts the real list there; the text is
/// the fallback for a clip captured before that existed. Only the **first**: revealing several
/// paths at once would need a multi-selection API, and one is what the verb's title promises.
fn first_path(clip: &Clip, text: &str, bundles: &dyn Bundles) -> Option<PathBuf> {
    if let Some(paths) = clip.meta.get("filePaths").and_then(|v| v.as_array()) {
        // Capture metadata is ordered, but it can outlive a source item or removable volume.
        // Existence, rather than non-emptiness, is what makes a path usable by Reveal.
        if let Some(first) = paths
            .iter()
            .filter_map(|value| value.as_str())
            .map(str::trim)
            .filter(|path| !path.is_empty())
            .map(PathBuf::from)
            .find(|path| bundles.path_exists(path))
        {
            return Some(first);
        }
    }
    let line = text.lines().next()?.trim();
    if line.is_empty() {
        return None;
    }
    let path = PathBuf::from(line);
    bundles.path_exists(&path).then_some(path)
}

/// What `url.open` should hand to the OS.
///
/// An `Email` clip carries a bare address, so it gets the `mailto:` scheme added — otherwise
/// the platform allowlist would refuse the very clips this verb declares itself for. A `Url`
/// clip is passed through untouched: guessing a scheme for it would mean deciding that
/// `example.com/../..` is `https://`, which is inventing a target the user did not copy.
fn link_target(clip: &Clip, text: &str) -> Option<String> {
    let raw = text.lines().next().unwrap_or(&clip.preview_text).trim();
    if raw.is_empty() {
        return None;
    }
    if clip.kind == ClipKind::Email && !raw.starts_with("mailto:") {
        return Some(format!("mailto:{raw}"));
    }
    Some(raw.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::{is_candidate, Registry};
    use crate::platform::fake::FakeBundles;
    use std::path::Path;

    fn registry(bundles: Arc<dyn Bundles>) -> Registry {
        let mut registry = Registry::new();
        for verb in all(bundles) {
            registry.register(verb).expect("openers register cleanly");
        }
        registry
    }

    fn clip_of(kind: ClipKind, text: &str) -> Clip {
        crate::actions::test_support::clip(kind, text)
    }

    fn ctx_of(kind: ClipKind, text: &str) -> ActionContext {
        ActionContext::for_clip(clip_of(kind, text), text)
    }

    // ── Reveal ───────────────────────────────────────────────────────────

    struct DiskEntryBundles;

    impl Bundles for DiskEntryBundles {
        fn reveal(&self, _path: &Path) -> crate::platform::Result<()> { Ok(()) }
        fn version(&self, _path: &Path) -> Option<String> { None }
        fn open_path(&self, _path: &Path) -> crate::platform::Result<()> { Ok(()) }
        fn open_url(&self, _url: &str) -> crate::platform::Result<()> { Ok(()) }
        fn trash(&self, _path: &Path) -> crate::platform::Result<()> { Ok(()) }
        fn icon_png(&self, _path: &Path, _edge: u32) -> Option<Vec<u8>> { None }
    }

    #[cfg(unix)]
    #[test]
    fn finder_reveal_precheck_accepts_folders_and_dangling_symlinks() {
        // Finder reveals directory entries, not only targets that `Path::exists` can follow.
        // A folder and a symlink whose target was removed both remain selectable in Finder.
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("folder");
        std::fs::create_dir(&folder).unwrap();
        let link = dir.path().join("dangling");
        std::os::unix::fs::symlink(dir.path().join("gone"), &link).unwrap();
        let clip = clip_of(ClipKind::File, "");

        for revealable in [&folder, &link] {
            assert_eq!(
                first_path(&clip, revealable.to_str().unwrap(), &DiskEntryBundles),
                Some(revealable.clone()),
                "Finder can reveal {}",
                revealable.display()
            );
        }
    }

    #[tokio::test]
    async fn revealing_a_file_clip_shows_the_path_it_names() {
        let bundles = Arc::new(FakeBundles::new());
        let registry = registry(bundles.clone());

        let result = registry
            .run("file.reveal", &ctx_of(ClipKind::File, "/Users/me/notes.md"))
            .await
            .expect("reveal");

        assert_eq!(result, ActionResult::Close);
        assert_eq!(bundles.revealed(), vec![PathBuf::from("/Users/me/notes.md")]);
    }

    #[tokio::test]
    async fn revealing_takes_the_first_of_several_paths() {
        // The title says "Reveal in Finder", singular. Revealing four windows because a clip
        // held four paths is not what it promises.
        let bundles = Arc::new(FakeBundles::new());
        let registry = registry(bundles.clone());

        registry
            .run("file.reveal", &ctx_of(ClipKind::File, "/a/one\n/b/two\n/c/three"))
            .await
            .expect("reveal");

        assert_eq!(bundles.revealed(), vec![PathBuf::from("/a/one")]);
    }

    #[tokio::test]
    async fn revealing_uses_the_first_nonempty_path_in_capture_metadata() {
        // Capture metadata is the authoritative path list. One unavailable item must not hide a
        // later valid item or make Reveal fall back to the rendered text, which may be empty.
        let bundles = Arc::new(FakeBundles::new());
        let registry = registry(bundles.clone());
        let mut clip = clip_of(ClipKind::File, "");
        clip.meta = serde_json::json!({ "filePaths": ["", "  ", "/a/real"] });
        let context = ActionContext::for_clip(clip, "");

        registry
            .run("file.reveal", &context)
            .await
            .expect("the valid captured path should be revealed");

        assert_eq!(bundles.revealed(), vec![PathBuf::from("/a/real")]);
    }

    #[tokio::test]
    async fn revealing_skips_a_missing_captured_path_for_the_first_live_one() {
        // A disconnected volume or deleted first item must not hide a later item that Finder can
        // still reveal. Existence is asked through the platform fake, not the test process's disk.
        let bundles = Arc::new(FakeBundles::new());
        bundles.set_missing_paths([PathBuf::from("/Volumes/Gone/first.txt")]);
        let registry = registry(bundles.clone());
        let mut clip = clip_of(ClipKind::File, "");
        clip.meta = serde_json::json!({
            "filePaths": ["/Volumes/Gone/first.txt", "/Users/me/live.txt"]
        });

        registry
            .run("file.reveal", &ActionContext::for_clip(clip, ""))
            .await
            .expect("the live captured path should be revealed");

        assert_eq!(bundles.revealed(), vec![PathBuf::from("/Users/me/live.txt")]);
    }

    #[tokio::test]
    async fn a_file_clip_that_names_nothing_is_an_error_not_a_home_directory() {
        // The failure that matters: an empty path would resolve to somewhere, and that
        // somewhere is the user's home. Reporting beats revealing.
        let bundles = Arc::new(FakeBundles::new());
        let registry = registry(bundles.clone());

        let err = registry
            .run("file.reveal", &ctx_of(ClipKind::File, "   "))
            .await
            .expect_err("refused");

        assert!(err.to_string().contains("does not name a file"), "{err}");
        assert!(bundles.revealed().is_empty());
    }

    // ── Links ────────────────────────────────────────────────────────────

    #[tokio::test]
    async fn opening_a_url_clip_hands_the_link_to_the_browser() {
        let bundles = Arc::new(FakeBundles::new());
        let registry = registry(bundles.clone());

        let result = registry
            .run("url.open", &ctx_of(ClipKind::Url, "https://example.com/x"))
            .await
            .expect("open");

        assert_eq!(result, ActionResult::Close);
        assert_eq!(bundles.opened_urls(), vec!["https://example.com/x".to_owned()]);
    }

    #[tokio::test]
    async fn an_uppercase_web_scheme_opens_like_the_same_lowercase_scheme() {
        // RFC 3986 schemes are case-insensitive, and capture classifies this as a URL. The
        // allowlist must compare the scheme without weakening the set of schemes it permits.
        let bundles = Arc::new(FakeBundles::new());
        let registry = registry(bundles.clone());

        registry
            .run("url.open", &ctx_of(ClipKind::Url, "HTTPS://example.com/x"))
            .await
            .expect("uppercase HTTPS is the same allowed scheme");

        assert_eq!(bundles.opened_urls(), vec!["HTTPS://example.com/x".to_owned()]);
    }

    #[tokio::test]
    async fn an_email_clip_gets_the_mailto_scheme_it_needs() {
        // Without this the allowlist would refuse the very clips the verb declares itself for.
        let bundles = Arc::new(FakeBundles::new());
        let registry = registry(bundles.clone());

        registry
            .run("url.open", &ctx_of(ClipKind::Email, "me@example.com"))
            .await
            .expect("open");

        assert_eq!(bundles.opened_urls(), vec!["mailto:me@example.com".to_owned()]);
    }

    #[tokio::test]
    async fn a_hostile_scheme_is_refused_before_it_reaches_the_os() {
        // The security assertion, and the reason `FakeBundles` records rather than returning
        // `Ok(())`: what matters is that the call **never happened**.
        // `x-apple.systempreferences:` reaches every pane on the machine, which is why
        // `PrivacyPane` exists as an enum — the same rule has to hold for clip content.
        let bundles = Arc::new(FakeBundles::new());
        let registry = registry(bundles.clone());

        for hostile in [
            "javascript:alert(1)",
            "x-apple.systempreferences:com.apple.preference.security",
            "file:///etc/passwd",
            "data:text/html,<script>",
        ] {
            let err = registry
                .run("url.open", &ctx_of(ClipKind::Url, hostile))
                .await
                .expect_err("should refuse");
            assert!(err.to_string().contains("http"), "{hostile}: {err}");
        }

        assert!(
            bundles.opened_urls().is_empty(),
            "a hostile scheme reached the OS: {:?}",
            bundles.opened_urls()
        );
    }

    // ── Applicability ────────────────────────────────────────────────────

    #[test]
    fn each_verb_is_offered_on_exactly_the_kinds_it_is_for() {
        let registry = registry(Arc::new(FakeBundles::new()));

        for kind in ClipKind::ALL.iter().copied() {
            let ctx = ctx_of(kind, "something");
            let offered: Vec<&str> = registry
                .all()
                .iter()
                .filter(|verb| is_candidate(verb.as_ref(), &ctx))
                .map(|verb| match verb.id() {
                    "file.reveal" => "file.reveal",
                    "url.open" => "url.open",
                    other => other,
                })
                .collect();

            let expected: Vec<&str> = match kind {
                ClipKind::File => vec!["file.reveal"],
                ClipKind::Url | ClipKind::Email => vec!["url.open"],
                _ => vec![],
            };
            assert_eq!(offered, expected, "{kind:?}");
        }
    }

    #[test]
    fn no_opener_touches_a_hidden_clip() {
        // Hiding a clip means its contents stop being acted on, and a revealed path shows up
        // in a Finder window title.
        let registry = registry(Arc::new(FakeBundles::new()));
        let mut clip = clip_of(ClipKind::File, "/Users/me/secret.pem");
        clip.meta = serde_json::json!({ "secret": true });
        let ctx = ActionContext::for_clip(clip, "/Users/me/secret.pem");

        for verb in registry.all() {
            assert!(
                !is_candidate(verb.as_ref(), &ctx),
                "{} was offered on a hidden clip",
                verb.id()
            );
        }
    }

    #[test]
    fn no_opener_declares_a_permission_nothing_grants() {
        // Same reasoning as `appverbs`: `resolve` hands registry actions `Grants::none()`, so a
        // declared permission would be a verb that always refuses itself. What bounds these is
        // the *scheme allowlist* and the fact that the path came from the user's own clipboard.
        for verb in all(Arc::new(FakeBundles::new())) {
            assert!(verb.needs().is_empty(), "{} declares a permission", verb.id());
        }
    }
}
