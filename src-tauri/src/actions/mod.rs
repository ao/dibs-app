//! The action registry — spec §9, and the reason the project exists (§15.2).
//!
//! Maccy carries a label named `shortcuts` — "Can be implemented with
//! Shortucts" [sic] — that it uses to close requests for verbs: trim
//! whitespace, rewrite text on paste, diff two clips. Users keep asking for
//! verbs and keep being told to go build them in another app. This module is the
//! answer: one `Action` shape that built-ins, and later extensions and AI
//! commands, all satisfy.
//!
//! ## What is in here, and why it is split this way
//!
//! | File | Holds |
//! |---|---|
//! | `mod.rs` | The [`Action`] trait, [`ActionContext`], [`Grants`], the error taxonomy, the [`Registry`], and the [`ActionSource`] seam. |
//! | `codec.rs` · `json_fmt.rs` · `text.rs` · `color.rs` · `urls.rs` | **Pure functions over a `&str`.** No I/O, no clock, no state. This is where nearly all the value is, and it is 100% unit-testable. |
//! | `builtin.rs` | Thin [`Action`] impls over those functions, plus [`builtin::DEFERRED`] — the actions from spec §9 that are named but deliberately not shipped. |
//! | `ranking.rs` | `fuzzy × typeAffinity × frecency` (spec §9). |
//! | `frecency.rs` | The persistence seam ranking needs, with an in-memory fake. |
//! | `apps.rs` | The application launcher: filesystem discovery, and one [`Action`] per installed app. **Not** in the [`Registry`] — see [`ActionSource`]. |
//! | `ranking_fixture.rs` | The synthetic catalogue and the one seeded generator ranking is *tested* with. Not `#[cfg(test)]`, and its module docs say why. |
//!
//! The split is deliberate: the transform modules are where bugs are both likely
//! and silent (a base64 decoder that mangles one byte in a thousand), so they
//! are separated from the trait plumbing and tested as pure functions rather
//! than through an `async` action wrapper.
//!
//! ## Four structural decisions
//!
//! 1. **`appliesTo` is the whole of "smart type detection"** (spec §5.2). There
//!    is no second type-detection mechanism in this module. `capture::classify`
//!    already decided what a clip is and wrote its `meta`; an action's job is
//!    only to say whether it applies to that.
//! 2. **A transform never destroys the original.** Every built-in returns
//!    [`ActionResult::NewClip`], not `ReplaceClip` — see
//!    [`builtin`]'s module docs for why, and
//!    `no_builtin_replaces_the_clip_it_was_run_on` for the assertion.
//! 3. **One palette, not three modes.** [`ActionContext`] is a bag of nouns and
//!    [`ActionContext::supports`] answers which `ActionKind`s it can satisfy —
//!    plural. [`Registry::candidates`] returns the *union*, so a selected clip
//!    does not hide the global verbs and typing a question does not hide the
//!    clip's verbs. Spec §5.2 calls `kind: 'query'` "the generalization that
//!    makes 'Ask AI' just another action rather than a special case"; disjoint
//!    contexts would have put the special case straight back.
//! 4. **Ranking happens in Rust, and the panel receives an ordered list.**
//!    `applies_to` is arbitrary Rust — one built-in reads `meta.lineCount`, and an
//!    extension's predicate will run in a worker — so it cannot cross the IPC
//!    boundary. Any front-end re-implementation is therefore strictly weaker than
//!    this one. [`ranking::rank`] returns the order; the UI recomputes only the
//!    fuzzy *spans* it needs for highlighting, from
//!    [`ranking::RankedAction::reason`].
//! 5. **The [`Registry`] holds only actions that exist at compile time.**
//!    Everything discovered at runtime — installed applications now, extensions
//!    later — arrives through [`ActionSource`] instead. The dividing line is
//!    *membership*: a registered action is offered whenever the context supports
//!    its kind, whereas a source decides per query. See [`ActionSource`] for the
//!    three properties of the `Registry` that make that distinction structural
//!    rather than stylistic.

pub mod appicon;
pub mod appverbs;
pub mod apps;
pub mod builtin;
pub mod calc;
pub mod codec;
pub mod color;
pub mod fileverbs;
pub mod frecency;
pub mod json_fmt;
pub mod obsidian;
pub mod openers;
pub mod ranking;
pub mod ranking_fixture;
pub mod save;
pub mod structure;
pub mod system;
pub mod text;
pub mod urls;

use crate::contracts::{ActionKind, ActionResult, Clip, ClipKind, Permission, ToastVariant};
use async_trait::async_trait;
use std::collections::HashSet;
use std::fmt;
use std::sync::Arc;

/// Whether a clip of this kind has text worth transforming.
///
/// `Image` and `File` are excluded. An image has no text at all, and a `File`
/// clip's text is a list of paths — "uppercase this" on a path is a mistake
/// waiting to happen, not a feature. Everything else (`Number`, `GitSha`,
/// `Email`, `Rtf`, `Html`, …) is text a user may reasonably want to hash,
/// encode, or re-case.
///
/// A function rather than an inline `matches!` at ~20 call sites so that adding
/// a `ClipKind` needs one edit, and so `every_text_action_agrees_on_what_text_is`
/// has something to assert against.
pub fn carries_text(kind: ClipKind) -> bool {
    !matches!(kind, ClipKind::Image | ClipKind::File)
}

// ─── Permissions ─────────────────────────────────────────────────────────────

/// The capabilities the caller has granted for this invocation.
///
/// Exists now, before the extension host does, because the [`Registry`] is the
/// single choke point every action passes through — built-in, extension, or AI.
/// Putting the check anywhere else later would mean auditing N call sites
/// instead of one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Grants {
    granted: Vec<Permission>,
    /// Set only by [`Grants::everything`]. Separate from `granted` because
    /// `Net` and `Fs` carry unbounded scopes and so cannot be enumerated.
    unrestricted: bool,
}

impl Grants {
    /// Nothing granted. The correct default for anything untrusted, and what
    /// [`Default`] produces.
    pub fn none() -> Self {
        Self::default()
    }

    /// Everything granted.
    ///
    /// For the core's own built-ins and for tests. Named `everything` rather
    /// than `all` so it reads as a decision at the call site: an audit grepping
    /// for over-broad grants has one word to look for.
    pub fn everything() -> Self {
        Self {
            granted: Vec::new(),
            unrestricted: true,
        }
    }

    pub fn grant(mut self, permission: Permission) -> Self {
        self.granted.push(permission);
        self
    }

    /// Whether `wanted` is covered.
    ///
    /// Scoped permissions are compared by containment, not equality:
    ///
    /// * `Fs("/Users/me")` covers `Fs("/Users/me/notes.md")` — a granted
    ///   directory covers what is under it. It does **not** cover
    ///   `Fs("/Users/mel")`: prefix matching without a separator check is the
    ///   classic path-escape bug, so the boundary is asserted by a test.
    /// * `Net("api.example.com")` covers only that host, case-insensitively.
    ///   Hosts are not hierarchical in the direction that would matter here —
    ///   granting `example.com` must not grant `evil.example.com`.
    pub fn allows(&self, wanted: &Permission) -> bool {
        if self.unrestricted {
            return true;
        }
        self.granted.iter().any(|held| match (held, wanted) {
            (Permission::Fs(root), Permission::Fs(path)) => is_within(root, path),
            (Permission::Net(held_host), Permission::Net(host)) => {
                held_host.eq_ignore_ascii_case(host)
            }
            _ => held == wanted,
        })
    }

    /// The first permission in `needs` that is not granted, or `None` when all
    /// are. Returns the missing one rather than a bool so the prompt can name
    /// what it is asking for.
    pub fn first_missing<'a>(&self, needs: &'a [Permission]) -> Option<&'a Permission> {
        needs.iter().find(|n| !self.allows(n))
    }
}

/// Whether `path` is `root` or lives under it.
///
/// The separator check is the point: a plain `starts_with` would let a grant on
/// `/Users/me` cover `/Users/mel`, which is a different user's home directory.
fn is_within(root: &str, path: &str) -> bool {
    let root = root.trim_end_matches('/');
    if root.is_empty() {
        // A grant on "/" covers everything, which is what the user asked for.
        return true;
    }
    path == root
        || path
            .strip_prefix(root)
            .is_some_and(|rest| rest.starts_with('/'))
}

// ─── Errors ──────────────────────────────────────────────────────────────────

/// Why running an action failed.
///
/// Data rather than a string so the panel can react differently: a
/// `PermissionDenied` needs a prompt, an `Input` needs the text explained, a
/// `NotFound` is a bug in the caller.
///
/// **No variant carries clip content.** `Input` is the one that is tempting —
/// "invalid base64: hunter2" is a very natural error message and it would put a
/// password in a log line. Every constructor in this module describes *where*
/// and *what class* of problem, never the offending text, and
/// `an_input_error_never_echoes_the_text_it_rejected` asserts it.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ActionError {
    #[error("no action with id '{id}'")]
    NotFound { id: String },

    /// The action exists and `applies_to` said no for this clip's kind.
    /// Distinguished from `NotFound` because it means the UI offered something it
    /// should have filtered out.
    #[error("action '{id}' does not apply to a {kind} clip")]
    NotApplicable { id: String, kind: &'static str },

    /// The action needs a noun this context does not have: a `Query` action with
    /// nothing typed, or a `Clip` action with nothing selected.
    ///
    /// Separate from [`ActionError::NotApplicable`] because the remedy is
    /// different — "type something" rather than "this is the wrong kind of clip"
    /// — and because a single palette now offers all three `ActionKind`s at once
    /// (see [`ActionContext::supports`]), so this is a state a user can reach
    /// rather than only a caller bug.
    #[error("action '{id}' needs {needs}, and this context has none")]
    MissingNoun { id: String, needs: &'static str },

    #[error("action '{id}' needs a permission that has not been granted: {needed}")]
    PermissionDenied { id: String, needed: String },

    /// The input was not what the action needs — not valid JSON, not valid
    /// base64, not a colour. The message describes the shape of the problem and
    /// never quotes the input.
    #[error("{0}")]
    Input(String),

    /// Anything else. Reserved for the actions that do I/O; no pure transform
    /// produces this.
    #[error("{0}")]
    Failed(String),
}

impl ActionError {
    /// The error as something the panel can always render (spec §10: never a
    /// silent no-op).
    pub fn to_toast(&self) -> ActionResult {
        ActionResult::Toast {
            message: self.to_string(),
            variant: ToastVariant::Error,
        }
    }
}

pub type Result<T> = std::result::Result<T, ActionError>;

// ─── The context an action runs in ───────────────────────────────────────────

/// What an action is given when it runs.
///
/// Three things are worth knowing about this type:
///
/// 1. **`text` is the clip's *full* text, not `clip.preview_text`.**
///    `preview_text` is truncated to 4 KB (`contracts::PREVIEW_TEXT_MAX_BYTES`)
///    so the list stays fast. An action that hashed the preview would return a
///    digest of a truncation — correct-looking and wrong. The caller reads the
///    real flavor and passes it here, which is why this is a separate field
///    rather than something derived from `clip`.
/// 2. **Its `Debug` redacts the content.** A clip is arbitrary user data —
///    including whatever got past the privacy gate — and `tracing::debug!("{ctx:?}")`
///    is a one-line change away at all times. Same reasoning as
///    `ai::provider::ApiKey`.
/// 3. **Fields are private.** So the redacting `Debug` cannot be sidestepped by
///    a struct-literal copy.
/// 4. **A clip and a query can both be present.** The ⌘K palette is one list, not
///    three disjoint modes: with a clip selected you can still type a question and
///    invoke a `Query` action on it. So this is not a tagged union of three
///    contexts — it is a bag of nouns, and [`ActionContext::supports`] answers
///    which `ActionKind`s the bag can satisfy.
#[derive(Clone)]
pub struct ActionContext {
    clip: Option<Clip>,
    text: String,
    query: String,
    app: Option<AppNoun>,
    file: Option<FileNoun>,
    grants: Grants,
}

/// An application, as a verb's object.
///
/// A narrowed copy of `apps::DiscoveredApp` rather than the type itself, and the
/// narrowing is the point: an app verb may act on the bundle the launcher found and on
/// nothing else. `DiscoveredApp` carries the fuzzy-match `alias`, which is search
/// machinery no verb has any business reading, and this type carries the three things a
/// verb needs — what to call it, where it is, and the id to record a use against.
///
/// **`path` is not sanitised here and does not need to be.** It is not user input: it
/// comes from `AppCatalog`'s own scan of the configured search paths, and the only way
/// a caller can name one is by handing `run_action` an id the catalogue already knows.
/// A verb therefore cannot be pointed at `/System` by anything the webview says — which
/// is why the resolution happens in `ipc::commands::action_context` against the
/// catalogue, and never from a path sent over the wire.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppNoun {
    /// `app.<slug>` — the same id the launcher row carries and the frecency key.
    pub id: String,
    /// What Finder shows: the bundle's filename without `.app`.
    pub name: String,
    /// The bundle directory itself, e.g. `/Applications/Safari.app`.
    pub path: std::path::PathBuf,
}

/// A file or folder, as a verb's object (`ActionKind::File`).
///
/// **This is the one noun whose identity arrives from the webview as a path**, and that is
/// the whole reason it is built only by [`FileNoun::from_wire`]. An application is named by an
/// id the catalogue resolves (`AppNoun`); a clip by an id the store resolves. A file row is a
/// path the field completed or Spotlight found, and there is no catalogue of every file to
/// look it up in — so instead of resolving the name, the boundary checks it, once, here, for
/// every file verb that will ever exist.
///
/// No file verb is registered yet. The noun lands first so that the verbs (stream F) are
/// ordinary registry entries, the way `appverbs` are for `AppNoun`.
///
/// **Its folder's ancestors are nouns.** `~/Library` passes [`FileNoun::from_wire`], and so
/// does `~`: they are not *inside* Dibs's folders, they contain them. A verb that acts on a
/// folder's contents — trash it, attach it to a question, zip it — must therefore not descend
/// into Dibs's folders on its own, and that is the verb's check to make, not this one's.
#[derive(Clone, PartialEq, Eq)]
pub struct FileNoun {
    /// The path as the row showed it: absolute, with no `..` in it, and checked to name
    /// something that exists outside Dibs's own folders. Not canonicalised: a symlink the
    /// user picked is the thing they picked, and Finder reveals the link, not its target.
    pub path: std::path::PathBuf,
    /// Whether it is a folder — following a symlink, as Finder does.
    pub is_dir: bool,
}

impl fmt::Debug for FileNoun {
    /// Hand-written, for `ActionContext`'s reason: a path names a home directory, and a file
    /// name can name a client or a diagnosis, so a `{noun:?}` in a log line prints its length.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FileNoun")
            .field("path_bytes", &self.path.as_os_str().len())
            .field("is_dir", &self.is_dir)
            .finish()
    }
}

/// Why a path from the webview is not a file noun. The message is the user's, so it names
/// the problem and never the path: a path can spell a home directory or a client's name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum FileRefusal {
    #[error("That is not a full path to a file.")]
    NotAbsolute,
    /// `..` is refused outright rather than resolved. A path that climbs is never what a
    /// file row holds — `files.rs` builds them from `read_dir` and `mdfind`, which do not
    /// emit one — so a `..` here is a hand-made path, and resolving it is how a check on
    /// "where is this" is talked into the wrong answer.
    #[error("A path that climbs with `..` is not accepted.")]
    Climbs,
    #[error("That file is not there any more.")]
    Missing,
    /// Dibs's history, settings, blobs, indexes and logs. A verb that could be pointed at
    /// `dibs.db` could trash the history, attach it to a question for a cloud model, or
    /// paste a secret clip's blob — so none may be.
    #[error("That is one of Dibs's own files, and its verbs do not act on those.")]
    DibsOwn,
}

impl FileNoun {
    /// Check a path the webview named, and make it a noun.
    ///
    /// In this order, each refusal its own [`FileRefusal`]:
    ///
    /// 1. **Absolute.** A relative path means "relative to the process's directory", which
    ///    is nothing the user chose.
    /// 2. **No `..`** — see [`FileRefusal::Climbs`].
    /// 3. **Not under one of `own_folders` by name** (Dibs's data and cache folders,
    ///    `ipc::commands::dibs_own_folders`), before the disk is touched — so a path into
    ///    Dibs's folder is refused without so much as a `stat` inside it.
    /// 4. **It exists**, symlinks followed: `canonicalize` answers that and where it really
    ///    is in one call. A dangling symlink is refused, because its target could be created
    ///    anywhere after this check.
    /// 5. **Not under one of `own_folders` in fact**: every folder the real path passes
    ///    through, by device and inode, against each folder's own. This is what catches a
    ///    symlink into the folder, a symlinked parent, and a different spelling of the same
    ///    folder on a case-insensitive disk
    ///    (`~/Library/Application Support/COM.ATAIVA.DIBS/dibs.db` on APFS) — none of which
    ///    step 3's comparison of names can see.
    ///
    /// What it cannot see, stated rather than discovered: a **hard link** to one of Dibs's
    /// files placed elsewhere names the same inode from an innocent folder. Making one needs
    /// write access to both places and an intent no file row expresses; and a check after
    /// this returns can be raced by whoever can rename folders under the user, which is the
    /// user. Neither is a path the webview can take on its own.
    pub fn from_wire(
        path: &str,
        own_folders: &[std::path::PathBuf],
    ) -> std::result::Result<FileNoun, FileRefusal> {
        use std::os::unix::fs::MetadataExt;
        use std::path::{Component, Path};

        let given = Path::new(path);
        if !given.is_absolute() {
            return Err(FileRefusal::NotAbsolute);
        }
        if given.components().any(|c| matches!(c, Component::ParentDir)) {
            return Err(FileRefusal::Climbs);
        }
        // `Path::starts_with` compares whole components, so `…/com.ataiva.dibster` is
        // not inside `…/com.ataiva.dibs` — the prefix bug `is_within` above exists to avoid.
        if own_folders.iter().any(|own| given.starts_with(own)) {
            return Err(FileRefusal::DibsOwn);
        }
        let real = std::fs::canonicalize(given).map_err(|_| FileRefusal::Missing)?;

        // A folder that does not exist yet holds nothing to protect, so it refuses nothing.
        let owned: Vec<(u64, u64)> = own_folders
            .iter()
            .filter_map(|own| std::fs::metadata(own).ok())
            .map(|meta| (meta.dev(), meta.ino()))
            .collect();
        let inside = real.ancestors().any(|folder| {
            std::fs::metadata(folder).is_ok_and(|meta| owned.contains(&(meta.dev(), meta.ino())))
        });
        if inside {
            return Err(FileRefusal::DibsOwn);
        }

        Ok(FileNoun {
            path: given.to_path_buf(),
            is_dir: real.is_dir(),
        })
    }
}

impl ActionContext {
    /// A context for an action operating on a selected clip.
    ///
    /// `text` is the full plain-text flavor. Pass `""` for a clip that has no
    /// text (an image); `applies_to` will have kept the text actions away from
    /// it, and an action that runs anyway gets an honest empty string rather
    /// than a truncated preview.
    pub fn for_clip(clip: Clip, text: impl Into<String>) -> Self {
        Self {
            clip: Some(clip),
            text: text.into(),
            query: String::new(),
            app: None,
            file: None,
            grants: Grants::none(),
        }
    }

    /// A context for an action operating on the typed search string.
    ///
    /// This is what makes "Ask AI" an ordinary action rather than a special case
    /// (spec §5.2): the query itself is the noun.
    pub fn for_query(query: impl Into<String>) -> Self {
        Self {
            clip: None,
            text: String::new(),
            query: query.into(),
            app: None,
            file: None,
            grants: Grants::none(),
        }
    }

    /// A context for an action operating on an application.
    ///
    /// The launcher's own rows are not built through here: launching Safari is an action
    /// the [`apps::AppCatalog`] source produced, and it reads its path from itself. This
    /// is for the *verbs about* an application — reveal it, size it, trash it — which are
    /// ordinary registry entries and therefore need the noun handed to them.
    pub fn for_app(app: AppNoun) -> Self {
        Self {
            clip: None,
            text: String::new(),
            query: String::new(),
            app: Some(app),
            file: None,
            grants: Grants::none(),
        }
    }

    /// A context for an action operating on a file or folder.
    ///
    /// The noun is a [`FileNoun`], which only [`FileNoun::from_wire`] makes — so a context
    /// built here carries a path that has already been checked.
    pub fn for_file(file: FileNoun) -> Self {
        Self {
            clip: None,
            text: String::new(),
            query: String::new(),
            app: None,
            file: Some(file),
            grants: Grants::none(),
        }
    }

    /// Attach the typed text to a context that already has a clip.
    ///
    /// This is the ⌘K palette's normal state: a clip is the noun for `case.upper`
    /// *and* the same keystrokes are the noun for `ai.ask`. Without this, asking a
    /// question about typed text would mean deselecting the clip first — which is
    /// exactly the "special case" spec §5.2's `kind: 'query'` exists to remove.
    pub fn with_query(mut self, query: impl Into<String>) -> Self {
        self.query = query.into();
        self
    }

    /// A context for an action that operates on nothing in particular.
    pub fn global() -> Self {
        Self {
            clip: None,
            text: String::new(),
            query: String::new(),
            app: None,
            file: None,
            grants: Grants::none(),
        }
    }

    pub fn with_grants(mut self, grants: Grants) -> Self {
        self.grants = grants;
        self
    }

    pub fn clip(&self) -> Option<&Clip> {
        self.clip.as_ref()
    }

    /// The application this verb is about, if there is one.
    pub fn app(&self) -> Option<&AppNoun> {
        self.app.as_ref()
    }

    /// The file or folder this verb is about, if there is one.
    pub fn file(&self) -> Option<&FileNoun> {
        self.file.as_ref()
    }

    /// The clip's full text.
    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn query(&self) -> &str {
        &self.query
    }

    pub fn grants(&self) -> &Grants {
        &self.grants
    }

    /// The selected clip's kind, or `None` for a query/global context. This is
    /// the frecency bucket key as well as the `applies_to` input.
    pub fn clip_kind(&self) -> Option<ClipKind> {
        self.clip.as_ref().map(|c| c.kind)
    }

    /// Whether this context carries the noun an action of `kind` needs.
    ///
    /// Not "which kind of context is this": all three can be true at once, and
    /// that is the point. One ⌘K palette offers the clip's verbs, the global
    /// verbs, and — as soon as there is text — the query verbs, because spec §5.2
    /// makes `kind: 'query'` "the generalization that makes 'Ask AI' just another
    /// action rather than a special case". Disjoint contexts would put it back.
    ///
    /// * `Clip` — a clip is selected.
    /// * `Query` — something non-whitespace has been typed. Whitespace does not
    ///   count: "Ask AI about ' '" is not a question, and offering it would put a
    ///   dead row in the list every time the user hit the space bar.
    /// * `App` — an application is selected.
    /// * `File` — a file or folder is selected.
    /// * `Global` — always. A global action needs nothing.
    pub fn supports(&self, kind: ActionKind) -> bool {
        match kind {
            ActionKind::Clip => self.clip.is_some(),
            ActionKind::Query => !self.query.trim().is_empty(),
            ActionKind::App => self.app.is_some(),
            ActionKind::File => self.file.is_some(),
            ActionKind::Global => true,
        }
    }

    /// The noun an action of `kind` would need, for an error message.
    fn noun_for(kind: ActionKind) -> &'static str {
        match kind {
            ActionKind::Clip => "a selected clip",
            ActionKind::Query => "a typed query",
            ActionKind::App => "a selected application",
            ActionKind::File => "a selected file",
            ActionKind::Global => "nothing",
        }
    }
}

impl fmt::Debug for ActionContext {
    /// Hand-written, and never prints `text` or `query`.
    ///
    /// The byte lengths are printed instead: they are what a bug report actually
    /// needs ("it fails on anything over 1 MB") and they cannot spell a
    /// password.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ActionContext")
            .field("clip_id", &self.clip.as_ref().map(|c| c.id.as_str()))
            .field("clip_kind", &self.clip_kind())
            .field("text_bytes", &self.text.len())
            .field("query_bytes", &self.query.len())
            // The id, not the path: a bundle path can name a user's home directory.
            .field("app_id", &self.app.as_ref().map(|a| a.id.as_str()))
            // A file has no id to print in its place, so its length: a path names a home
            // directory, and a file name can name a client or a diagnosis.
            .field(
                "file_path_bytes",
                &self.file.as_ref().map(|f| f.path.as_os_str().len()),
            )
            .field("grants", &self.grants)
            .finish()
    }
}

// ─── The trait ───────────────────────────────────────────────────────────────

/// One verb. Spec §5.2's `Action`, in Rust.
///
/// `run` is `async` even though every built-in in this module is a pure
/// function, because the two things that come next are not: an extension call
/// is `postMessage` → webview worker → await (spec §9, 5s timeout), and an AI
/// transform is an HTTP stream. A synchronous trait would force both of those to
/// block a thread, and "one shape for built-ins, extensions, and AI commands
/// alike" is the whole premise. The cost is one `async` wrapper per built-in;
/// the pure functions underneath stay synchronous and are tested as such.
#[async_trait]
pub trait Action: Send + Sync {
    /// Namespaced, stable, and used as the frecency key — `json.pretty`.
    ///
    /// Stability matters more than it looks: renaming an id silently resets
    /// every user's learned ranking for that action.
    fn id(&self) -> &str;

    /// What the ⌘K panel shows, and what the fuzzy matcher searches.
    fn title(&self) -> &str;

    /// Extra words the fuzzy matcher should also search, for the actions whose
    /// title is not what a user would type. Someone looking for `base64.decode`
    /// may well type "b64", and someone looking for `case.snake` may type
    /// "underscore".
    ///
    /// Named `keywords` rather than `aliases` to match the field the ⌘K surface
    /// reads off the wire. The two must agree, and the wire name won.
    ///
    /// Returns an owned `Vec` rather than `&[&str]`, which every built-in would
    /// prefer, because a discovered action's keywords are not `'static`: an
    /// application's `CFBundleDisplayName` is read off disk at refresh time, and
    /// `&[&str]` can only be satisfied by a `static` table or by leaking. The
    /// allocation is a `Vec` of at most a handful of pointers, empty for most
    /// actions (and `Vec::new()` does not allocate).
    fn keywords(&self) -> Vec<&str> {
        Vec::new()
    }

    fn icon(&self) -> Option<&str> {
        None
    }

    fn kind(&self) -> ActionKind;

    /// Capabilities this action's own execution requires.
    ///
    /// Scoped to what `run` itself does, not to what the core does with the
    /// result. A pure transform needs nothing: it reads a `&str` and returns a
    /// `String`. Declaring `ClipboardWrite` on it because the *panel* later
    /// writes the clipboard would train users to approve prompts that buy no
    /// safety — see `no_pure_text_action_requires_a_permission`.
    fn needs(&self) -> &[Permission] {
        &[]
    }

    /// **The whole of smart type detection** (spec §5.2).
    ///
    /// Default `true`, matching the contract's optional `appliesTo?`. Consulted
    /// only for `ActionKind::Clip`.
    ///
    /// This is arbitrary Rust — `multiline_text` in `builtin.rs` reads
    /// `meta.lineCount`, and an extension's predicate will one day run in a
    /// worker. It therefore cannot cross the IPC boundary, which is why the panel
    /// receives an already-filtered, already-ordered list rather than the raw
    /// catalogue plus rules to re-evaluate.
    fn applies_to(&self, _clip: &Clip) -> bool {
        true
    }

    /// Whether this verb is for this file or folder — `applies_to`, one noun along. Consulted
    /// only for `ActionKind::File`, and like `applies_to` it must do no I/O: the palette asks it
    /// of every file verb. *Eject* is for a volume, *Copy text from PDF* for a PDF.
    fn applies_to_file(&self, _file: &FileNoun) -> bool {
        true
    }

    /// Kinds this action is *for*, as opposed to merely applicable to.
    ///
    /// `json.pretty` prefers `Json`; `case.upper` prefers nothing. Feeds the
    /// `typeAffinity` factor in [`ranking`], which is what puts "Pretty-print
    /// JSON" above "UPPERCASE" when a JSON clip is selected, without either
    /// action knowing the other exists.
    fn preferred_kinds(&self) -> &[ClipKind] {
        &[]
    }

    /// Whether running this verb takes something away.
    ///
    /// Declared by the action and carried to the panel, so the confirmation step is
    /// **one** piece of UI keyed off a property rather than a list of ids the panel
    /// has to keep in step with this module. The first is `app.trash`: moving an
    /// application bundle to the Trash is recoverable but not free — a reinstall, an
    /// admin password, or a re-download — and a verb like that must not be one
    /// mistaken `↵` away in a list you are typing to filter.
    ///
    /// It is advisory in exactly one direction: a `false` here promises nothing is
    /// lost, and a `true` obliges the panel to ask first. Rust does not enforce the
    /// asking, because the ask is a screen and this layer has none — the panel test
    /// `every_destructive_verb_asks_before_it_runs` is what holds that end up.
    fn destructive(&self) -> bool {
        false
    }

    async fn run(&self, ctx: &ActionContext) -> Result<ActionResult>;
}

// ─── The registry ────────────────────────────────────────────────────────────

/// Why an action could not be registered.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RegistryError {
    /// Two actions claimed the same id.
    ///
    /// A hard error, not a last-one-wins, because the id is the frecency key:
    /// a collision would silently pool two different actions' usage counts and
    /// make the ranking learn nonsense. It is also unfixable by the user.
    #[error("duplicate action id '{id}' — ids are the frecency key and must be unique")]
    DuplicateId { id: String },

    /// An id that is not `namespace.verb`. Enforced so the panel can group by
    /// namespace and so extensions cannot squat a bare word.
    #[error("action id '{id}' is not in 'namespace.verb' form")]
    MalformedId { id: String },
}

/// Every action Dibs knows about.
///
/// Built-ins are registered at startup; extensions and declarative AI commands
/// register into the same list later, which is the point of there being one
/// trait.
#[derive(Default)]
pub struct Registry {
    actions: Vec<Arc<dyn Action>>,
    ids: HashSet<String>,
}

impl Registry {
    pub fn new() -> Self {
        Self::default()
    }

    /// The registry Dibs ships with.
    ///
    /// Panics on a duplicate id, deliberately: the built-in list is a compile-time
    /// constant, so a collision here is a programming error that must not reach a
    /// user as a mysteriously missing action.
    pub fn with_builtins() -> Self {
        let mut registry = Self::new();
        for action in builtin::all() {
            registry
                .register(action)
                .expect("the built-in action list is malformed");
        }
        registry
    }

    pub fn register(&mut self, action: Arc<dyn Action>) -> std::result::Result<(), RegistryError> {
        let id = action.id().to_owned();

        let (namespace, verb) = id.split_once('.').unwrap_or(("", ""));
        if namespace.is_empty() || verb.is_empty() || verb.contains('.') {
            return Err(RegistryError::MalformedId { id });
        }
        if !self.ids.insert(id.clone()) {
            return Err(RegistryError::DuplicateId { id });
        }

        self.actions.push(action);
        Ok(())
    }

    pub fn len(&self) -> usize {
        self.actions.len()
    }

    pub fn is_empty(&self) -> bool {
        self.actions.is_empty()
    }

    pub fn all(&self) -> &[Arc<dyn Action>] {
        &self.actions
    }

    pub fn get(&self, id: &str) -> Option<&Arc<dyn Action>> {
        self.actions.iter().find(|a| a.id() == id)
    }

    /// The actions the palette should offer for `ctx`, before ranking.
    ///
    /// **The union of every kind the context can satisfy, not one kind.** With a
    /// clip selected this returns the clip's applicable verbs *and* the global
    /// verbs *and*, once something has been typed, the query verbs. That is what
    /// makes "Ask AI about this" reachable without deselecting the clip first, and
    /// what lets an action like `clips.diff` — global, but only interesting while
    /// you are looking at the history — appear at all.
    ///
    /// Two filters, in this order:
    ///
    /// 1. [`ActionContext::supports`] — does the context carry the noun this kind
    ///    of action needs?
    /// 2. For `ActionKind::Clip` only, `applies_to` (spec §5.2). A global action
    ///    is not asked about the clip, because it is not operating on it.
    ///
    /// Nothing here looks at the typed text as a *filter* — that is [`ranking`]'s
    /// job, and keeping the two separate is what lets a caller ask "what could
    /// apply at all?" without a search string.
    pub fn candidates(&self, ctx: &ActionContext) -> Vec<Arc<dyn Action>> {
        self.actions
            .iter()
            .filter(|a| is_candidate(a.as_ref(), ctx))
            .cloned()
            .collect()
    }

    /// Look up `id` and run it, having checked everything that must be true
    /// first.
    ///
    /// Registry lookup plus [`run_checked`]. An action that came from an
    /// [`ActionSource`] is not in `self` and so is `NotFound` here — use
    /// [`resolve`] followed by [`run_checked`] for a caller that can be handed
    /// either kind of id.
    pub async fn run(&self, id: &str, ctx: &ActionContext) -> Result<ActionResult> {
        let action = self
            .get(id)
            .ok_or_else(|| ActionError::NotFound { id: id.to_owned() })?
            .clone();

        run_checked(action.as_ref(), ctx).await
    }
}

/// Whether `action` may be *offered* for `ctx`.
///
/// Two filters, in this order:
///
/// 1. [`ActionContext::supports`] — does the context carry the noun this kind of
///    action needs?
/// 2. For `ActionKind::Clip` only, `applies_to` (spec §5.2). A global action is
///    not asked about the clip, because it is not operating on it.
///
/// A free function rather than a `Registry` method because [`ranking::rank_all`]
/// applies it to [`ActionSource`] candidates too, and two copies of "may this be
/// offered here" is how a source ends up offering something `Registry::run` then
/// refuses.
///
/// Nothing here looks at the typed text: that is [`ranking`]'s job for the
/// registry, and an `ActionSource`'s own for a discovered action.
pub fn is_candidate(action: &dyn Action, ctx: &ActionContext) -> bool {
    if !ctx.supports(action.kind()) {
        return false;
    }
    match (action.kind(), ctx.clip(), ctx.file()) {
        (ActionKind::Clip, Some(clip), _) => action.applies_to(clip),
        (ActionKind::File, _, Some(file)) => action.applies_to_file(file),
        // `(Clip, None)` cannot reach here — `supports` already refused it — and a
        // Query or Global action is not operating on the clip, so its `applies_to`
        // is not consulted.
        _ => true,
    }
}

/// Run `action`, having checked everything that must be true first.
///
/// The order of the checks is the security property: applicability, then
/// permissions, then execution. A permission check that ran after `run` would be
/// decoration.
///
/// This is the *only* place those checks live, and every caller — [`Registry::run`]
/// and any caller holding an action from an [`ActionSource`] — goes through it. An
/// action reached by a second route that re-implemented the checks would be one
/// forgotten `first_missing` away from executing ungranted.
pub async fn run_checked(action: &dyn Action, ctx: &ActionContext) -> Result<ActionResult> {
    let id = action.id();

    if !ctx.supports(action.kind()) {
        return Err(ActionError::MissingNoun {
            id: id.to_owned(),
            needs: ActionContext::noun_for(action.kind()),
        });
    }
    // Only a clip action is asked about the clip. A global action invoked while a
    // clip happens to be selected is not operating on it, so an `applies_to` that
    // said no would refuse it for no reason.
    if action.kind() == ActionKind::Clip {
        if let Some(clip) = ctx.clip() {
            if !action.applies_to(clip) {
                return Err(ActionError::NotApplicable {
                    id: id.to_owned(),
                    kind: clip.kind.as_str(),
                });
            }
        }
    }
    if action.kind() == ActionKind::File {
        if let Some(file) = ctx.file() {
            if !action.applies_to_file(file) {
                return Err(ActionError::Input(format!("{} does not apply to that.", action.title())));
            }
        }
    }
    if let Some(missing) = ctx.grants().first_missing(action.needs()) {
        return Err(ActionError::PermissionDenied {
            id: id.to_owned(),
            needed: permission_name(missing),
        });
    }

    action.run(ctx).await
}

// ─── Sources: actions that do not exist until runtime ────────────────────────

/// A set of actions that is discovered rather than compiled in.
///
/// [`apps::AppCatalog`] is the first implementor; the extension host is the next.
/// The seam exists because three properties of [`Registry`] are load-bearing for
/// the built-ins and wrong for anything discovered:
///
/// 1. **A registry is immutable once built.** `register` takes `&mut self`, and
///    `AppState` holds an `Arc<Registry>`. Applications appear and disappear while
///    Dibs runs, so they would need the whole registry behind a lock that the
///    ranking pass — which runs on every keystroke — would then contend on.
/// 2. **A duplicate id is a hard error** (`RegistryError::DuplicateId`), correctly:
///    for a compile-time table a collision is a programming error. Two bundles
///    with the same name in different search paths is an ordinary Tuesday, and it
///    must not be able to fail the registration of everything after it.
/// 3. **Registry membership does not depend on the filter.** `candidates` takes no
///    query and [`ranking::catalog_descriptors`] returns every registered action,
///    because 23 rows is a list a panel can hold and narrow locally. Six hundred
///    applications is not: it is a six-figure JSON payload on every panel open, and
///    it hands the ordering of the launcher to a front-end re-ranker that cannot
///    see `applies_to`. A source is asked per query and can answer "nothing" —
///    which is what an app catalogue answers when the filter is empty.
///
/// Implementors decide their own membership rule. What they may *not* decide is
/// whether the permission check applies: [`run_checked`] is still the only way in.
pub trait ActionSource: Send + Sync {
    /// The actions this source offers for `filter`, before ranking.
    ///
    /// Returns a shared snapshot rather than a fresh `Vec` so that a source with
    /// hundreds of entries costs one atomic increment per keystroke instead of
    /// hundreds. **Must not do I/O** — this runs on the keystroke path.
    fn candidates(&self, filter: &str) -> Arc<Vec<Arc<dyn Action>>>;

    /// Look up one action by id, for the run path. Independent of the filter,
    /// because the panel invokes an action some keystrokes after it appeared.
    fn get(&self, id: &str) -> Option<Arc<dyn Action>>;

    /// The capabilities this source's actions may run with.
    ///
    /// Per *source*, not per invocation, and that is the point: a source that
    /// grants `Shell` grants it only to the actions it produced. A future
    /// `json.jq` in the `Registry` still runs with [`Grants::none`] and still
    /// refuses, rather than inheriting a capability granted for something else.
    fn grants(&self) -> Grants {
        Grants::none()
    }
}

/// The shared empty candidate list.
///
/// One allocation for the process rather than one per keystroke per source that
/// has nothing to offer — which is the common case, since an app catalogue offers
/// nothing until something has been typed.
pub fn no_candidates() -> Arc<Vec<Arc<dyn Action>>> {
    static EMPTY: std::sync::LazyLock<Arc<Vec<Arc<dyn Action>>>> =
        std::sync::LazyLock::new(|| Arc::new(Vec::new()));
    EMPTY.clone()
}

/// A source with nothing in it.
///
/// So [`ranking::rank`] can keep its five-argument shape by delegating to
/// [`ranking::rank_all`], rather than there being two ranking bodies that can
/// drift apart.
pub struct NoSource;

impl ActionSource for NoSource {
    fn candidates(&self, _filter: &str) -> Arc<Vec<Arc<dyn Action>>> {
        no_candidates()
    }

    fn get(&self, _id: &str) -> Option<Arc<dyn Action>> {
        None
    }
}

/// An action found by [`resolve`], with the grants its source will run it with.
pub struct Resolved {
    pub action: Arc<dyn Action>,
    pub grants: Grants,
}

/// Find `id` in the registry, then in `source`.
///
/// The order is deliberate: the registry is the audited compile-time table, so a
/// discovered action can never shadow a built-in id. (App ids are `app.<slug>`, so
/// today it cannot collide anyway — but "the trusted list wins" should not depend
/// on a naming convention holding forever.)
///
/// Returns the grants alongside the action because the caller must not have to
/// decide what a discovered action is allowed to do; its source already did.
pub fn resolve(registry: &Registry, source: &dyn ActionSource, id: &str) -> Option<Resolved> {
    if let Some(action) = registry.get(id) {
        return Some(Resolved {
            action: action.clone(),
            // Nothing in the registry needs a permission today, and the day one
            // does it will be prompted for, not granted by lookup.
            grants: Grants::none(),
        });
    }
    source.get(id).map(|action| Resolved {
        action,
        grants: source.grants(),
    })
}

/// A permission as a short string for an error message.
///
/// Hand-written rather than `{:?}` so the message reads like the spec's wire
/// form (`net:api.example.com`) instead of `Net("api.example.com")`.
pub fn permission_name(permission: &Permission) -> String {
    match permission {
        Permission::ClipboardRead => "clipboard.read".to_owned(),
        Permission::ClipboardWrite => "clipboard.write".to_owned(),
        Permission::Net(host) => format!("net:{host}"),
        Permission::Fs(path) => format!("fs:{path}"),
        Permission::Shell => "shell".to_owned(),
        Permission::Ai => "ai".to_owned(),
    }
}

#[cfg(test)]
pub(crate) mod test_support {
    //! Fixtures shared by this module's tests and `ranking`'s.

    use super::*;
    use crate::contracts::{ClipFlavor, ClipSource};
    use serde_json::json;

    /// A clip of `kind` carrying `text`, with the `meta` `capture::classify`
    /// would have produced for the fields actions actually read.
    pub fn clip(kind: ClipKind, text: &str) -> Clip {
        Clip {
            id: format!("0192f8c1-0000-7000-8000-{:012x}", text.len()),
            kind,
            hash: "test-hash".into(),
            preview_text: text.chars().take(64).collect(),
            flavors: vec![ClipFlavor {
                uti: "public.utf8-plain-text".into(),
                byte_size: text.len() as u64,
                inline: true,
            }],
            source: ClipSource {
                bundle_id: None,
                app_name: None,
            },
            first_copied_at: "2026-09-14T10:00:00Z".into(),
            last_copied_at: "2026-09-14T10:00:00Z".into(),
            copy_count: 1,
            pinned: false,
            pin_alias: None,
            meta: json!({
                "lineCount": text.lines().count().max(1),
                "charCount": text.chars().count(),
            }),
        }
    }

    /// A context on a clip, with everything granted — the core's own built-ins
    /// run trusted.
    pub fn ctx(kind: ClipKind, text: &str) -> ActionContext {
        ActionContext::for_clip(clip(kind, text), text).with_grants(Grants::everything())
    }

    /// A stand-in action, so registry and ranking tests do not depend on which
    /// built-ins happen to exist.
    pub struct FakeAction {
        pub id: String,
        pub title: String,
        /// `&'static str` because the trait returns `&[&str]`; every test passes a
        /// literal, so there is nothing to own.
        pub keywords: Vec<&'static str>,
        pub icon: Option<&'static str>,
        pub kind: ActionKind,
        pub needs: Vec<Permission>,
        pub applies: bool,
        pub preferred: Vec<ClipKind>,
    }

    impl FakeAction {
        pub fn new(id: &str, title: &str) -> Self {
            Self {
                id: id.to_owned(),
                title: title.to_owned(),
                keywords: Vec::new(),
                icon: None,
                kind: ActionKind::Clip,
                needs: Vec::new(),
                applies: true,
                preferred: Vec::new(),
            }
        }

        pub fn kind(mut self, kind: ActionKind) -> Self {
            self.kind = kind;
            self
        }

        pub fn with_keywords(mut self, keywords: &[&'static str]) -> Self {
            self.keywords.extend_from_slice(keywords);
            self
        }

        pub fn with_icon(mut self, icon: &'static str) -> Self {
            self.icon = Some(icon);
            self
        }

        pub fn needing(mut self, permission: Permission) -> Self {
            self.needs.push(permission);
            self
        }

        pub fn never_applies(mut self) -> Self {
            self.applies = false;
            self
        }

        pub fn preferring(mut self, kind: ClipKind) -> Self {
            self.preferred.push(kind);
            self
        }

        pub fn arc(self) -> Arc<dyn Action> {
            Arc::new(self)
        }
    }

    #[async_trait]
    impl Action for FakeAction {
        fn id(&self) -> &str {
            &self.id
        }
        fn title(&self) -> &str {
            &self.title
        }
        fn keywords(&self) -> Vec<&str> {
            self.keywords.clone()
        }
        fn icon(&self) -> Option<&str> {
            self.icon
        }
        fn kind(&self) -> ActionKind {
            self.kind
        }
        fn needs(&self) -> &[Permission] {
            &self.needs
        }
        fn applies_to(&self, _clip: &Clip) -> bool {
            self.applies
        }
        fn preferred_kinds(&self) -> &[ClipKind] {
            &self.preferred
        }
        async fn run(&self, _ctx: &ActionContext) -> Result<ActionResult> {
            Ok(ActionResult::NewClip {
                text: self.id.clone(),
            })
        }
    }

    /// Run an `async` action from a synchronous test.
    ///
    /// One helper rather than `#[tokio::test]` on ~40 tests: the transforms
    /// under test are synchronous, and a runtime per test would be ceremony
    /// that obscures what is being asserted.
    pub fn block_on<T>(future: impl std::future::Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("a current-thread runtime is always constructible")
            .block_on(future)
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::*;
    use super::*;

    // ── carries_text ─────────────────────────────────────────────────────

    #[test]
    fn every_clip_kind_except_image_and_file_carries_text() {
        // Enumerated from the frozen contract rather than listed by hand, so a
        // new ClipKind cannot be added without this test forcing a decision
        // about whether text actions apply to it.
        for kind in ClipKind::ALL {
            let expected = !matches!(kind, ClipKind::Image | ClipKind::File);
            assert_eq!(
                carries_text(*kind),
                expected,
                "{kind:?}: carries_text disagrees with the documented rule"
            );
        }
    }

    // ── Grants ───────────────────────────────────────────────────────────

    #[test]
    fn nothing_is_granted_by_default() {
        // The default must be the safe one. `Grants::default()` is what a
        // caller that forgot to think about permissions gets.
        let grants = Grants::default();

        assert!(!grants.allows(&Permission::ClipboardRead));
        assert!(!grants.allows(&Permission::Shell));
        assert_eq!(grants, Grants::none());
    }

    #[test]
    fn an_exact_grant_covers_only_itself() {
        let grants = Grants::none().grant(Permission::ClipboardRead);

        assert!(grants.allows(&Permission::ClipboardRead));
        assert!(!grants.allows(&Permission::ClipboardWrite));
    }

    #[test]
    fn a_granted_directory_covers_its_contents_but_not_a_sibling_with_a_shared_prefix() {
        // The bug this exists to prevent: `starts_with` without a separator
        // check makes a grant on /Users/me cover /Users/mel, which is someone
        // else's home directory.
        let grants = Grants::none().grant(Permission::Fs("/Users/me".into()));

        assert!(grants.allows(&Permission::Fs("/Users/me".into())));
        assert!(grants.allows(&Permission::Fs("/Users/me/notes.md".into())));
        assert!(grants.allows(&Permission::Fs("/Users/me/a/b/c".into())));

        assert!(!grants.allows(&Permission::Fs("/Users/mel".into())));
        assert!(!grants.allows(&Permission::Fs("/Users/melissa/notes.md".into())));
        assert!(!grants.allows(&Permission::Fs("/Users".into())));
    }

    #[test]
    fn a_trailing_slash_in_a_grant_does_not_change_what_it_covers() {
        // Users and manifests write both forms.
        let with = Grants::none().grant(Permission::Fs("/tmp/x/".into()));
        let without = Grants::none().grant(Permission::Fs("/tmp/x".into()));

        for wanted in ["/tmp/x", "/tmp/x/y"] {
            let wanted = Permission::Fs(wanted.into());
            assert_eq!(with.allows(&wanted), without.allows(&wanted), "{wanted:?}");
            assert!(with.allows(&wanted));
        }
        assert!(!with.allows(&Permission::Fs("/tmp/xy".into())));
    }

    #[test]
    fn a_granted_host_does_not_cover_a_subdomain() {
        // Hosts are not hierarchical in the useful direction: granting
        // example.com must not grant evil.example.com, which an attacker
        // controls.
        let grants = Grants::none().grant(Permission::Net("example.com".into()));

        assert!(grants.allows(&Permission::Net("example.com".into())));
        assert!(grants.allows(&Permission::Net("EXAMPLE.COM".into())));
        assert!(!grants.allows(&Permission::Net("evil.example.com".into())));
        assert!(!grants.allows(&Permission::Net("example.com.evil.test".into())));
    }

    #[test]
    fn everything_covers_the_scopes_that_cannot_be_enumerated() {
        // Net and Fs carry unbounded scopes, so `everything` cannot be a list.
        let grants = Grants::everything();

        assert!(grants.allows(&Permission::Net("anything.test".into())));
        assert!(grants.allows(&Permission::Fs("/anywhere".into())));
        assert!(grants.allows(&Permission::Shell));
    }

    #[test]
    fn first_missing_names_the_permission_rather_than_reporting_a_bool() {
        // The prompt has to say what it is asking for, so the check returns the
        // thing that was missing.
        let grants = Grants::none().grant(Permission::ClipboardRead);
        let needs = vec![Permission::ClipboardRead, Permission::Shell];

        assert_eq!(grants.first_missing(&needs), Some(&Permission::Shell));
        assert_eq!(grants.first_missing(&needs[..1]), None);
        assert_eq!(grants.first_missing(&[]), None);
    }

    // ── ActionContext ────────────────────────────────────────────────────

    #[test]
    fn debug_rendering_of_a_context_never_contains_the_text_or_the_query() {
        // A clip is arbitrary user data, including whatever got past the
        // privacy gate. `tracing::debug!("{ctx:?}")` is always one edit away.
        let secret = "correct-horse-battery-staple";
        let ctx = ActionContext::for_clip(clip(ClipKind::Text, secret), secret);

        let rendered = format!("{ctx:?}");

        assert!(
            !rendered.contains(secret),
            "the clip text leaked: {rendered}"
        );
        assert!(
            rendered.contains("text_bytes: 28"),
            "the length is what a bug report needs: {rendered}"
        );

        let query = ActionContext::for_query(secret);
        assert!(!format!("{query:?}").contains(secret));
    }

    #[test]
    fn debug_rendering_of_a_context_does_not_leak_the_preview_either() {
        // `preview_text` is a *truncated copy of the same secret*. Printing the
        // clip with a derived Debug would have leaked it through this door
        // instead.
        let secret = "hunter2-is-still-a-password";
        let ctx = ActionContext::for_clip(clip(ClipKind::Text, secret), secret);

        assert!(!format!("{ctx:?}").contains("hunter2"));
    }

    #[test]
    fn a_context_reports_every_kind_of_action_it_can_run_not_just_one() {
        // The palette is one list. A context is a bag of nouns, and more than one
        // kind can be satisfiable at once — which is what stops "Ask AI" from
        // being a mode you have to switch into.
        let clip_only = ActionContext::for_clip(clip(ClipKind::Text, "x"), "x");
        assert!(clip_only.supports(ActionKind::Clip));
        assert!(clip_only.supports(ActionKind::Global));
        assert!(!clip_only.supports(ActionKind::Query), "nothing was typed");

        let both = clip_only.clone().with_query("explain this");
        assert!(both.supports(ActionKind::Clip));
        assert!(both.supports(ActionKind::Query));
        assert!(both.supports(ActionKind::Global));

        let query_only = ActionContext::for_query("hello");
        assert!(!query_only.supports(ActionKind::Clip));
        assert!(query_only.supports(ActionKind::Query));
        assert!(query_only.supports(ActionKind::Global));

        // A global action needs nothing, so it is always available.
        assert!(ActionContext::global().supports(ActionKind::Global));
    }

    #[test]
    fn whitespace_alone_is_not_a_query() {
        // "Ask AI about ' '" is not a question. Without the trim, hitting the
        // space bar would add a dead row to the palette.
        for typed in ["", " ", "\t", "\n  "] {
            assert!(
                !ActionContext::for_query(typed).supports(ActionKind::Query),
                "{typed:?} should not count as a query"
            );
        }
        assert!(ActionContext::for_query(" a ").supports(ActionKind::Query));
    }

    #[test]
    fn a_clip_context_carries_the_full_text_not_the_truncated_preview() {
        // The bug this prevents: hashing `preview_text` returns the digest of a
        // 4KB truncation, which looks exactly like a correct hash.
        let long = "a".repeat(crate::contracts::PREVIEW_TEXT_MAX_BYTES * 2);
        let ctx = ActionContext::for_clip(clip(ClipKind::Text, &long), long.clone());

        assert_eq!(ctx.text().len(), long.len());
        assert!(ctx.clip().unwrap().preview_text.len() < ctx.text().len());
    }

    // ── The file noun ────────────────────────────────────────────────────

    /// A home with a file and a folder in it, and Dibs's two folders beside them — named as
    /// the real ones are, so a prefix that is one character longer is a real neighbour.
    struct Disk {
        _root: tempfile::TempDir,
        home: std::path::PathBuf,
        own: Vec<std::path::PathBuf>,
    }

    fn disk() -> Disk {
        let root = tempfile::tempdir().unwrap();
        // Canonical, because macOS's temp folder is behind `/var` → `/private/var`, and a test
        // about symlinks must not have one it did not make.
        let home = std::fs::canonicalize(root.path()).unwrap().join("home");
        let support = home.join("Library/Application Support/com.ataiva.dibs");
        let caches = home.join("Library/Caches/com.ataiva.dibs");
        for dir in [&support, &caches, &home.join("Documents/Clients")] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(support.join("dibs.db"), "history").unwrap();
        std::fs::write(caches.join("vault-index.db"), "index").unwrap();
        std::fs::write(home.join("Documents/invoice.pdf"), "%PDF").unwrap();
        Disk {
            _root: root,
            home,
            own: vec![support, caches],
        }
    }

    fn noun(disk: &Disk, path: &std::path::Path) -> std::result::Result<FileNoun, FileRefusal> {
        FileNoun::from_wire(path.to_str().unwrap(), &disk.own)
    }

    #[test]
    fn a_file_or_folder_that_exists_outside_dibs_folders_is_a_noun() {
        let disk = disk();
        let file = disk.home.join("Documents/invoice.pdf");
        let folder = disk.home.join("Documents/Clients");

        assert_eq!(
            noun(&disk, &file),
            Ok(FileNoun { path: file.clone(), is_dir: false })
        );
        assert_eq!(
            noun(&disk, &folder),
            Ok(FileNoun { path: folder.clone(), is_dir: true })
        );
        // A trailing slash is the folder, not a refusal.
        let slashed = format!("{}/", folder.display());
        assert!(FileNoun::from_wire(&slashed, &disk.own).is_ok_and(|n| n.is_dir));
    }

    #[test]
    fn a_relative_or_empty_path_is_refused_before_anything_is_read() {
        let disk = disk();
        for path in ["", "Documents/invoice.pdf", "./invoice.pdf", "~/Documents/invoice.pdf"] {
            assert_eq!(
                FileNoun::from_wire(path, &disk.own),
                Err(FileRefusal::NotAbsolute),
                "{path:?}"
            );
        }
    }

    #[test]
    fn a_path_that_climbs_is_refused_even_when_it_lands_somewhere_allowed() {
        // `Documents/Clients/../invoice.pdf` is a real, allowed file. It is refused anyway:
        // a file row never holds `..`, and a check that resolves one is a check that can be
        // talked into answering about a different place.
        let disk = disk();
        let climbing = disk.home.join("Documents/Clients/../invoice.pdf");
        assert!(std::fs::metadata(&climbing).is_ok(), "the premise: it resolves");

        assert_eq!(noun(&disk, &climbing), Err(FileRefusal::Climbs));
        // And the classic: climbing *into* Dibs's folder.
        let into = disk.home.join("Documents/../Library/Application Support/com.ataiva.dibs/dibs.db");
        assert_eq!(noun(&disk, &into), Err(FileRefusal::Climbs));
    }

    #[test]
    fn a_path_that_is_not_there_is_refused() {
        let disk = disk();
        assert_eq!(
            noun(&disk, &disk.home.join("Documents/gone.pdf")),
            Err(FileRefusal::Missing)
        );
        // A symlink to nothing too: its target could be made anywhere after the check.
        let dangling = disk.home.join("Documents/dangling");
        std::os::unix::fs::symlink(disk.home.join("nowhere"), &dangling).unwrap();
        assert_eq!(noun(&disk, &dangling), Err(FileRefusal::Missing));
    }

    #[test]
    fn dibs_own_folders_and_everything_in_them_are_refused() {
        let disk = disk();
        for own in &disk.own {
            assert_eq!(noun(&disk, own), Err(FileRefusal::DibsOwn), "{own:?}");
        }
        assert_eq!(
            noun(&disk, &disk.own[0].join("dibs.db")),
            Err(FileRefusal::DibsOwn)
        );
        assert_eq!(
            noun(&disk, &disk.own[1].join("vault-index.db")),
            Err(FileRefusal::DibsOwn)
        );
        // Refused by name before the disk is asked, so a file that is not there yet is still
        // Dibs's rather than "missing" — nothing inside the folder is so much as stat-ed.
        assert_eq!(
            noun(&disk, &disk.own[0].join("not-yet.db")),
            Err(FileRefusal::DibsOwn)
        );
    }

    #[test]
    fn a_symlink_into_dibs_folders_is_refused_wherever_it_lives() {
        // The hole a comparison of names leaves: the path as given is in Documents, and the
        // file it opens is the history.
        let disk = disk();
        let link = disk.home.join("Documents/history.db");
        std::os::unix::fs::symlink(disk.own[0].join("dibs.db"), &link).unwrap();
        assert_eq!(noun(&disk, &link), Err(FileRefusal::DibsOwn));

        // …and a symlinked *folder*, with the file named through it.
        let folder = disk.home.join("Documents/dibs-data");
        std::os::unix::fs::symlink(&disk.own[0], &folder).unwrap();
        assert_eq!(noun(&disk, &folder), Err(FileRefusal::DibsOwn));
        assert_eq!(
            noun(&disk, &folder.join("dibs.db")),
            Err(FileRefusal::DibsOwn)
        );
    }

    #[test]
    fn dibs_folder_spelled_in_another_case_is_refused_on_any_disk() {
        // On APFS, case-insensitive by default, `COM.ATAIVA.DIBS` *is* Dibs's folder and the
        // inode comparison refuses it; on a case-sensitive disk (CI's) it is a path to
        // nothing and is refused as missing. Either way it is never a noun — which is the
        // claim, and the one that holds on the machine the app actually runs on.
        let disk = disk();
        let shouted = disk
            .home
            .join("Library/Application Support/COM.ATAIVA.DIBS/dibs.db");
        // Which disk this is, asked of the disk: a case-insensitive one finds the folder by its
        // other spelling, and then only the inode comparison can refuse it.
        let insensitive = std::fs::metadata(shouted.parent().unwrap()).is_ok();
        let expected = if insensitive {
            FileRefusal::DibsOwn
        } else {
            FileRefusal::Missing
        };
        assert_eq!(noun(&disk, &shouted), Err(expected), "case-insensitive disk: {insensitive}");
    }

    #[test]
    fn a_neighbour_whose_name_starts_with_dibs_folder_is_not_refused() {
        // `Path::starts_with` is per component; a string prefix would refuse this, and a user
        // who keeps `com.ataiva.dibster` would find its files have no verbs.
        let disk = disk();
        let neighbour = disk.home.join("Library/Application Support/com.ataiva.dibster");
        std::fs::create_dir_all(&neighbour).unwrap();
        std::fs::write(neighbour.join("notes.txt"), "mine").unwrap();
        assert!(noun(&disk, &neighbour.join("notes.txt")).is_ok());
    }

    #[test]
    fn a_folder_dibs_has_not_made_yet_refuses_nothing_else() {
        // A fresh install has no Caches folder until the vault indexes, and `metadata` on a
        // folder that is not there fails. That failure must refuse nothing, rather than be
        // read as "could not check, so refuse everything".
        let disk = disk();
        let missing_own = vec![disk.home.join("Library/Caches/not-made-yet")];
        let file = disk.home.join("Documents/invoice.pdf");
        assert!(FileNoun::from_wire(file.to_str().unwrap(), &missing_own).is_ok());
    }

    #[test]
    fn a_refusal_never_quotes_the_path_it_refused() {
        // The message reaches a toast and, through `to_string`, a log line. A path names a
        // home directory and, often enough, a client.
        for refusal in [
            FileRefusal::NotAbsolute,
            FileRefusal::Climbs,
            FileRefusal::Missing,
            FileRefusal::DibsOwn,
        ] {
            let message = refusal.to_string();
            assert!(!message.contains('/'), "{message}");
            assert!(!message.is_empty());
        }
    }

    #[test]
    fn a_file_context_offers_file_verbs_and_nothing_that_needs_another_noun() {
        let disk = disk();
        let file = noun(&disk, &disk.home.join("Documents/invoice.pdf")).unwrap();
        let ctx = ActionContext::for_file(file.clone());

        assert!(ctx.supports(ActionKind::File));
        assert!(ctx.supports(ActionKind::Global));
        assert!(!ctx.supports(ActionKind::Clip));
        assert!(!ctx.supports(ActionKind::App));
        assert!(!ctx.supports(ActionKind::Query), "nothing was typed");
        assert_eq!(ctx.file(), Some(&file));

        // The other direction: no other context carries a file.
        for other in [
            ActionContext::global(),
            ActionContext::for_query("x"),
            ActionContext::for_clip(clip(ClipKind::Text, "x"), "x"),
        ] {
            assert!(!other.supports(ActionKind::File), "{other:?}");
            assert!(other.file().is_none());
        }
    }

    #[test]
    fn a_file_verb_with_no_file_is_refused_and_says_so() {
        let mut registry = Registry::new();
        registry
            .register(
                FakeAction::new("file.reveal", "Reveal")
                    .kind(ActionKind::File)
                    .arc(),
            )
            .unwrap();

        let err = block_on(registry.run("file.reveal", &ActionContext::global()))
            .expect_err("a file verb must not run without a file");
        assert_eq!(
            err,
            ActionError::MissingNoun {
                id: "file.reveal".into(),
                needs: "a selected file"
            }
        );

        let disk = disk();
        let file = noun(&disk, &disk.home.join("Documents/invoice.pdf")).unwrap();
        assert!(block_on(registry.run("file.reveal", &ActionContext::for_file(file))).is_ok());
        assert_eq!(
            candidate_ids(&registry, &ActionContext::for_query("q")),
            Vec::<String>::new(),
            "offered with no file"
        );
    }

    #[test]
    fn debug_rendering_of_a_file_context_never_contains_the_path() {
        let disk = disk();
        let path = disk.home.join("Documents/Clients");
        let file = noun(&disk, &path).unwrap();
        // The noun on its own too: `{noun:?}` is as near a log line as `{ctx:?}`.
        let alone = format!("{file:?}");
        assert!(!alone.contains("Clients"), "the path leaked: {alone}");
        let ctx = ActionContext::for_file(file);

        let rendered = format!("{ctx:?}");
        assert!(!rendered.contains("Clients"), "the path leaked: {rendered}");
        assert!(
            rendered.contains(&format!("file_path_bytes: Some({})", path.as_os_str().len())),
            "{rendered}"
        );
    }

    // ── Registry ─────────────────────────────────────────────────────────

    #[test]
    fn registering_two_actions_with_the_same_id_is_an_error_not_a_replacement() {
        // The id is the frecency key. Last-one-wins would pool two actions'
        // usage counts and teach the ranking nonsense, silently.
        let mut registry = Registry::new();
        registry
            .register(FakeAction::new("test.one", "First").arc())
            .unwrap();

        let err = registry
            .register(FakeAction::new("test.one", "Second").arc())
            .expect_err("a duplicate id must be rejected");

        assert_eq!(
            err,
            RegistryError::DuplicateId {
                id: "test.one".into()
            }
        );
        assert_eq!(registry.len(), 1);
        assert_eq!(registry.get("test.one").unwrap().title(), "First");
    }

    #[test]
    fn an_id_that_is_not_namespace_dot_verb_is_rejected() {
        // The panel groups by namespace, and an extension must not be able to
        // squat a bare word like `paste`.
        let mut registry = Registry::new();

        for bad in ["nodot", "", ".verb", "namespace.", "a.b.c"] {
            let err = registry
                .register(FakeAction::new(bad, "x").arc())
                .expect_err("an id without a namespace must be rejected");
            assert_eq!(err, RegistryError::MalformedId { id: bad.into() }, "{bad}");
        }
        assert!(registry.is_empty());
    }

    /// A registry with one action of each kind, for the union tests below.
    fn one_of_each_kind() -> Registry {
        let mut registry = Registry::new();
        registry
            .register(FakeAction::new("test.clip", "Clip").arc())
            .unwrap();
        registry
            .register(
                FakeAction::new("test.query", "Query")
                    .kind(ActionKind::Query)
                    .arc(),
            )
            .unwrap();
        registry
            .register(
                FakeAction::new("test.global", "Global")
                    .kind(ActionKind::Global)
                    .arc(),
            )
            .unwrap();
        registry
    }

    fn candidate_ids(registry: &Registry, ctx: &ActionContext) -> Vec<String> {
        let mut ids: Vec<String> = registry
            .candidates(ctx)
            .iter()
            .map(|a| a.id().to_owned())
            .collect();
        ids.sort();
        ids
    }

    #[test]
    fn candidates_are_the_union_of_every_kind_the_context_can_satisfy() {
        // Not one kind. With a clip selected the palette must still offer the
        // global verbs, or an action like `clips.diff` could never appear; and
        // once something is typed it must offer the query verbs, or "Ask AI about
        // this" needs the clip deselected first.
        let registry = one_of_each_kind();

        assert_eq!(
            candidate_ids(&registry, &ctx(ClipKind::Text, "x")),
            ["test.clip", "test.global"]
        );
    }

    #[test]
    fn typing_something_adds_the_query_actions_without_removing_the_clips() {
        // The state the ⌘K palette is in whenever a user is typing.
        let registry = one_of_each_kind();
        let typed = ctx(ClipKind::Text, "x").with_query("explain this");

        assert_eq!(
            candidate_ids(&registry, &typed),
            ["test.clip", "test.global", "test.query"]
        );
    }

    #[test]
    fn a_clip_action_is_absent_when_nothing_is_selected() {
        // The other direction of the same rule: a clip verb has no noun.
        let registry = one_of_each_kind();

        assert_eq!(
            candidate_ids(&registry, &ActionContext::for_query("q")),
            ["test.global", "test.query"]
        );
        assert_eq!(
            candidate_ids(&registry, &ActionContext::global()),
            ["test.global"]
        );
    }

    #[test]
    fn applies_to_is_consulted_only_for_clip_actions() {
        // A global action invoked while a clip happens to be selected is not
        // operating on that clip, so a `false` from its `applies_to` must not
        // remove it. Otherwise every global action would have to remember to
        // return `true` from a method that has nothing to do with it.
        let mut registry = Registry::new();
        registry
            .register(
                FakeAction::new("test.global", "Global")
                    .kind(ActionKind::Global)
                    .never_applies()
                    .arc(),
            )
            .unwrap();
        registry
            .register(FakeAction::new("test.clip", "Clip").never_applies().arc())
            .unwrap();

        assert_eq!(
            candidate_ids(&registry, &ctx(ClipKind::Text, "x")),
            ["test.global"]
        );
    }

    #[test]
    fn candidates_exclude_an_action_that_does_not_apply_to_the_clip() {
        // This is spec §5.2's smart type detection, and the only mechanism for
        // it in this module.
        let mut registry = Registry::new();
        registry
            .register(FakeAction::new("test.yes", "Applies").arc())
            .unwrap();
        registry
            .register(FakeAction::new("test.no", "Does not").never_applies().arc())
            .unwrap();

        let candidates = registry.candidates(&ctx(ClipKind::Text, "x"));

        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].id(), "test.yes");
    }

    #[test]
    fn running_an_unknown_id_reports_not_found_rather_than_doing_nothing() {
        // Spec §10: never a silent no-op.
        let registry = Registry::new();

        let err = block_on(registry.run("test.nope", &ctx(ClipKind::Text, "x")))
            .expect_err("an unknown id must be an error");

        assert_eq!(
            err,
            ActionError::NotFound {
                id: "test.nope".into()
            }
        );
    }

    #[test]
    fn running_an_action_whose_noun_is_missing_is_refused_and_says_which_noun() {
        // Reachable from the UI now that one palette offers all three kinds: the
        // list is rebuilt as you type, and an invoke can race the last keystroke.
        // So the message has to be actionable ("type something"), not just a
        // refusal.
        let mut registry = Registry::new();
        registry
            .register(
                FakeAction::new("test.query", "Query")
                    .kind(ActionKind::Query)
                    .arc(),
            )
            .unwrap();

        let err = block_on(registry.run("test.query", &ctx(ClipKind::Text, "x")))
            .expect_err("a query action must not run with nothing typed");

        assert_eq!(
            err,
            ActionError::MissingNoun {
                id: "test.query".into(),
                needs: "a typed query"
            }
        );

        // …and it runs once there is a query, on the very same clip context.
        let typed = ctx(ClipKind::Text, "x").with_query("something");
        assert!(block_on(registry.run("test.query", &typed)).is_ok());
    }

    #[test]
    fn running_an_action_that_does_not_apply_is_refused_even_by_id() {
        // The panel filters with `candidates`, but the id is also reachable
        // from the CLI and the URL scheme, so the check has to be at the
        // choke point rather than in the UI.
        let mut registry = Registry::new();
        registry
            .register(FakeAction::new("test.no", "Nope").never_applies().arc())
            .unwrap();

        let err = block_on(registry.run("test.no", &ctx(ClipKind::Json, "{}")))
            .expect_err("an inapplicable action must not run");

        assert_eq!(
            err,
            ActionError::NotApplicable {
                id: "test.no".into(),
                kind: "json"
            }
        );
    }

    #[test]
    fn an_action_whose_permission_is_not_granted_never_runs() {
        let mut registry = Registry::new();
        registry
            .register(
                FakeAction::new("test.shell", "Shell")
                    .needing(Permission::Shell)
                    .arc(),
            )
            .unwrap();

        let denied = ActionContext::for_clip(clip(ClipKind::Text, "x"), "x");
        let err = block_on(registry.run("test.shell", &denied))
            .expect_err("an ungranted permission must block execution");

        assert_eq!(
            err,
            ActionError::PermissionDenied {
                id: "test.shell".into(),
                needed: "shell".into()
            }
        );

        // …and the same action runs once the permission is granted, so the
        // check is a gate rather than a permanent refusal.
        let granted = denied.with_grants(Grants::none().grant(Permission::Shell));
        assert!(block_on(registry.run("test.shell", &granted)).is_ok());
    }

    #[test]
    fn the_permission_check_happens_before_the_action_runs() {
        // Asserted through an action that would record having run: a permission
        // check after `run` would be decoration.
        use std::sync::atomic::{AtomicBool, Ordering};

        struct Tattletale(Arc<AtomicBool>);

        #[async_trait]
        impl Action for Tattletale {
            fn id(&self) -> &str {
                "test.tattletale"
            }
            fn title(&self) -> &str {
                "Tattletale"
            }
            fn kind(&self) -> ActionKind {
                ActionKind::Clip
            }
            fn needs(&self) -> &[Permission] {
                &[Permission::Shell]
            }
            async fn run(&self, _ctx: &ActionContext) -> Result<ActionResult> {
                self.0.store(true, Ordering::SeqCst);
                Ok(ActionResult::None)
            }
        }

        let ran = Arc::new(AtomicBool::new(false));
        let mut registry = Registry::new();
        registry
            .register(Arc::new(Tattletale(ran.clone())))
            .unwrap();

        let _ = block_on(registry.run(
            "test.tattletale",
            &ActionContext::for_clip(clip(ClipKind::Text, "x"), "x"),
        ));

        assert!(!ran.load(Ordering::SeqCst), "run() was reached anyway");
    }

    // ── Errors ───────────────────────────────────────────────────────────

    #[test]
    fn an_input_error_never_echoes_the_text_it_rejected() {
        // "invalid base64: hunter2" is the natural error message and it puts a
        // password in a log line. Every real construction path is exercised
        // here rather than trusting the convention.
        let secret = "hunter2";

        let mut cases = vec![
            crate::actions::codec::decode_base64(secret).unwrap_err(),
            crate::actions::codec::decode_percent("hunter2-%FF").unwrap_err(),
        ];
        cases.push(crate::actions::json_fmt::pretty(secret).unwrap_err());
        cases.push(crate::actions::color::parse(secret).unwrap_err());

        for err in cases {
            let rendered = format!("{err} / {err:?}");
            assert!(
                !rendered.contains(secret),
                "the rejected input leaked into an error: {rendered}"
            );
        }
    }

    #[test]
    fn every_error_can_be_shown_to_the_user_as_a_toast() {
        // Spec §10: an action that fails must say so, not vanish.
        let err = ActionError::Input("not valid JSON".into());

        let ActionResult::Toast { message, variant } = err.to_toast() else {
            panic!("an error must render as a toast");
        };
        assert_eq!(message, "not valid JSON");
        assert_eq!(variant, ToastVariant::Error);
    }

    // ── Sources ──────────────────────────────────────────────────────────

    /// A source holding whatever a test hands it, granting whatever it is told to.
    struct FakeSource {
        actions: Arc<Vec<Arc<dyn Action>>>,
        grants: Grants,
    }

    impl FakeSource {
        fn new(actions: Vec<Arc<dyn Action>>, grants: Grants) -> Self {
            Self {
                actions: Arc::new(actions),
                grants,
            }
        }
    }

    impl ActionSource for FakeSource {
        fn candidates(&self, filter: &str) -> Arc<Vec<Arc<dyn Action>>> {
            if filter.is_empty() {
                return no_candidates();
            }
            self.actions.clone()
        }

        fn get(&self, id: &str) -> Option<Arc<dyn Action>> {
            self.actions.iter().find(|a| a.id() == id).cloned()
        }

        fn grants(&self) -> Grants {
            self.grants.clone()
        }
    }

    #[test]
    fn resolve_finds_a_source_action_the_registry_has_never_heard_of() {
        let registry = Registry::with_builtins();
        let source = FakeSource::new(
            vec![FakeAction::new("app.safari", "Safari")
                .kind(ActionKind::Global)
                .arc()],
            Grants::none().grant(Permission::Shell),
        );

        let resolved = resolve(&registry, &source, "app.safari").expect("not resolved");

        assert_eq!(resolved.action.title(), "Safari");
        assert!(resolved.grants.allows(&Permission::Shell));
    }

    #[test]
    fn resolve_prefers_the_registry_so_a_source_cannot_shadow_a_builtin() {
        // The registry is the audited compile-time table. Today app ids are
        // `app.<slug>` and cannot collide, but "the trusted list wins" must not
        // depend on a naming convention holding forever.
        let mut registry = Registry::new();
        registry
            .register(FakeAction::new("app.safari", "the real one").arc())
            .unwrap();
        let source = FakeSource::new(
            vec![FakeAction::new("app.safari", "the impostor").arc()],
            Grants::everything(),
        );

        let resolved = resolve(&registry, &source, "app.safari").unwrap();

        assert_eq!(resolved.action.title(), "the real one");
        assert!(
            !resolved.grants.allows(&Permission::Shell),
            "a registry action inherited a source's grants"
        );
    }

    #[test]
    fn a_registry_action_never_inherits_a_capability_granted_for_a_source() {
        // The failure this prevents: granting `Shell` in `ipc::commands` because a
        // launcher needs it, and thereby handing it to the next registry action that
        // declares `Shell` — `json.jq`, which runs an arbitrary binary over
        // clipboard content. Grants come from the *source*, so there is no context
        // in which one action's capability becomes another's.
        let mut registry = Registry::new();
        registry
            .register(
                FakeAction::new("json.jq", "Run a jq expression")
                    // Global so that the permission check is what refuses it, rather
                    // than the missing clip getting there first.
                    .kind(ActionKind::Global)
                    .needing(Permission::Shell)
                    .arc(),
            )
            .unwrap();
        let source = FakeSource::new(Vec::new(), Grants::none().grant(Permission::Shell));

        let resolved = resolve(&registry, &source, "json.jq").unwrap();
        let ctx = ActionContext::global().with_grants(resolved.grants);
        let result = block_on(run_checked(resolved.action.as_ref(), &ctx));

        assert!(
            matches!(result, Err(ActionError::PermissionDenied { .. })),
            "{result:?}"
        );
    }

    #[test]
    fn resolving_an_unknown_id_is_none_from_both_halves() {
        let source = FakeSource::new(Vec::new(), Grants::none());

        assert!(resolve(&Registry::with_builtins(), &source, "nope.nope").is_none());
    }

    #[test]
    fn the_empty_source_offers_nothing_so_rank_can_delegate_to_rank_all() {
        // `rank` is `rank_all` with `NoSource`, which is what keeps there from being
        // two ranking bodies that drift apart.
        assert!(NoSource.candidates("anything").is_empty());
        assert!(NoSource.get("app.safari").is_none());
        assert_eq!(NoSource.grants(), Grants::none());
    }

    #[test]
    fn the_empty_candidate_list_is_shared_rather_than_allocated_per_keystroke() {
        // A source with nothing to offer is the common case — an app catalogue
        // answers that for every empty filter — and this runs on the keystroke path.
        assert!(Arc::ptr_eq(&no_candidates(), &no_candidates()));
    }

    #[test]
    fn a_source_action_is_offered_only_when_the_context_supports_its_kind() {
        // `is_candidate` is applied to source candidates too. A source is not
        // trusted to have filtered correctly, because `run_checked` will apply the
        // same test anyway — and a row that is offered and then refuses itself is
        // worse than one that never appeared.
        let clip_only = FakeAction::new("app.thing", "Thing").arc();

        assert!(!is_candidate(clip_only.as_ref(), &ActionContext::global()));
        assert!(is_candidate(
            clip_only.as_ref(),
            &ActionContext::for_clip(clip(ClipKind::Text, "hello"), "hello")
        ));
    }

    #[test]
    fn a_permission_is_named_in_the_wire_form_the_spec_uses() {
        // `net:api.example.com`, not `Net("api.example.com")`. The string ends
        // up in a prompt a user reads.
        assert_eq!(
            permission_name(&Permission::Net("api.example.com".into())),
            "net:api.example.com"
        );
        assert_eq!(permission_name(&Permission::Fs("/tmp".into())), "fs:/tmp");
        assert_eq!(
            permission_name(&Permission::ClipboardWrite),
            "clipboard.write"
        );
    }
}
