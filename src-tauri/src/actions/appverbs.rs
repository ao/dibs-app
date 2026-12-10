//! Verbs about an application — spec §5.2's grammar, applied to the launcher.
//!
//! "for the applications in the list that appear, it would be great to have Actions for
//! them as well.. you could 'open in Finder', 'Delete them', 'view their filesize', etc"
//!
//! ## Why these are not `Transform`s
//!
//! Every built-in in `builtin.rs` is `fn(&str) -> Result<ActionResult>`: a pure function
//! of a clip's text. An application has no text. It has a path, a version, a size, and a
//! place in Finder — so these four verbs take [`AppNoun`] instead, and `ActionKind::App`
//! is what stops them being offered on a clip (and stops *Pretty-print JSON* being
//! offered on Safari).
//!
//! ## Why they hold a platform handle
//!
//! Three of the four make an AppKit call, so unlike a `Transform` they cannot be a
//! `static` table: each carries an `Arc<dyn Bundles>`. That is also what makes them
//! testable — `FakeBundles` records the calls, so
//! `trash_moves_the_bundle_the_verb_was_given_and_nothing_else` can assert *which* path
//! a destructive verb touched rather than only that it returned `Ok`.
//!
//! ## Why they declare no `Permission`
//!
//! `apps::AppAction` declares [`Permission::Shell`] because launching an application
//! spawns `/usr/bin/open`. None of these four spawns anything: they call `NSWorkspace`,
//! `NSBundle` and `NSFileManager`, and they walk one directory with `std::fs`.
//!
//! More importantly, a permission here could not be honest. `needs()` returns a
//! `&'static [Permission]`, so an `Fs` grant would have to name a path before knowing
//! which bundle it was about — and `Grants::none()` is what `resolve` hands every
//! registry action, so declaring one would ship four verbs that always refuse
//! themselves. What actually bounds these verbs is the noun: the only paths reachable
//! are bundles [`apps::AppCatalog`] found under the configured search paths, resolved
//! by id in `ipc::commands::action_context`. The webview cannot name a path at all.
//!
//! ## Deleting
//!
//! `app.trash` moves the bundle to the Trash and is marked [`Action::destructive`], which
//! obliges the panel to confirm first. Neither half is optional: the Trash is what makes
//! the verb recoverable, and the confirmation is what keeps it off the end of a `↵` in a
//! list the user is typing to filter.

use super::{Action, ActionContext, ActionError, AppNoun, Result};
use crate::contracts::{ActionKind, ActionResult, ToastVariant};
use crate::platform::Bundles;
use async_trait::async_trait;
use std::path::Path;
use std::sync::Arc;

/// One verb about an application.
///
/// `run` takes the noun and the platform handle, which is what a `Transform`'s
/// `fn(&str)` cannot express.
pub struct AppVerb {
    id: &'static str,
    title: &'static str,
    keywords: &'static [&'static str],
    icon: Option<&'static str>,
    destructive: bool,
    run: fn(&AppNoun, &dyn Bundles) -> Result<ActionResult>,
    bundles: Arc<dyn Bundles>,
}

#[async_trait]
impl Action for AppVerb {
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
        ActionKind::App
    }

    fn destructive(&self) -> bool {
        self.destructive
    }

    async fn run(&self, ctx: &ActionContext) -> Result<ActionResult> {
        // `run_checked` has already refused a context with no application, so this is
        // unreachable rather than a case to handle — but it is an error and not an
        // `expect`, because "unreachable" here depends on a caller two modules away.
        let app = ctx.app().ok_or(ActionError::MissingNoun {
            id: self.id.to_owned(),
            needs: "a selected application",
        })?;
        (self.run)(app, self.bundles.as_ref())
    }
}

/// Every app verb, bound to one platform handle.
pub fn all(bundles: Arc<dyn Bundles>) -> Vec<Arc<dyn Action>> {
    VERBS
        .iter()
        .map(|spec| {
            Arc::new(AppVerb {
                id: spec.id,
                title: spec.title,
                keywords: spec.keywords,
                icon: spec.icon,
                destructive: spec.destructive,
                run: spec.run,
                bundles: bundles.clone(),
            }) as Arc<dyn Action>
        })
        .collect()
}

/// The table, so adding a verb is one row.
struct Spec {
    id: &'static str,
    title: &'static str,
    keywords: &'static [&'static str],
    icon: Option<&'static str>,
    destructive: bool,
    run: fn(&AppNoun, &dyn Bundles) -> Result<ActionResult>,
}

static VERBS: &[Spec] = &[
    Spec {
        id: "app.reveal",
        title: "Reveal in Finder",
        keywords: &["finder", "show", "open in finder", "locate", "where"],
        icon: Some("📁"),
        destructive: false,
        run: |app, bundles| {
            bundles
                .reveal(&app.path)
                .map_err(|err| ActionError::Failed(err.to_string()))?;
            // `Close`, not a toast. Finder is now in front with the bundle selected, so
            // the user has already seen the result; a panel left open behind it would be
            // one more thing to dismiss.
            Ok(ActionResult::Close)
        },
    },
    Spec {
        id: "app.info",
        title: "Show size and version",
        keywords: &["size", "filesize", "how big", "version", "disk", "info"],
        icon: Some("ℹ️"),
        destructive: false,
        run: |app, bundles| {
            Ok(ActionResult::Toast {
                message: describe(app, bundles),
                variant: ToastVariant::Info,
            })
        },
    },
    Spec {
        id: "app.path",
        title: "Copy path",
        keywords: &["path", "location", "copy path", "directory", "folder"],
        icon: Some("⌘"),
        destructive: false,
        // The one verb that needs no platform call at all: the noun already carries the
        // path, and `run_action` puts a `NewClip` on the clipboard the same way it does
        // for every text transform.
        run: |app, _| {
            Ok(ActionResult::NewClip {
                text: app.path.to_string_lossy().into_owned(),
            })
        },
    },
    Spec {
        id: "app.trash",
        title: "Move to Trash",
        keywords: &["delete", "remove", "uninstall", "trash", "bin"],
        icon: Some("🗑"),
        destructive: true,
        run: |app, bundles| {
            bundles
                .trash(&app.path)
                .map_err(|err| ActionError::Failed(err.to_string()))?;
            Ok(ActionResult::Toast {
                // Names what happened *and where it went*, because "Moved to Trash" alone
                // leaves the user wondering whether it is recoverable. It is — by Put Back, and
                // not by ⌘Z in Finder, whose Undo does not undo what another app put in the Trash.
                message: format!("{} is in the Trash. To get it back, open the Trash in Finder and choose Put Back.", app.name),
                variant: ToastVariant::Info,
            })
        },
    },
];

// ─── The size of a bundle ────────────────────────────────────────────────────

/// One line describing an application: name, size on disk, version.
///
/// Separate from the verb so it is assertable without a registry. The order is what a
/// user asked for first — "view their filesize" — then the version, which is the thing
/// you want when you are deciding whether to trash it.
pub fn describe(app: &AppNoun, bundles: &dyn Bundles) -> String {
    let mut parts = vec![app.name.clone()];

    match bundle_size(&app.path) {
        Size::Exact(bytes) => parts.push(format_size(bytes)),
        // "over" rather than a wrong precise number. A bundle big enough to hit the cap
        // is rare, and reporting 4.2 GB when the walk stopped at 200,000 files would be a
        // confident lie about the one thing this verb exists to answer.
        Size::AtLeast(bytes) => parts.push(format!("over {}", format_size(bytes))),
        Size::Unknown => parts.push("size unavailable".to_owned()),
    }

    if let Some(version) = bundles.version(&app.path) {
        parts.push(format!("Version {version}"));
    }

    parts.join(" · ")
}

/// What a directory walk found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Size {
    Exact(u64),
    /// The walk hit [`MAX_ENTRIES`] or [`MAX_DEPTH`] and stopped.
    AtLeast(u64),
    /// The path could not be read at all — it was moved or unmounted since the
    /// catalogue last scanned.
    Unknown,
}

/// Entries visited before the walk gives up.
///
/// An application bundle is a directory tree of unknown size, and this runs while a
/// panel is open. 200,000 entries is far above any real bundle (Xcode, the largest
/// thing most Macs have, is roughly a tenth of it) and far below a number that would
/// make the panel wait.
pub const MAX_ENTRIES: usize = 200_000;

/// How deep the walk goes. Bundles nest helpers inside frameworks inside bundles; 32 is
/// past anything real and is the second half of the guarantee that this terminates.
pub const MAX_DEPTH: usize = 32;

/// Bytes on disk under `path`.
///
/// Iterative rather than recursive, so a pathological tree cannot overflow the stack —
/// which matters because the depth cap is a *policy* and the stack is not.
///
/// **Symlinks are counted but never followed.** A bundle containing a symlink to `/` must
/// not turn a size query into a full-disk walk, and a symlink to a 4 GB file is not 4 GB
/// of *this* bundle. `symlink_metadata` is what gives the link's own size.
pub fn bundle_size(path: &Path) -> Size {
    let Ok(root) = std::fs::symlink_metadata(path) else {
        return Size::Unknown;
    };
    if !root.is_dir() {
        return Size::Exact(root.len());
    }

    let mut total: u64 = 0;
    let mut visited: usize = 0;
    let mut truncated = false;
    let mut pending: Vec<(std::path::PathBuf, usize)> = vec![(path.to_owned(), 0)];

    while let Some((dir, depth)) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            // An unreadable subdirectory is ordinary — some bundles ship
            // root-owned helpers. Skip it and keep counting rather than
            // reporting nothing.
            continue;
        };
        for entry in entries.flatten() {
            visited += 1;
            if visited > MAX_ENTRIES {
                truncated = true;
                break;
            }
            let Ok(meta) = entry.metadata() else { continue };
            if meta.is_dir() {
                if depth + 1 > MAX_DEPTH {
                    truncated = true;
                    continue;
                }
                pending.push((entry.path(), depth + 1));
            } else {
                total = total.saturating_add(meta.len());
            }
        }
        if truncated {
            break;
        }
    }

    if truncated {
        Size::AtLeast(total)
    } else {
        Size::Exact(total)
    }
}

/// Bytes as a person would read them.
///
/// Powers of 1000 with SI units, because that is what Finder's Get Info shows and this
/// number's only job is to be comparable with it. A 500 MB app that Dibs called
/// "477 MB" would read as a bug in Dibs.
pub fn format_size(bytes: u64) -> String {
    const UNITS: &[&str] = &["bytes", "KB", "MB", "GB", "TB"];
    if bytes < 1000 {
        return format!("{bytes} bytes");
    }

    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1000.0 && unit < UNITS.len() - 1 {
        value /= 1000.0;
        unit += 1;
    }
    // One decimal below 100, none above: "1.4 GB" is useful, "412.7 MB" is noise.
    if value < 100.0 {
        format!("{value:.1} {}", UNITS[unit])
    } else {
        format!("{value:.0} {}", UNITS[unit])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::{is_candidate, run_checked, Registry};
    use crate::platform::fake::FakeBundles;
    use crate::contracts::ClipKind;

    fn noun(path: &Path) -> AppNoun {
        AppNoun {
            id: "app.safari".to_owned(),
            name: "Safari".to_owned(),
            path: path.to_owned(),
        }
    }

    fn registry(bundles: Arc<dyn Bundles>) -> Registry {
        let mut registry = Registry::new();
        for verb in all(bundles) {
            registry.register(verb).expect("app verbs register cleanly");
        }
        registry
    }

    /// A directory tree under the OS temp dir, removed on drop.
    struct Tree(std::path::PathBuf);

    impl Tree {
        fn new(tag: &str) -> Self {
            let unique = format!(
                "dibs-appverbs-{tag}-{}-{:?}",
                std::process::id(),
                std::thread::current().id()
            );
            let root = std::env::temp_dir().join(unique);
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(&root).expect("temp dir");
            Self(root)
        }

        fn file(&self, rel: &str, bytes: usize) -> &Self {
            let path = self.0.join(rel);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).expect("parent");
            }
            std::fs::write(path, vec![b'x'; bytes]).expect("write");
            self
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Tree {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    // ── The size walk ────────────────────────────────────────────────────

    #[test]
    fn a_bundles_size_is_every_file_under_it() {
        let tree = Tree::new("size");
        tree.file("Contents/Info.plist", 1000)
            .file("Contents/MacOS/Safari", 2500)
            .file("Contents/Resources/deep/deeper/asset.png", 500);

        assert_eq!(bundle_size(tree.path()), Size::Exact(4000));
    }

    #[test]
    fn a_path_that_is_gone_reports_unknown_rather_than_zero() {
        // Zero and "cannot tell" are different answers, and only one of them is a
        // reason to say "size unavailable" instead of "0 bytes". The catalogue can be
        // seconds out of date, so this is a real case rather than a defensive one.
        let missing = std::env::temp_dir().join("dibs-appverbs-does-not-exist");
        assert_eq!(bundle_size(&missing), Size::Unknown);
    }

    #[test]
    fn an_empty_bundle_is_zero_bytes_not_unknown() {
        let tree = Tree::new("empty");
        assert_eq!(bundle_size(tree.path()), Size::Exact(0));
    }

    #[test]
    fn a_single_file_is_its_own_size() {
        let tree = Tree::new("single");
        tree.file("thing.bin", 77);
        assert_eq!(bundle_size(&tree.path().join("thing.bin")), Size::Exact(77));
    }

    #[test]
    fn a_tree_deeper_than_the_cap_reports_at_least_rather_than_walking_forever() {
        // The depth cap is the half of the termination guarantee that a symlink loop
        // would otherwise defeat. What matters is not that the constant exists but that
        // exceeding it *changes the answer* — an over-deep tree must come back as
        // `AtLeast`, so `describe` says "over 3.0 KB" instead of a confident wrong total.
        let tree = Tree::new("deep");
        let mut rel = String::new();
        for _ in 0..(MAX_DEPTH + 2) {
            rel.push_str("d/");
        }
        // One file above the cap and one below it, so a `Size::Exact` here would mean the
        // walk had ignored the cap entirely.
        tree.file("shallow.bin", 3_000)
            .file(&format!("{rel}buried.bin"), 5_000);

        match bundle_size(tree.path()) {
            Size::AtLeast(bytes) => assert!(bytes >= 3_000, "lost the shallow file: {bytes}"),
            other => panic!("an over-deep tree should be reported as AtLeast, got {other:?}"),
        }
    }

    // ── Formatting ───────────────────────────────────────────────────────

    #[test]
    fn sizes_read_the_way_finder_writes_them() {
        assert_eq!(format_size(0), "0 bytes");
        assert_eq!(format_size(999), "999 bytes");
        assert_eq!(format_size(1_000), "1.0 KB");
        assert_eq!(format_size(1_500), "1.5 KB");
        assert_eq!(format_size(99_900_000), "99.9 MB");
        // Past 100 the decimal is noise, so it goes.
        assert_eq!(format_size(412_300_000), "412 MB");
        assert_eq!(format_size(1_400_000_000), "1.4 GB");
    }

    #[test]
    fn the_largest_unit_does_not_overflow_into_a_missing_one() {
        // `u64::MAX` bytes is not a real bundle, but the loop's exit condition is
        // `unit < UNITS.len() - 1` and an off-by-one there would index past the table.
        assert!(format_size(u64::MAX).ends_with(" TB"));
    }

    // ── describe ─────────────────────────────────────────────────────────

    #[test]
    fn the_info_line_leads_with_the_size_the_user_asked_for() {
        let tree = Tree::new("describe");
        tree.file("Contents/MacOS/app", 2_500_000);
        let bundles = FakeBundles::with_version("17.5");

        assert_eq!(
            describe(&noun(tree.path()), &bundles),
            "Safari · 2.5 MB · Version 17.5"
        );
    }

    #[test]
    fn a_bundle_with_no_version_key_still_reports_its_size() {
        // Most shipped bundles store `Info.plist` as a binary plist and some omit the
        // key entirely. A missing version must cost the version and nothing else.
        let tree = Tree::new("noversion");
        tree.file("Contents/MacOS/app", 1_000);

        assert_eq!(
            describe(&noun(tree.path()), &FakeBundles::new()),
            "Safari · 1.0 KB"
        );
    }

    #[test]
    fn a_vanished_bundle_says_so_instead_of_claiming_zero_bytes() {
        let gone = std::env::temp_dir().join("dibs-appverbs-vanished");
        assert_eq!(
            describe(&noun(&gone), &FakeBundles::new()),
            "Safari · size unavailable"
        );
    }

    // ── The verbs ────────────────────────────────────────────────────────

    #[tokio::test]
    async fn reveal_shows_the_bundle_and_closes_the_panel() {
        let bundles = Arc::new(FakeBundles::new());
        let registry = registry(bundles.clone());
        let ctx = ActionContext::for_app(noun(Path::new("/Applications/Safari.app")));

        let result = registry.run("app.reveal", &ctx).await.expect("reveal");

        assert_eq!(result, ActionResult::Close);
        assert_eq!(
            bundles.revealed(),
            vec![std::path::PathBuf::from("/Applications/Safari.app")]
        );
    }

    #[tokio::test]
    async fn a_reveal_that_fails_says_so_rather_than_closing_silently() {
        // Closing on failure would be indistinguishable from success: the panel
        // disappears and no Finder window opens, which reads as "the app is broken".
        let bundles = Arc::new(FakeBundles::failing("the bundle is not there"));
        let registry = registry(bundles);
        let ctx = ActionContext::for_app(noun(Path::new("/Applications/Gone.app")));

        let err = registry.run("app.reveal", &ctx).await.expect_err("fails");

        assert!(err.to_string().contains("not there"), "{err}");
    }

    #[tokio::test]
    async fn trash_moves_the_bundle_the_verb_was_given_and_nothing_else() {
        // The assertion that matters for a destructive verb is *which* path it touched.
        let bundles = Arc::new(FakeBundles::new());
        let registry = registry(bundles.clone());
        let ctx = ActionContext::for_app(noun(Path::new("/Applications/Safari.app")));

        registry.run("app.trash", &ctx).await.expect("trash");

        assert_eq!(
            bundles.trashed(),
            vec![std::path::PathBuf::from("/Applications/Safari.app")]
        );
        assert!(bundles.revealed().is_empty(), "trash revealed something");
    }

    #[tokio::test]
    async fn trash_reports_that_it_is_recoverable() {
        let bundles = Arc::new(FakeBundles::new());
        let registry = registry(bundles);
        let ctx = ActionContext::for_app(noun(Path::new("/Applications/Safari.app")));

        let result = registry.run("app.trash", &ctx).await.expect("trash");

        let ActionResult::Toast { message, .. } = result else {
            panic!("trash should report what happened");
        };
        assert!(message.contains("Trash"), "{message}");
        assert!(message.contains("back"), "no way back offered: {message}");
        // And the way back is one that works: it said "⌘Z in Finder puts it back", and Finder's
        // Undo does not undo what another app put in the Trash. Put Back does (the 0.3.0 re-check,
        // as `files.trash` was fixed for the hunt's 16).
        assert!(message.contains("Put Back") && !message.contains("⌘Z"), "{message}");
    }

    #[tokio::test]
    async fn a_failed_trash_is_an_error_and_not_a_success_toast() {
        // `/Applications` is frequently not writable by the logged-in user. Reporting
        // "moved to Trash" when nothing moved is the worst outcome available here.
        let bundles = Arc::new(FakeBundles::failing("permission denied"));
        let registry = registry(bundles.clone());
        let ctx = ActionContext::for_app(noun(Path::new("/Applications/Safari.app")));

        let err = registry.run("app.trash", &ctx).await.expect_err("fails");

        assert!(err.to_string().contains("permission denied"), "{err}");
        assert!(bundles.trashed().is_empty());
    }

    #[tokio::test]
    async fn copy_path_puts_the_bundle_path_on_the_clipboard() {
        let registry = registry(Arc::new(FakeBundles::new()));
        let ctx = ActionContext::for_app(noun(Path::new("/Applications/Safari.app")));

        let result = registry.run("app.path", &ctx).await.expect("path");

        assert_eq!(
            result,
            ActionResult::NewClip {
                text: "/Applications/Safari.app".to_owned()
            }
        );
    }

    // ── The kind is the gate ─────────────────────────────────────────────

    #[test]
    fn an_app_verb_is_never_offered_on_a_clip() {
        // The reason `ActionKind::App` exists. A clip context carries no application, so
        // `supports` refuses every one of these — which is what keeps "Move to Trash"
        // out of the verb list for a copied paragraph.
        let registry = registry(Arc::new(FakeBundles::new()));
        let clip_ctx = crate::actions::test_support::ctx(ClipKind::Text, "hello");

        for verb in registry.all() {
            assert!(
                !is_candidate(verb.as_ref(), &clip_ctx),
                "{} was offered on a clip",
                verb.id()
            );
        }
    }

    #[test]
    fn an_app_verb_is_never_offered_without_an_application() {
        let registry = registry(Arc::new(FakeBundles::new()));
        let typed = ActionContext::for_query("safari");

        for verb in registry.all() {
            assert!(
                !is_candidate(verb.as_ref(), &typed),
                "{} was offered for a bare query",
                verb.id()
            );
        }
    }

    #[test]
    fn every_app_verb_is_offered_when_an_application_is_selected() {
        let registry = registry(Arc::new(FakeBundles::new()));
        let ctx = ActionContext::for_app(noun(Path::new("/Applications/Safari.app")));

        for verb in registry.all() {
            assert!(
                is_candidate(verb.as_ref(), &ctx),
                "{} was withheld from an application",
                verb.id()
            );
        }
    }

    #[tokio::test]
    async fn running_an_app_verb_without_the_noun_is_refused_before_anything_happens() {
        // `run_checked` is the only way in, and this is the check that makes the
        // `ok_or` in `run` unreachable rather than merely unlikely.
        let bundles = Arc::new(FakeBundles::new());
        let verbs = all(bundles.clone());
        let trash = verbs
            .iter()
            .find(|verb| verb.id() == "app.trash")
            .expect("app.trash");

        let err = run_checked(trash.as_ref(), &ActionContext::global())
            .await
            .expect_err("refused");

        assert!(matches!(err, ActionError::MissingNoun { .. }), "{err}");
        assert!(bundles.trashed().is_empty(), "it trashed something anyway");
    }

    // ── Declarations ─────────────────────────────────────────────────────

    #[test]
    fn exactly_one_app_verb_is_destructive() {
        // The panel's confirmation step is keyed off this flag, so the flag being wrong
        // in either direction is a real defect: `true` on a harmless verb trains people
        // to click through the prompt, `false` on `app.trash` removes the prompt.
        let destructive: Vec<String> = all(Arc::new(FakeBundles::new()))
            .iter()
            .filter(|verb| verb.destructive())
            .map(|verb| verb.id().to_owned())
            .collect();

        assert_eq!(destructive, ["app.trash"]);
    }

    #[test]
    fn no_app_verb_declares_a_permission_it_would_be_refused() {
        // `resolve` hands every registry action `Grants::none()`, so a declared
        // permission here is not a safety measure — it is a verb that always fails. The
        // bound on these verbs is the noun, not a grant. See the module docs.
        for verb in all(Arc::new(FakeBundles::new())) {
            assert!(
                verb.needs().is_empty(),
                "{} declares a permission nothing grants",
                verb.id()
            );
        }
    }

    #[test]
    fn every_app_verb_names_itself_in_the_app_namespace() {
        for verb in all(Arc::new(FakeBundles::new())) {
            assert!(
                verb.id().starts_with("app."),
                "{} is not in the app namespace",
                verb.id()
            );
            assert_eq!(verb.kind(), ActionKind::App, "{}", verb.id());
        }
    }

    #[test]
    fn every_app_verb_is_searchable_by_a_word_someone_would_type() {
        // "delete" reaching *Move to Trash* is the whole reason `keywords` exists: the
        // user asked for "Delete them", and the verb is called something else.
        let by_word = |word: &str| {
            all(Arc::new(FakeBundles::new()))
                .iter()
                .any(|verb| verb.keywords().contains(&word))
        };

        for word in ["delete", "uninstall", "finder", "filesize", "path"] {
            assert!(by_word(word), "nothing matches '{word}'");
        }
    }
}
