//! The built-in actions — spec §9's "~20 built-in actions".
//!
//! ## One table, not twenty structs
//!
//! Every built-in is a [`Transform`]: an id, a title, some keywords, an
//! `applies_to` predicate, and a `fn(&str) -> Result<ActionResult>`. The whole
//! catalogue is therefore [`TRANSFORMS`], a `static` table — the same
//! schema-driven shape `settings/schema.rs` uses, and for the same reason. Adding
//! an action costs one row and one pure function; there is no per-action
//! boilerplate to get wrong, and nothing to forget to register.
//!
//! ## Every built-in returns `NewClip`, never `ReplaceClip`
//!
//! `ActionResult` offers both. All twenty-three of these choose `NewClip`, and the
//! choice is load-bearing rather than incidental:
//!
//! * **`ReplaceClip` destroys data in the one application whose job is not losing
//!   it.** A base64 decode that turns out to have been the wrong action has
//!   overwritten the only copy of the original.
//! * **`NewClip` puts the output at the top of the history**, which is where ⏎
//!   pastes from — so the transform-then-paste flow works identically, and the
//!   original is one row down if it was a mistake.
//! * Near-duplicates in the history are a solved problem: dedupe and eviction
//!   already handle them.
//!
//! `no_builtin_replaces_the_clip_it_was_run_on` asserts it for every action rather
//! than trusting the convention, because the failure is silent and unrecoverable.
//!
//! ## What is deliberately not here
//!
//! Spec §9 lists seven more actions than this ships. They all need a capability
//! this round does not implement — `Shell`, `Fs`, `Ai`, or the `Paster` — so
//! rather than shipping titles that do nothing, they are recorded in [`DEFERRED`]
//! with the permission each needs and why it is not here. A deferred action is
//! *not* registered, so the ⌘K panel never offers one; the table exists so the
//! gap is visible in code instead of only in a handover note.

use super::{carries_text, codec, color, json_fmt, text, urls, Action, ActionContext, Result};
use crate::contracts::{ActionKind, ActionResult, Clip, ClipKind, ToastVariant};
use async_trait::async_trait;
use std::sync::Arc;

/// One built-in action: metadata plus a pure function.
///
/// `transform` takes the clip's **full** text (see [`ActionContext::text`]) and
/// returns what the panel should do. It is a plain `fn` pointer rather than a
/// boxed closure so the whole catalogue can be a `static` table with no
/// initialisation and no allocation.
#[derive(Clone, Copy)]
pub struct Transform {
    pub id: &'static str,
    pub title: &'static str,
    /// Extra words the fuzzy matcher searches. What people type from memory, as
    /// opposed to what reads well in a list.
    pub keywords: &'static [&'static str],
    pub icon: Option<&'static str>,
    /// Kinds this action is *for*, feeding `typeAffinity` in `ranking`.
    pub preferred: &'static [ClipKind],
    /// Spec §5.2's `appliesTo` — the whole of smart type detection.
    pub applies: fn(&Clip) -> bool,
    pub transform: fn(&str) -> Result<ActionResult>,
}

#[async_trait]
impl Action for Transform {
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

    /// The clip's own predicate, **and** never a secret.
    ///
    /// Checked here rather than in each of the twenty-three `applies` functions, because
    /// this is a property of what a `Transform` *is* rather than of any one of them: every
    /// entry in [`TRANSFORMS`] answers with `NewClip` or `ReplaceClip`, and `run_action`
    /// realises both by writing to the pasteboard — so uppercasing a secret would put its
    /// plaintext into a **new, provenance-registered** clip at the top of the history. The write
    /// gate is the backstop, but the verb itself must still never offer that action.
    ///
    /// It covers `ai.ask` too, which is in the same table and matters most: the whole
    /// point of marking a token secret is that it does not get sent to a model.
    ///
    /// The consequence is that a secret has no ⌘K verbs at all, which is correct and is
    /// why the panel's empty state names that case specifically.
    fn applies_to(&self, clip: &Clip) -> bool {
        !crate::store::clips::is_secret(clip) && (self.applies)(clip)
    }

    fn preferred_kinds(&self) -> &[ClipKind] {
        self.preferred
    }

    async fn run(&self, ctx: &ActionContext) -> Result<ActionResult> {
        (self.transform)(ctx.text())
    }
}

/// Every built-in, as `Action` trait objects, for `Registry::with_builtins`.
pub fn all() -> Vec<Arc<dyn Action>> {
    TRANSFORMS
        .iter()
        .map(|t| Arc::new(*t) as Arc<dyn Action>)
        .collect()
}

// ─── applies_to predicates ───────────────────────────────────────────────────

/// Any clip with text worth transforming — everything but `Image` and `File`.
fn any_text(clip: &Clip) -> bool {
    carries_text(clip.kind)
}

/// Text a model may be asked about: not a clip whose secrecy is uncertain — a password manager's,
/// or one its app marked concealed (0.5.0, review I4) — which never goes to a provider.
fn askable_text(clip: &Clip) -> bool {
    any_text(clip) && !crate::capture::secrecy::clip_is_uncertain(clip)
}

/// An image, and only an image.
///
/// The complement of [`any_text`], and the reason `image.fullscreen` never appears on a
/// text clip. Every other predicate in this file answers "is there text worth
/// transforming"; this is the first that answers "is there a picture worth looking at".
fn image_only(clip: &Clip) -> bool {
    clip.kind == ClipKind::Image
}

/// Text with more than one line.
///
/// Reads `meta.lineCount`, which `capture::classify::extract_meta` already wrote —
/// rather than re-deriving it, which would mean this module had a second opinion
/// about what a line is.
///
/// A clip whose `meta` has no `lineCount` is *included*: the alternative is
/// hiding a working action because a metadata field is missing, and a "Sort lines"
/// that quietly vanishes is harder to diagnose than one that returns the input.
fn multiline_text(clip: &Clip) -> bool {
    carries_text(clip.kind) && clip.meta.get("lineCount").and_then(|v| v.as_u64()) != Some(1)
}

fn json_only(clip: &Clip) -> bool {
    clip.kind == ClipKind::Json
}

fn color_only(clip: &Clip) -> bool {
    clip.kind == ClipKind::Color
}

fn url_only(clip: &Clip) -> bool {
    clip.kind == ClipKind::Url
}

/// Kinds a base64 payload plausibly arrives as.
///
/// Narrower than `any_text` on purpose. `capture::classify` only calls something
/// `Base64` when it is at least 16 characters with an encoded-looking mix
/// (`classify::looks_like_base64`), so most real base64 arrives as `Text` — but
/// offering "Base64 decode" on an email address or a colour is noise.
fn decodable(clip: &Clip) -> bool {
    matches!(
        clip.kind,
        ClipKind::Base64 | ClipKind::Text | ClipKind::Code
    )
}

/// Kinds a percent-encoded string plausibly arrives as.
fn percent_decodable(clip: &Clip) -> bool {
    matches!(clip.kind, ClipKind::Url | ClipKind::Text | ClipKind::Code)
}

// ─── result helpers ──────────────────────────────────────────────────────────

/// The output as a new clip at the top of the history. See the module docs for
/// why this is never `ReplaceClip`.
fn new_clip(text: String) -> Result<ActionResult> {
    Ok(ActionResult::NewClip { text })
}

fn info(message: String) -> Result<ActionResult> {
    Ok(ActionResult::Toast {
        message,
        variant: ToastVariant::Info,
    })
}

// ─── the catalogue ───────────────────────────────────────────────────────────

/// Shorthand for a row, so the table reads as data rather than as struct syntax.
macro_rules! transform {
    (
        $id:literal, $title:literal,
        keywords: [$($keyword:literal),* $(,)?],
        prefers: [$($kind:expr),* $(,)?],
        applies: $applies:expr,
        run: $run:expr
    ) => {
        Transform {
            id: $id,
            title: $title,
            keywords: &[$($keyword),*],
            icon: None,
            preferred: &[$($kind),*],
            applies: $applies,
            transform: $run,
        }
    };
}

/// Every shipped action.
///
/// Grouped by namespace. The order is the registration order, which matters only
/// as a tiebreak of a tiebreak — `ranking` sorts by score, then title, then id.
pub static TRANSFORMS: &[Transform] = &[
    // ── json ─────────────────────────────────────────────────────────────
    transform!(
        "json.pretty", "Pretty-print JSON",
        keywords: ["format", "beautify", "indent"],
        prefers: [ClipKind::Json],
        applies: json_only,
        run: |text| json_fmt::pretty(text).and_then(new_clip)
    ),
    transform!(
        "json.minify", "Minify JSON",
        keywords: ["compact", "one line"],
        prefers: [ClipKind::Json],
        applies: json_only,
        run: |text| json_fmt::minify(text).and_then(new_clip)
    ),
    // ── base64 ───────────────────────────────────────────────────────────
    transform!(
        "base64.encode", "Base64 encode",
        keywords: ["b64"],
        prefers: [],
        applies: any_text,
        run: |text| new_clip(codec::encode_base64(text))
    ),
    transform!(
        "base64.decode", "Base64 decode",
        keywords: ["b64", "unbase64"],
        prefers: [ClipKind::Base64],
        applies: decodable,
        run: |text| codec::decode_base64(text.trim()).and_then(new_clip)
    ),
    // ── url ──────────────────────────────────────────────────────────────
    transform!(
        "url.encode", "URL-encode",
        keywords: ["percent encode", "escape", "uri"],
        prefers: [],
        applies: any_text,
        run: |text| new_clip(codec::encode_percent(text))
    ),
    transform!(
        "url.decode", "URL-decode",
        keywords: ["percent decode", "unescape", "uri"],
        prefers: [ClipKind::Url],
        applies: percent_decodable,
        run: |text| codec::decode_percent(text).and_then(new_clip)
    ),
    transform!(
        "url.stripTracking", "Strip tracking parameters",
        keywords: ["utm", "clean link", "share"],
        prefers: [ClipKind::Url],
        applies: url_only,
        run: |text| {
            let stripped = urls::strip_tracking(text.trim());
            if stripped.changed() {
                new_clip(stripped.url)
            } else {
                // Never a silent no-op (spec §10). Returning an identical NewClip
                // would also add a pointless duplicate to the history.
                info("No tracking parameters to remove".to_owned())
            }
        }
    ),
    // ── hash ─────────────────────────────────────────────────────────────
    transform!(
        "hash.sha256", "SHA-256",
        keywords: ["hash", "digest", "checksum", "shasum"],
        prefers: [],
        applies: any_text,
        run: |text| new_clip(text::sha256_hex(text))
    ),
    transform!(
        "hash.sha512", "SHA-512",
        keywords: ["hash", "digest", "checksum"],
        prefers: [],
        applies: any_text,
        run: |text| new_clip(text::sha512_hex(text))
    ),
    // ── case ─────────────────────────────────────────────────────────────
    transform!(
        "case.upper", "UPPERCASE",
        keywords: ["caps", "shout"],
        prefers: [],
        applies: any_text,
        run: |text| new_clip(text::upper_case(text))
    ),
    transform!(
        "case.lower", "lowercase",
        keywords: ["downcase"],
        prefers: [],
        applies: any_text,
        run: |text| new_clip(text::lower_case(text))
    ),
    transform!(
        "case.title", "Title Case",
        keywords: ["capitalise", "capitalize", "headline"],
        prefers: [],
        applies: any_text,
        run: |text| new_clip(text::title_case(text))
    ),
    transform!(
        "case.snake", "snake_case",
        keywords: ["underscore", "python"],
        prefers: [ClipKind::Code],
        applies: any_text,
        run: |text| new_clip(text::snake_case(text))
    ),
    transform!(
        "case.kebab", "kebab-case",
        keywords: ["dashes", "slug", "hyphen"],
        prefers: [ClipKind::Code],
        applies: any_text,
        run: |text| new_clip(text::kebab_case(text))
    ),
    transform!(
        "case.camel", "camelCase",
        keywords: ["javascript"],
        prefers: [ClipKind::Code],
        applies: any_text,
        run: |text| new_clip(text::camel_case(text))
    ),
    // ── text ─────────────────────────────────────────────────────────────
    transform!(
        "text.trim", "Trim whitespace",
        keywords: ["strip", "clean"],
        prefers: [],
        applies: any_text,
        run: |text| new_clip(text::trim(text))
    ),
    transform!(
        "text.stats", "Count lines, words and characters",
        keywords: ["wc", "length", "size"],
        prefers: [],
        applies: any_text,
        run: |text| info(text::stats(text).to_string())
    ),
    // ── lines ────────────────────────────────────────────────────────────
    transform!(
        "lines.sort", "Sort lines",
        keywords: ["alphabetise", "alphabetize", "order"],
        prefers: [],
        applies: multiline_text,
        run: |text| new_clip(text::sort_lines(text))
    ),
    transform!(
        "lines.reverse", "Reverse line order",
        keywords: ["flip", "invert"],
        prefers: [],
        applies: multiline_text,
        run: |text| new_clip(text::reverse_lines(text))
    ),
    transform!(
        "lines.dedupe", "Remove duplicate lines",
        keywords: ["unique", "uniq", "distinct"],
        prefers: [],
        applies: multiline_text,
        run: |text| new_clip(text::dedupe_lines(text))
    ),
    // ── color ────────────────────────────────────────────────────────────
    transform!(
        "color.toHex", "Convert colour to hex",
        keywords: ["hex", "#"],
        prefers: [ClipKind::Color],
        applies: color_only,
        run: |text| color::parse(text).map(|c| c.to_hex()).and_then(new_clip)
    ),
    transform!(
        "color.toRgb", "Convert colour to rgb()",
        keywords: ["rgb", "rgba"],
        prefers: [ClipKind::Color],
        applies: color_only,
        run: |text| color::parse(text).map(|c| c.to_rgb()).and_then(new_clip)
    ),
    transform!(
        "color.toHsl", "Convert colour to hsl()",
        keywords: ["hsl", "hsla", "hue"],
        prefers: [ClipKind::Color],
        applies: color_only,
        run: |text| color::parse(text).map(|c| c.to_hsl()).and_then(new_clip)
    ),
    // ── view ─────────────────────────────────────────────────────────────
    //
    // The first two verbs that are about *looking at* a clip rather than rewriting it.
    // They return `ActionResult::Reveal`, which names a view for the panel to open — the
    // core has no UI and must not grow one.
    //
    // They are `Transform` rows like everything else even though neither uses the text
    // they are handed. That is worth stating plainly: the alternative was a second action
    // type for "actions that ignore their input", and a table of twenty-five rows with one
    // shape beats twenty-three of one and two of another. `applies` is the only field that
    // does real work here, and it is the field that makes a verb type-aware.
    transform!(
        "image.fullscreen", "View image full size",
        keywords: ["fullscreen", "full screen", "preview", "zoom", "look", "big"],
        prefers: [ClipKind::Image],
        applies: image_only,
        run: |_| Ok(reveal("image"))
    ),
    transform!(
        "ai.ask", "Ask AI about this",
        keywords: ["ask", "ai", "explain", "chat", "gpt", "claude", "gemini"],
        prefers: [],
        applies: askable_text,
        run: |_| Ok(reveal("ask"))
    ),
    // "Pipe into command…" (`shell/`, `next`'s G7): the clip as a command's stdin. A view verb
    // like the two above — it puts `!|` in the field with this clip attached, and nothing runs
    // until ↵ on a command the user typed. Withheld while `shell.enabled` is off
    // (`shell::withholds_verb`), as the `ai.*` verbs are with Ask AI off.
    transform!(
        "shell.pipe", "Pipe into command…",
        keywords: ["shell", "command", "pipe", "stdin", "jq", "terminal", "run"],
        prefers: [],
        applies: any_text,
        run: |_| Ok(reveal("shell"))
    ),
];

/// A verb whose whole job is to open a view.
fn reveal(view: &str) -> ActionResult {
    ActionResult::Reveal {
        view: view.to_owned(),
    }
}

// ─── what is not shipped ─────────────────────────────────────────────────────

/// An action spec §9 names that this round does not implement.
///
/// `needs` is a list of permission *names* (`permission_name`'s form) rather than
/// `Permission` values, because `Permission::Fs` and `Permission::Net` carry a
/// `String` and so cannot appear in a `const`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Deferred {
    pub id: &'static str,
    pub title: &'static str,
    pub needs: &'static [&'static str],
    /// Why it is not here. Not decoration: the next person to pick this up needs
    /// to know whether it was hard, risky, or merely out of scope.
    pub why: &'static str,
}

/// The gap between spec §9's list and [`TRANSFORMS`], stated explicitly.
///
/// None of these is registered, so the panel never offers one. This table exists
/// so the omission is legible in code — and so
/// `no_deferred_action_shadows_a_shipped_one` can stop a future built-in from
/// silently claiming an id that is already promised to something else.
pub const DEFERRED: &[Deferred] = &[
    Deferred {
        id: "json.jq",
        title: "Run a jq expression",
        needs: &["shell"],
        why: "Needs `Shell` to run the user's own jq binary. Executing an \
              arbitrary program on clipboard content is the single highest-risk \
              action in the catalogue and wants the permission broker (spec §9's \
              extension host) in place first.",
    },
    Deferred {
        id: "file.open",
        title: "Open",
        needs: &["fs:<clip path>", "shell"],
        why: "Its sibling `file.reveal` has shipped (`actions::openers`) and this \
              one deliberately has not, because they are not the same risk. \
              Revealing shows a location in Finder: nothing is read and nothing \
              runs. Opening hands the file to whatever application claims it, \
              and for a `.app`, a script or an installer that is *execution* — \
              from a string that arrived on the pasteboard from another program. \
              That is the case that wants the `Fs` prompt which still does not \
              exist. The capability is present (`Bundles::open_path`); the \
              consent flow is what is missing.",
    },
    Deferred {
        id: "file.quickLook",
        title: "Quick Look",
        needs: &["fs:<clip path>"],
        why: "Needs `QLPreviewPanel`, which is native macOS code and therefore \
              belongs in `platform/macos/` — outside this stream's paths, and \
              guarded by the architecture test.",
    },
    Deferred {
        id: "file.save",
        title: "Save to file…",
        needs: &["fs:<chosen path>"],
        why: "Needs a save dialog and a write. Writing a file is the one \
              irreversible thing in this catalogue, so it wants the permission \
              prompt rather than a blanket grant. Images have it since 2026-10-26 \
              (`image.save`, `actions/save.rs`, where the dialog is the prompt); \
              text and files do not yet.",
    },
    Deferred {
        id: "web.search",
        title: "Search the web",
        needs: &["shell"],
        why: "Opening a browser is a shell action, and the search-engine URL \
              template is a setting that does not exist yet.",
    },
    Deferred {
        id: "paste.plain",
        title: "Paste as plain text",
        needs: &["clipboard.write"],
        why: "Needs `platform::Paster::paste_plain`, which exists — but wiring it \
              means an `ActionResult` the panel turns into a paste, and there is \
              no variant for 'paste this now'. A contract question, not a coding \
              one (see the report).",
    },
    Deferred {
        id: "paste.markdown",
        title: "Paste as Markdown",
        needs: &["clipboard.write"],
        why: "Needs an HTML-to-Markdown converter over the clip's `public.html` \
              flavor. The conversion is pure and testable and belongs here; \
              reading a non-primary flavor is a store concern this stream does \
              not own.",
    },
];

#[cfg(test)]
mod tests {
    use super::super::test_support::*;
    use super::super::{Grants, Registry};
    use super::*;

    /// The pure functions cannot be reached through `Action::run` without a
    /// context, so every behavioural assertion goes through the registry —
    /// which also exercises the permission and applicability checks on the way.
    fn run_on(kind: ClipKind, text: &str, id: &str) -> super::Result<ActionResult> {
        let registry = Registry::with_builtins();
        block_on(registry.run(id, &ctx(kind, text)))
    }

    fn expect_new_clip(kind: ClipKind, text: &str, id: &str) -> String {
        match run_on(kind, text, id) {
            Ok(ActionResult::NewClip { text }) => text,
            other => panic!("{id} returned {other:?} instead of a new clip"),
        }
    }

    // ── the catalogue as a whole ──────────────────────────────────────────

    #[test]
    fn the_builtin_registry_builds_without_a_duplicate_or_malformed_id() {
        // `with_builtins` panics on either, so this is the assertion that the
        // whole table is well-formed.
        let registry = Registry::with_builtins();

        assert_eq!(registry.len(), TRANSFORMS.len());
    }

    #[test]
    fn the_catalogue_is_about_the_twenty_actions_the_spec_asks_for() {
        // Spec §9: "~20 built-in actions". A number, so that quietly shipping
        // three of them and calling it done is a test failure.
        assert!(
            TRANSFORMS.len() >= 20,
            "only {} built-ins; the spec asks for ~20",
            TRANSFORMS.len()
        );
    }

    #[test]
    fn no_pure_text_action_requires_a_permission() {
        // A `fn(&str) -> String` touches nothing. Declaring `ClipboardWrite`
        // because the *panel* later writes the clipboard would train users to
        // approve prompts that buy no safety, which is how permission fatigue
        // starts.
        for action in Registry::with_builtins().all() {
            assert!(
                action.needs().is_empty(),
                "{} declares {:?} but is a pure function",
                action.id(),
                action.needs()
            );
        }
    }

    #[test]
    fn no_builtin_replaces_the_clip_it_was_run_on() {
        // The module's central decision. Asserted for every action against every
        // kind it applies to, because `ReplaceClip` destroys the only copy of the
        // original and there is no way to notice after the fact.
        let registry = Registry::with_builtins();

        for kind in ClipKind::ALL {
            let context = ctx(*kind, sample_for(*kind));
            for action in registry.candidates(&context) {
                let result = block_on(registry.run(action.id(), &context));
                assert!(
                    !matches!(result, Ok(ActionResult::ReplaceClip { .. })),
                    "{} returned ReplaceClip on a {kind:?} clip",
                    action.id()
                );
            }
        }
    }

    #[test]
    fn every_action_that_prefers_a_kind_also_applies_to_it() {
        // A preferred kind the action refuses is a ×2 boost that can never fire —
        // dead configuration that looks like a working feature.
        for transform in TRANSFORMS {
            for kind in transform.preferred {
                let clip = clip(*kind, sample_for(*kind));
                assert!(
                    (transform.applies)(&clip),
                    "{} prefers {kind:?} but does not apply to it",
                    transform.id
                );
            }
        }
    }

    #[test]
    fn ids_are_namespaced_and_titles_are_distinct() {
        // Namespaced ids let the panel group; distinct titles matter because the
        // title is the primary fuzzy-match haystack, and two identical titles
        // would be indistinguishable in the list.
        let mut titles = std::collections::HashSet::new();
        for transform in TRANSFORMS {
            let (namespace, verb) = transform
                .id
                .split_once('.')
                .unwrap_or_else(|| panic!("{} is not namespace.verb", transform.id));
            assert!(
                !namespace.is_empty() && !verb.is_empty(),
                "{}",
                transform.id
            );
            assert!(
                titles.insert(transform.title),
                "two actions share the title {:?}",
                transform.title
            );
        }
    }

    // ── applies_to ────────────────────────────────────────────────────────

    #[test]
    fn an_image_is_offered_its_own_verb_and_no_text_verb() {
        // An image has no text, so offering "SHA-256" on it would hash the empty string
        // and return a digest that looks perfectly valid. That half is unchanged.
        //
        // What changed is that the panel is no longer *empty* for an image: "we should
        // have an ACTION for the Clip type of Image, which will show the Image in
        // Fullscreen". This test used to assert emptiness, which encoded the gap as the
        // requirement — so it is now the positive claim, with the original one kept as the
        // second half.
        let registry = Registry::with_builtins();

        let candidates = registry.candidates(&ctx(ClipKind::Image, ""));
        let ids: Vec<&str> = candidates.iter().map(|a| a.id()).collect();

        assert_eq!(
            ids,
            vec!["image.fullscreen"],
            "an image gets the view verb and nothing else"
        );
    }

    #[test]
    fn no_text_action_is_offered_on_a_file_reference() {
        // A `File` clip's text is a list of paths. "Title Case" on a path is a
        // mistake waiting to happen, and the verbs that *should* be here —
        // open, reveal, Quick Look — are in DEFERRED.
        let registry = Registry::with_builtins();

        assert!(registry
            .candidates(&ctx(ClipKind::File, "/Users/me/notes.txt"))
            .is_empty());
    }

    #[test]
    fn json_actions_are_offered_only_on_json() {
        let registry = Registry::with_builtins();
        let offered = |kind: ClipKind, text: &str| -> bool {
            registry
                .candidates(&ctx(kind, text))
                .iter()
                .any(|a| a.id() == "json.pretty")
        };

        assert!(offered(ClipKind::Json, r#"{"a":1}"#));
        assert!(!offered(ClipKind::Text, r#"{"a":1}"#));
        assert!(!offered(ClipKind::Code, "fn main() {}"));
    }

    #[test]
    fn colour_actions_are_offered_only_on_a_colour() {
        let registry = Registry::with_builtins();

        let candidates = registry.candidates(&ctx(ClipKind::Color, "#1e40af"));
        let on_color: Vec<&str> = candidates
            .iter()
            .map(|a| a.id())
            .filter(|id| id.starts_with("color."))
            .collect();
        assert_eq!(on_color.len(), 3, "{on_color:?}");

        assert!(!registry
            .candidates(&ctx(ClipKind::Text, "#1e40af"))
            .iter()
            .any(|a| a.id().starts_with("color.")));
    }

    #[test]
    fn line_actions_are_hidden_on_a_single_line_clip() {
        // "Sort lines" on one line is a no-op that looks like a broken action.
        // The decision comes from `meta.lineCount`, which `capture::classify`
        // already computed — no second opinion about what a line is.
        let registry = Registry::with_builtins();
        let line_actions = |kind: ClipKind, text: &str| -> usize {
            registry
                .candidates(&ctx(kind, text))
                .iter()
                .filter(|a| a.id().starts_with("lines."))
                .count()
        };

        assert_eq!(line_actions(ClipKind::Text, "one line only"), 0);
        assert_eq!(line_actions(ClipKind::Text, "one\ntwo"), 3);
    }

    #[test]
    fn a_line_action_is_offered_when_line_count_metadata_is_missing() {
        // Failing open. Hiding a working action because a metadata field is
        // absent is much harder to diagnose than one that returns its input.
        let mut clip = clip(ClipKind::Text, "one line only");
        clip.meta = serde_json::json!({});

        assert!(multiline_text(&clip));
    }

    #[test]
    fn no_clip_kind_has_an_empty_action_panel() {
        // A kind with an empty ⌘K panel is a dead end the user cannot explain — press →,
        // see nothing, conclude the feature is broken.
        //
        // This used to allow the non-text kinds to be empty, and `Image` was the one that
        // mattered: a screenshot is the clip people most want to *look* at, and it was the
        // one clip with no verbs at all. `image.fullscreen` closes that.
        //
        // `File` used to be the remaining exception, recorded rather than hidden. It is not
        // one any more: `openers::file.reveal` ships, so **every** kind now has at least one
        // verb — which is why the `File` skip below is gone rather than merely unused.
        //
        // Note what this test can and cannot see: `Registry::with_builtins` holds only the
        // compiled-in transforms, and the openers are registered in `lib.rs` because they need
        // a platform handle. So the loop still asserts the transforms alone, and `File`'s
        // coverage is asserted where it lives, by
        // `openers::tests::each_verb_is_offered_on_exactly_the_kinds_it_is_for`.
        let registry = Registry::with_builtins();

        for kind in ClipKind::ALL {
            let candidates = registry.candidates(&ctx(*kind, sample_for(*kind)));
            if *kind == ClipKind::File {
                // Still skipped *here*, for the reason above: this registry has no openers in
                // it. Not because `File` has no verbs.
                continue;
            }
            assert!(
                !candidates.is_empty(),
                "{kind:?} offers no actions at all"
            );
        }
    }

    #[test]
    fn the_view_verbs_are_offered_on_exactly_the_kinds_they_are_for() {
        // The two verbs that open a view rather than rewriting text. Both are type-aware
        // through `applies`, and getting that wrong is how "Ask AI about this" ends up on
        // an image (no text to ask about) or "View image full size" on a URL.
        let registry = Registry::with_builtins();

        for kind in ClipKind::ALL {
            let candidates = registry.candidates(&ctx(*kind, sample_for(*kind)));
            let ids: Vec<&str> = candidates.iter().map(|a| a.id()).collect();

            assert_eq!(
                ids.contains(&"image.fullscreen"),
                *kind == ClipKind::Image,
                "{kind:?} and image.fullscreen"
            );
            assert_eq!(
                ids.contains(&"ai.ask"),
                carries_text(*kind),
                "{kind:?} and ai.ask"
            );
        }
    }

    // ── the secret guard ──────────────────────────────────────────────────

    #[test]
    fn no_transform_including_ai_ask_is_offered_on_a_hidden_clip() {
        // The guard is one line — `!is_secret(clip) &&` in `applies_to` above — and
        // until this test existed deleting it failed nothing. The sibling guard on
        // `Opener` has had `no_opener_touches_a_hidden_clip`
        // (`src-tauri/src/actions/openers.rs:368`) looping its whole registry since it
        // was written; the larger table, the one carrying `ai.ask`, had no equivalent.
        // The observable of that deletion is a token in a model prompt.
        //
        // Every kind in turn, because `applies` is type-aware: a version of this that
        // used one kind would still pass with the guard deleted, for every verb that
        // refuses that kind anyway.
        let registry = Registry::with_builtins();
        assert_eq!(
            registry.len(),
            TRANSFORMS.len(),
            "the registry is not the table, so a clean sweep of one proves nothing \
             about the other"
        );

        for kind in ClipKind::ALL {
            let text = sample_for(*kind);
            let hidden = hidden_clip(*kind, text);
            let context =
                ActionContext::for_clip(hidden.clone(), text).with_grants(Grants::everything());

            let candidates = registry.candidates(&context);
            let offered: Vec<&str> = candidates.iter().map(|a| a.id()).collect();
            assert!(
                offered.is_empty(),
                "{kind:?}: a hidden clip was offered {offered:?}"
            );

            // The table directly as well as through the registry. `candidates` also
            // filters on `ActionKind` and on grants, so a registry-only assertion could
            // come out empty for a reason that is not this guard — and the count of
            // entries walked is the table's own length, so a verb added later is
            // covered without this test changing.
            let mut walked = 0;
            for transform in TRANSFORMS {
                walked += 1;
                assert!(
                    !transform.applies_to(&hidden),
                    "{kind:?}: {} applies to a hidden clip",
                    transform.id
                );
            }
            assert_eq!(walked, TRANSFORMS.len());

            // `ai.ask` named on its own, against the table rather than through
            // `offered`: it is the entry whose failure leaves the machine, and an
            // assertion folded into `offered.is_empty()` would vanish the day somebody
            // loosened the sweep above.
            let ai_ask = TRANSFORMS
                .iter()
                .find(|t| t.id == "ai.ask")
                .expect("ai.ask is in the table");
            assert!(
                !ai_ask.applies_to(&hidden),
                "{kind:?}: ai.ask applies to a hidden clip"
            );

            // And the per-kind control for that id, so no kind contributes a vacuous
            // pass: on a kind that carries text, `any_text` says yes, so the only
            // thing that can be saying no is the guard.
            if carries_text(*kind) {
                assert!(
                    ai_ask.applies_to(&clip(*kind, text)),
                    "{kind:?}: ai.ask does not apply to an UNHIDDEN clip either, so \
                     this kind proves nothing about the guard"
                );
            }
        }
    }

    #[test]
    fn an_unhidden_clip_is_still_offered_its_verbs() {
        // The control for `no_transform_including_ai_ask_is_offered_on_a_hidden_clip`,
        // and a separate test rather than a line inside it on purpose: the cheapest way
        // to pass that test is a guard that refuses everything, the cheapest way to
        // pass this one is to have no guard, and neither shortcut passes both.
        //
        // Walked over `TRANSFORMS` rather than the registry because the claim is about
        // `applies_to`; a control routed through `candidates` would be weaker than the
        // thing it controls.
        let text = sample_for(ClipKind::Text);
        let shown = clip(ClipKind::Text, text);

        let applying: Vec<&str> = TRANSFORMS
            .iter()
            .filter(|t| t.applies_to(&shown))
            .map(|t| t.id)
            .collect();
        assert!(
            !applying.is_empty(),
            "no entry of TRANSFORMS applies to an ordinary text clip, so every \
             hidden-clip assertion in this module is vacuous"
        );
        assert!(
            applying.contains(&"ai.ask"),
            "ai.ask does not apply to an ordinary text clip; offered {applying:?}"
        );

        // Review I4: "Ask AI about this" is not offered on a clip whose secrecy is uncertain — a
        // password manager's, or one its app marked concealed — though every local verb still is.
        let mut marked = clip(ClipKind::Text, text);
        marked.meta = serde_json::json!({ "markedConcealed": true });
        let mut manager = clip(ClipKind::Text, text);
        manager.source.bundle_id = Some("com.apple.Passwords".into());
        for uncertain in [&marked, &manager] {
            let offered: Vec<&str> = TRANSFORMS.iter().filter(|t| t.applies_to(uncertain)).map(|t| t.id).collect();
            assert!(!offered.contains(&"ai.ask"), "ai.ask is offered on {:?}", uncertain.meta);
            assert_eq!(offered.len(), applying.len() - 1, "only ai.ask is withheld: {offered:?}");
        }

        // The pair, in one place, so the delta is attributable: the two clips differ by
        // exactly one `meta` key and nothing else.
        let hidden = hidden_clip(ClipKind::Text, text);
        let withheld = TRANSFORMS
            .iter()
            .filter(|t| t.applies_to(&shown) && !t.applies_to(&hidden))
            .count();
        assert_eq!(
            withheld,
            applying.len(),
            "the mark withheld {withheld} of the {} verbs the same clip is offered \
             unhidden",
            applying.len()
        );
    }

    /// [`clip`], plus the one `meta` key that marks it secret.
    ///
    /// *Inserted* into the fixture's `meta` rather than replacing it, which is the one
    /// way this differs from `openers.rs:373`'s version of the same premise. The
    /// `applies` predicates in this table read other `meta` keys —
    /// `line_actions_are_hidden_on_a_single_line_clip` reads `lineCount` — so a clip
    /// whose whole `meta` had been swapped for `{"secret": true}` would differ from the
    /// unhidden control in two ways, and a refusal could be either one's.
    ///
    /// Keyed on `clips::META_SECRET_KEY` rather than on the literal `"secret"`, so
    /// renaming the key cannot leave this quietly building a clip that is not secret
    /// and a test that passes because nothing applied.
    fn hidden_clip(kind: ClipKind, text: &str) -> Clip {
        let mut hidden = clip(kind, text);
        hidden
            .meta
            .as_object_mut()
            .expect("the clip fixture's meta is a JSON object")
            .insert(
                crate::store::clips::META_SECRET_KEY.to_owned(),
                serde_json::Value::Bool(true),
            );
        assert!(
            crate::store::clips::is_secret(&hidden),
            "the fixture is not actually secret, so nothing below means anything"
        );
        hidden
    }

    // ── behaviour, one assertion per namespace ────────────────────────────

    #[test]
    fn json_actions_reformat_without_reordering() {
        let pretty = expect_new_clip(ClipKind::Json, r#"{"b":1,"a":2}"#, "json.pretty");
        assert_eq!(pretty, "{\n  \"b\": 1,\n  \"a\": 2\n}");

        let minified = expect_new_clip(ClipKind::Json, &pretty, "json.minify");
        assert_eq!(minified, r#"{"b":1,"a":2}"#);
    }

    #[test]
    fn base64_actions_round_trip_through_the_registry() {
        let encoded = expect_new_clip(ClipKind::Text, "dibs 🐦‍⬛", "base64.encode");
        let decoded = expect_new_clip(ClipKind::Base64, &encoded, "base64.decode");

        assert_eq!(decoded, "dibs 🐦‍⬛");
    }

    #[test]
    fn base64_decode_tolerates_the_whitespace_a_copy_picks_up() {
        // Selecting a base64 blob in a terminal or a certificate reliably brings
        // a trailing newline with it, and `text.trim` should not be a
        // prerequisite for another action working.
        let decoded = expect_new_clip(ClipKind::Base64, "  ZGlicw==\n", "base64.decode");

        assert_eq!(decoded, "dibs");
    }

    #[test]
    fn url_actions_round_trip_through_the_registry() {
        let encoded = expect_new_clip(ClipKind::Text, "a b&c=d/é", "url.encode");
        assert_eq!(encoded, "a%20b%26c%3Dd%2F%C3%A9");

        let decoded = expect_new_clip(ClipKind::Text, &encoded, "url.decode");
        assert_eq!(decoded, "a b&c=d/é");
    }

    #[test]
    fn stripping_tracking_reports_when_there_was_nothing_to_strip() {
        // Spec §10: never a silent no-op. An identical `NewClip` would also add a
        // duplicate to the history for no reason.
        let clean = run_on(
            ClipKind::Url,
            "https://example.com/a?q=1",
            "url.stripTracking",
        );

        assert!(
            matches!(
                clean,
                Ok(ActionResult::Toast {
                    variant: ToastVariant::Info,
                    ..
                })
            ),
            "{clean:?}"
        );

        let dirty = expect_new_clip(
            ClipKind::Url,
            "https://example.com/a?q=1&utm_source=x",
            "url.stripTracking",
        );
        assert_eq!(dirty, "https://example.com/a?q=1");
    }

    #[test]
    fn hash_actions_hash_the_full_text_not_the_preview() {
        // The bug worth guarding: `preview_text` is truncated to 4 KB, and a
        // digest of a truncation is indistinguishable from a correct one.
        let long = "x".repeat(crate::contracts::PREVIEW_TEXT_MAX_BYTES * 3);

        let digest = expect_new_clip(ClipKind::Text, &long, "hash.sha256");

        assert_eq!(digest, text::sha256_hex(&long));
        assert_ne!(
            digest,
            text::sha256_hex(&long[..crate::contracts::PREVIEW_TEXT_MAX_BYTES])
        );
    }

    #[test]
    fn case_actions_produce_the_conventions_they_are_named_for() {
        for (id, expected) in [
            ("case.upper", "HELLO WORLD"),
            ("case.lower", "hello world"),
            ("case.title", "Hello World"),
            ("case.snake", "hello_world"),
            ("case.kebab", "hello-world"),
            ("case.camel", "helloWorld"),
        ] {
            assert_eq!(
                expect_new_clip(ClipKind::Text, "hello World", id),
                expected,
                "{id}"
            );
        }
    }

    #[test]
    fn text_stats_reports_rather_than_producing_a_clip() {
        // A count is something to read, not something to paste. `NewClip` would
        // put the sentence "2 lines · …" into the clipboard history.
        let result = run_on(ClipKind::Text, "one two\nthree", "text.stats");

        let Ok(ActionResult::Toast { message, variant }) = result else {
            panic!("expected a toast, got {result:?}");
        };
        assert_eq!(variant, ToastVariant::Info);
        assert!(message.contains("2 lines"), "{message}");
        assert!(message.contains("3 words"), "{message}");
    }

    #[test]
    fn line_actions_do_what_they_say() {
        assert_eq!(
            expect_new_clip(ClipKind::Text, "b\na\nb", "lines.sort"),
            "a\nb\nb"
        );
        assert_eq!(
            expect_new_clip(ClipKind::Text, "a\nb\nc", "lines.reverse"),
            "c\nb\na"
        );
        assert_eq!(
            expect_new_clip(ClipKind::Text, "b\na\nb", "lines.dedupe"),
            "b\na"
        );
    }

    #[test]
    fn colour_actions_convert_between_all_three_notations() {
        for (id, expected) in [
            ("color.toHex", "#1e40af"),
            ("color.toRgb", "rgb(30, 64, 175)"),
            ("color.toHsl", "hsl(226, 71%, 40%)"),
        ] {
            assert_eq!(
                expect_new_clip(ClipKind::Color, "rgb(30, 64, 175)", id),
                expected,
                "{id}"
            );
            // …and from a different starting notation, to the same answer.
            assert_eq!(
                expect_new_clip(ClipKind::Color, "#1E40AF", id),
                expected,
                "{id} from hex"
            );
        }
    }

    // ── robustness ────────────────────────────────────────────────────────

    #[test]
    fn every_action_survives_an_empty_clip() {
        // Reachable: a clip whose every enabled flavor read back empty is
        // `ClipKind::Text` with `""` (see `classify`'s
        // `an_empty_clip_with_no_flavors_is_text`).
        let registry = Registry::with_builtins();
        let context = ctx(ClipKind::Text, "");

        for action in registry.candidates(&context) {
            let result = block_on(registry.run(action.id(), &context));
            // Either answer is fine; a panic or a hang is not.
            assert!(
                result.is_ok() || matches!(result, Err(super::super::ActionError::Input(_))),
                "{} produced {result:?} on an empty clip",
                action.id()
            );
        }
    }

    #[test]
    fn every_action_survives_hostile_and_unusual_input() {
        // Any application can put anything on the pasteboard, so every action has
        // to be total over arbitrary UTF-8. The failures worth catching here are
        // panics from slicing (multi-byte characters), from arithmetic (very long
        // input), and from indexing (lone surrogates' escaped forms, NUL bytes).
        let registry = Registry::with_builtins();

        let very_long = "x".repeat(100_000);
        let many_lines = "line\n".repeat(20_000);
        let inputs: [&str; 16] = [
            "",
            " ",
            "\n",
            "\r\n\r\n",
            "\u{0}",
            "🐦‍⬛🐦‍⬛🐦‍⬛",
            "日本語のテキストです",
            "a\u{0}b\u{7f}c\u{feff}d",
            "\u{202e}reversed",
            "{\"unterminated",
            "%%%%",
            "=====",
            "#",
            "////",
            &very_long,
            &many_lines,
        ];

        for kind in ClipKind::ALL {
            for input in &inputs {
                let context = ctx(*kind, input);
                for action in registry.candidates(&context) {
                    // The assertion is that this returns at all. A `Result` of
                    // either shape is a correct outcome; a panic is not.
                    let _ = block_on(registry.run(action.id(), &context));
                }
            }
        }
    }

    #[test]
    fn an_action_run_on_input_it_cannot_handle_reports_why() {
        // Spec §10 again: the error has to be explicable. These are all reachable
        // from the CLI, which can name any id against any clip.
        for (kind, text, id, expected) in [
            (
                ClipKind::Json,
                "{not json}",
                "json.pretty",
                "not valid JSON",
            ),
            (ClipKind::Base64, "!!!!", "base64.decode", "base64 alphabet"),
            (ClipKind::Color, "octarine", "color.toHex", "not a colour"),
        ] {
            let err = run_on(kind, text, id).expect_err("should not have succeeded");
            assert!(
                err.to_string().contains(expected),
                "{id}: expected {expected:?} in {err}"
            );
        }
    }

    #[test]
    fn a_transform_never_receives_the_clips_preview_text() {
        // The `ActionContext` invariant, asserted through a real action: the
        // fixture's preview is truncated at 64 characters, and the digest must be
        // of the whole string.
        let text = "y".repeat(500);
        let context = ctx(ClipKind::Text, &text);
        assert!(context.clip().unwrap().preview_text.len() < text.len());

        let registry = Registry::with_builtins();
        let result = block_on(registry.run("hash.sha256", &context));

        assert_eq!(
            result.unwrap(),
            ActionResult::NewClip {
                text: text::sha256_hex(&text)
            }
        );
    }

    #[test]
    fn a_builtin_runs_without_any_permission_granted() {
        // The other half of `no_pure_text_action_requires_a_permission`: a pure
        // transform must work with `Grants::none()`, or the panel would need a
        // blanket grant to do anything at all.
        let registry = Registry::with_builtins();
        let context = super::ActionContext::for_clip(clip(ClipKind::Text, "hello"), "hello")
            .with_grants(Grants::none());

        assert_eq!(
            block_on(registry.run("case.upper", &context)).unwrap(),
            ActionResult::NewClip {
                text: "HELLO".into()
            }
        );
    }

    // ── catalogue-wide edge properties ───────────────────────────────────

    #[test]
    fn every_shipped_transform_does_what_its_label_promises() {
        // One observable per table row. A namespace-level smoke test can stay green when a
        // newly added row is wired to the wrong function, which is exactly how a control that
        // silently does nothing reaches the panel.
        let cases: &[(&str, ClipKind, &str, ActionResult)] = &[
            ("json.pretty", ClipKind::Json, r#"{"a":1}"#, ActionResult::NewClip { text: "{\n  \"a\": 1\n}".into() }),
            ("json.minify", ClipKind::Json, "{\n  \"a\": 1\n}", ActionResult::NewClip { text: r#"{"a":1}"#.into() }),
            ("base64.encode", ClipKind::Text, "Dibs", ActionResult::NewClip { text: "RGlicw==".into() }),
            ("base64.decode", ClipKind::Base64, "RGlicw==", ActionResult::NewClip { text: "Dibs".into() }),
            ("url.encode", ClipKind::Text, "a b", ActionResult::NewClip { text: "a%20b".into() }),
            ("url.decode", ClipKind::Text, "a%20b", ActionResult::NewClip { text: "a b".into() }),
            ("url.stripTracking", ClipKind::Url, "https://example.com/?utm_source=x&a=1", ActionResult::NewClip { text: "https://example.com/?a=1".into() }),
            ("hash.sha256", ClipKind::Text, "abc", ActionResult::NewClip { text: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad".into() }),
            ("hash.sha512", ClipKind::Text, "abc", ActionResult::NewClip { text: concat!("ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a", "2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f").into() }),
            ("case.upper", ClipKind::Text, "Straße", ActionResult::NewClip { text: "STRASSE".into() }),
            ("case.lower", ClipKind::Text, "DIBS", ActionResult::NewClip { text: "dibs".into() }),
            ("case.title", ClipKind::Text, "hELLO wORLD", ActionResult::NewClip { text: "Hello World".into() }),
            ("case.snake", ClipKind::Code, "helloWorld", ActionResult::NewClip { text: "hello_world".into() }),
            ("case.kebab", ClipKind::Code, "helloWorld", ActionResult::NewClip { text: "hello-world".into() }),
            ("case.camel", ClipKind::Code, "hello_world", ActionResult::NewClip { text: "helloWorld".into() }),
            ("text.trim", ClipKind::Text, "  Dibs \n", ActionResult::NewClip { text: "Dibs".into() }),
            ("text.stats", ClipKind::Text, "one two\nthree", ActionResult::Toast { message: "2 lines · 3 words · 13 characters · 13 bytes".into(), variant: ToastVariant::Info }),
            ("lines.sort", ClipKind::Text, "b\na", ActionResult::NewClip { text: "a\nb".into() }),
            ("lines.reverse", ClipKind::Text, "a\nb", ActionResult::NewClip { text: "b\na".into() }),
            ("lines.dedupe", ClipKind::Text, "a\nb\na", ActionResult::NewClip { text: "a\nb".into() }),
            ("color.toHex", ClipKind::Color, "rgb(30, 64, 175)", ActionResult::NewClip { text: "#1e40af".into() }),
            ("color.toRgb", ClipKind::Color, "#1e40af", ActionResult::NewClip { text: "rgb(30, 64, 175)".into() }),
            ("color.toHsl", ClipKind::Color, "#1e40af", ActionResult::NewClip { text: "hsl(226, 71%, 40%)".into() }),
            ("image.fullscreen", ClipKind::Image, "", reveal("image")),
            ("ai.ask", ClipKind::Text, "explain this", reveal("ask")),
            ("shell.pipe", ClipKind::Text, "stdin", reveal("shell")),
        ];

        assert_eq!(cases.len(), TRANSFORMS.len(), "a shipped transform has no behavioural case");
        for (id, kind, input, expected) in cases {
            let actual = run_on(*kind, input, id)
                .unwrap_or_else(|error| panic!("{id} failed instead of doing what its label says: {error}"));
            assert_eq!(&actual, expected, "{id}");
        }
    }

    #[test]
    fn every_transform_survives_unicode_line_endings_and_large_input() {
        // The table is the coverage list. Each edge is one that changes Rust's byte/character
        // arithmetic or a line transform's shape: canonical equivalents, RTL, a joined emoji,
        // CRLF, NUL, and input well beyond preview_text. Invalid byte payloads are covered at
        // the byte-level codec seam, where arbitrary bytes exist; ActionContext is UTF-8.
        let huge = "אבג cafe\u{301} 👩‍👩‍👧‍👦\r\n".repeat(8_192);
        let inputs = [
            "",
            "café",
            "cafe\u{301}",
            "مرحبا بالعالم\u{202e}",
            "👩‍👩‍👧‍👦 🏳️‍🌈",
            "a\r\nb\r\n",
            "a\u{0}b",
            huge.as_str(),
        ];

        for transform in TRANSFORMS {
            for input in inputs {
                let result = (transform.transform)(input);
                assert!(
                    result.is_ok() || matches!(result, Err(super::super::ActionError::Input(_))),
                    "{} produced a non-input failure for {:?}",
                    transform.id,
                    input.chars().take(24).collect::<String>()
                );
            }
        }
    }

    #[test]
    fn transforms_that_claim_stability_are_idempotent_and_pairs_round_trip() {
        let corpus = [
            "",
            "Dibs",
            "café cafe\u{301}",
            "مرحبا",
            "👩‍👩‍👧‍👦",
            "a\r\nb\r\n",
            " a  b ",
        ];

        for input in corpus {
            assert_eq!(text::trim(&text::trim(input)), text::trim(input), "trim {input:?}");
            assert_eq!(text::upper_case(&text::upper_case(input)), text::upper_case(input), "upper {input:?}");
            assert_eq!(text::lower_case(&text::lower_case(input)), text::lower_case(input), "lower {input:?}");
            assert_eq!(text::snake_case(&text::snake_case(input)), text::snake_case(input), "snake {input:?}");
            assert_eq!(text::kebab_case(&text::kebab_case(input)), text::kebab_case(input), "kebab {input:?}");
            assert_eq!(text::camel_case(&text::camel_case(input)), text::camel_case(input), "camel {input:?}");
            assert_eq!(text::sort_lines(&text::sort_lines(input)), text::sort_lines(input), "sort {input:?}");
            assert_eq!(text::dedupe_lines(&text::dedupe_lines(input)), text::dedupe_lines(input), "dedupe {input:?}");
            assert_eq!(text::reverse_lines(&text::reverse_lines(input)), input, "reverse {input:?}");
            assert_eq!(codec::decode_base64(&codec::encode_base64(input)).unwrap(), input, "base64 {input:?}");
            assert_eq!(codec::decode_percent(&codec::encode_percent(input)).unwrap(), input, "percent {input:?}");
        }
    }

    // ── the deferred table ────────────────────────────────────────────────

    #[test]
    fn no_deferred_action_shadows_a_shipped_one() {
        // A future built-in must not quietly claim an id that is already promised
        // to something else, because the id is the frecency key and the two would
        // pool their usage.
        for deferred in DEFERRED {
            assert!(
                !TRANSFORMS.iter().any(|t| t.id == deferred.id),
                "{} is both shipped and deferred",
                deferred.id
            );
        }
    }

    #[test]
    fn every_deferred_action_names_a_capability_and_a_reason() {
        // The table's whole purpose is to record *why*. An entry with an empty
        // reason is a TODO pretending to be documentation.
        for deferred in DEFERRED {
            assert!(
                !deferred.needs.is_empty(),
                "{} is deferred but needs nothing — then why is it deferred?",
                deferred.id
            );
            assert!(
                deferred.why.len() > 40,
                "{}'s reason is too short to be a reason",
                deferred.id
            );
            assert!(
                deferred.id.contains('.'),
                "{} is not namespace.verb",
                deferred.id
            );
        }
    }

    #[test]
    fn the_deferred_table_covers_every_action_the_spec_names() {
        // Spec §9's list, minus what ships, must equal what is deferred. This is
        // the assertion that stops an action being dropped on the floor between a
        // spec and a handover note.
        // `obsidian.*` ships as its own family (`actions::obsidian`), which holds the vault.
        let accounted: Vec<&str> = TRANSFORMS
            .iter()
            .map(|t| t.id)
            .chain(DEFERRED.iter().map(|d| d.id))
            .chain(super::super::obsidian::ids())
            .collect();

        for (spec_phrase, id) in [
            ("JSON pretty", "json.pretty"),
            ("minify", "json.minify"),
            ("base64", "base64.encode"),
            ("URL encode", "url.encode"),
            ("URL decode", "url.decode"),
            ("hashes", "hash.sha256"),
            ("case", "case.upper"),
            ("trim", "text.trim"),
            ("sort", "lines.sort"),
            ("dedupe lines", "lines.dedupe"),
            ("colour conversion", "color.toHex"),
            ("jq", "json.jq"),
            ("open", "file.open"),
            ("QuickLook", "file.quickLook"),
            ("save to file", "file.save"),
            ("append to Obsidian", "obsidian.append"),
            ("search web", "web.search"),
            ("paste-as-plain", "paste.plain"),
            ("paste-as-markdown", "paste.markdown"),
        ] {
            assert!(
                accounted.contains(&id),
                "spec §9's {spec_phrase:?} has no id {id} in either table"
            );
        }
    }

    /// A realistic clip body for each kind, so the sweeps above run actions
    /// against input they would actually see rather than against `"x"`.
    fn sample_for(kind: ClipKind) -> &'static str {
        match kind {
            ClipKind::Text => "some ordinary words\nover two lines",
            ClipKind::Url => "https://example.com/a?utm_source=x&q=1",
            ClipKind::Json => r#"{"b":1,"a":[2,3]}"#,
            ClipKind::Code => "fn main() {\n    println!(\"hi\");\n}",
            ClipKind::Color => "#1e40af",
            ClipKind::Email => "someone@example.com",
            ClipKind::Image => "",
            ClipKind::File => "/Users/me/notes.txt",
            ClipKind::Rtf => "Formatted text",
            ClipKind::Html => "Marked-up text",
            ClipKind::GitSha => "74a2713bdb1c9a5a4b1e2f3c4d5e6f708192a3b4",
            ClipKind::Base64 => "TWFncGllIGNsaXBib2FyZCBtYW5hZ2Vy",
            ClipKind::Number => "-1234.56",
        }
    }
}
