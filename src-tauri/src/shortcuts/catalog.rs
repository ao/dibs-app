//! The user's Shortcuts library, cached — and the [`ActionSource`] that offers each shortcut as a
//! verb on a clip.
//!
//! ## Never on a keystroke
//!
//! Listing runs a process ([`super::run::Cli::list`]), so it never happens on the path a keystroke
//! takes. Every read here — [`Catalog::search`], [`ActionSource::candidates`] — reads the last
//! listing and does no I/O. A new listing is asked for by [`Catalog::refresh_if_stale`], which the
//! panel calls when it is shown: at most one listing runs at a time, it runs on a task of its own,
//! and the answer is published whole, so a search mid-refresh sees the old library or the new one
//! and never half of either.
//!
//! **Stale** is [`STALE_AFTER`] since the last listing that worked, or [`RETRY_AFTER`] since one
//! that failed — so a Mac where `shortcuts` is broken is not asked again on every panel open, and
//! one where it was briefly busy is asked again soon. The clock is [`Ticks`], so a test says how
//! much time passed instead of waiting for it.
//!
//! ## Two ways in, one library
//!
//! - **The field** (`super::Shortcuts`): rows in All and under `@shortcuts`, from
//!   [`Catalog::search`]; ↵ runs one with no input or with the field's text, and the output lands
//!   in the field's card.
//! - **A clip's verbs** (→ on a clip, the ⌘K panel): [`ShortcutVerbs`], an [`ActionSource`]. Each
//!   shortcut is [`RunOnClip`], a [`ActionKind::Clip`] verb — "Run “Translate” on this clip" — whose
//!   input is the clip's text and whose output is a new clip, the way every verb on a clip delivers
//!   text. It goes through `actions::run_checked`, so the registry's own checks hold: offered only
//!   where [`Action::applies_to`] says so — **never on a hidden clip** — and run only with the
//!   `Shell` grant this source gives its own actions and nothing else. And it runs **through the
//!   field's own service** (`super::Shortcuts::run_on_clip`): one of the [`super::MAX_LIVE`], the
//!   panel stepped aside for its dialogs, stopped when Dibs quits — none of which the verb had
//!   when it ran the tool itself (bug hunt 030, mini #5).

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use async_trait::async_trait;

use crate::actions::{self, Action, ActionContext, ActionError, ActionSource, Grants};
use crate::contracts::{ActionKind, ActionResult, Clip, Permission, ToastVariant};
use crate::shell::run::Control;

use super::list::{Listing, Shortcut};
use super::matching::{self, Match, Scope};
use super::run::{CliError, Ran, RunTrack};
use super::Shortcuts;

/// A listing this old is listed again when the panel next opens.
pub const STALE_AFTER: Duration = Duration::from_secs(5 * 60);

/// After a listing failed, how long before the next panel open tries again.
pub const RETRY_AFTER: Duration = Duration::from_secs(30);

/// How long a shortcut run from a clip's verbs may take. It has no card: its Stop is ⌘., in the ⌘K
/// panel while it is open and from any tab after (`super::Shortcuts::stop_verbs`) — a key the user
/// has to know, so a shortcut that waited on a dialog nobody saw still ends on its own after this.
/// The field's own runs have no deadline because the field's card shows their stop
/// (`super::Shortcuts::cancel`).
pub const VERB_DEADLINE: Duration = Duration::from_secs(120);

/// The id namespace: `shortcut.<UUID>`.
pub const NAMESPACE: &str = "shortcut";

/// A monotonic clock, so staleness can be tested without waiting.
pub trait Ticks: Send + Sync {
    /// Time since some fixed start.
    fn now(&self) -> Duration;
}

/// The process's own monotonic clock.
#[derive(Debug)]
pub struct Monotonic(Instant);

impl Default for Monotonic {
    fn default() -> Self {
        Self(Instant::now())
    }
}

impl Ticks for Monotonic {
    fn now(&self) -> Duration {
        self.0.elapsed()
    }
}

/// How the library is listed. The real one is the tool (`run::Cli`); the tests' are fakes.
#[async_trait]
pub trait Lister: Send + Sync {
    async fn list(&self) -> Result<Listing, CliError>;
}

/// How a shortcut is run. The real one is the tool (`run::Cli`).
#[async_trait]
pub trait Runs: Send + Sync {
    /// Run it, saying in `track` what quitting needs to end it without waiting.
    async fn run(&self, id: &str, input: Option<&str>, control: Arc<Control>, deadline: Option<Duration>, track: &RunTrack) -> Result<Ran, CliError>;

    /// Where runs keep their input, for the sweep at launch. `None` for a runner that keeps none.
    fn scratch_root(&self) -> Option<std::path::PathBuf> {
        None
    }
}

/// What the panel can say about the library.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, ts_rs::TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct ShortcutsStatus {
    /// `shortcuts.enabled`.
    pub enabled: bool,
    /// Shortcuts in the last listing.
    pub count: u32,
    /// A listing is running now.
    pub refreshing: bool,
    /// No listing has finished yet — the library is not empty, it is unknown.
    pub unlisted: bool,
    /// Why the last listing failed, when it did. The library shown is the one before it.
    pub error: Option<String>,
}

#[derive(Debug, Default)]
struct State {
    library: Arc<Vec<Shortcut>>,
    /// When the last listing that worked finished.
    listed_at: Option<Duration>,
    /// When the last listing that failed finished, and why.
    failed: Option<(Duration, String)>,
}

/// The cached library.
pub struct Catalog {
    state: RwLock<State>,
    refreshing: AtomicBool,
    listings: AtomicUsize,
    lister: Arc<dyn Lister>,
    ticks: Arc<dyn Ticks>,
    enabled: Arc<dyn Fn() -> bool + Send + Sync>,
}

impl Catalog {
    pub fn new(lister: Arc<dyn Lister>, ticks: Arc<dyn Ticks>, enabled: Arc<dyn Fn() -> bool + Send + Sync>) -> Self {
        Self {
            state: RwLock::new(State::default()),
            refreshing: AtomicBool::new(false),
            listings: AtomicUsize::new(0),
            lister,
            ticks,
            enabled,
        }
    }

    pub fn is_enabled(&self) -> bool {
        (self.enabled)()
    }

    /// The last library listed. No I/O.
    pub fn library(&self) -> Arc<Vec<Shortcut>> {
        self.state.read().unwrap().library.clone()
    }

    /// One shortcut by identifier, from the last listing — and only while Shortcuts are on. No I/O.
    pub fn shortcut(&self, id: &str) -> Option<Shortcut> {
        if !self.is_enabled() {
            return None;
        }
        self.library().iter().find(|s| s.id.eq_ignore_ascii_case(id)).cloned()
    }

    /// The shortcuts `query` names, for the field. No I/O.
    pub fn search(&self, query: &str, scope: Scope) -> Vec<Match> {
        if !self.is_enabled() {
            return Vec::new();
        }
        matching::matches(&self.library(), query, scope)
    }

    /// Whether the panel's next open should list again: never listed, or listed [`STALE_AFTER`]
    /// ago, or failed [`RETRY_AFTER`] ago — whichever finished last decides.
    pub fn is_stale(&self) -> bool {
        let now = self.ticks.now();
        let state = self.state.read().unwrap();
        let last_ok = state.listed_at;
        let last_failure = state.failed.as_ref().map(|(at, _)| *at);
        match (last_ok, last_failure) {
            (None, None) => true,
            (Some(ok), Some(failed)) if failed > ok => now.saturating_sub(failed) >= RETRY_AFTER,
            (None, Some(failed)) => now.saturating_sub(failed) >= RETRY_AFTER,
            (Some(ok), _) => now.saturating_sub(ok) >= STALE_AFTER,
        }
    }

    /// List again, on a task of its own, when the library is stale and no listing is running —
    /// and do nothing otherwise. Returns the task, for a caller (a test) that wants to wait.
    pub fn refresh_if_stale(self: &Arc<Self>) -> Option<tauri::async_runtime::JoinHandle<()>> {
        if !self.is_enabled() || !self.is_stale() {
            return None;
        }
        // One at a time: whoever flips this is the one that lists, and it flips back when done.
        if self.refreshing.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).is_err() {
            return None;
        }
        let catalog = self.clone();
        Some(tauri::async_runtime::spawn(async move {
            catalog.refresh().await;
            catalog.refreshing.store(false, Ordering::SeqCst);
        }))
    }

    /// One listing, now, published whole. The body of the task [`Self::refresh_if_stale`] starts;
    /// called on its own, it does not take the one-at-a-time flag, so it is for a caller that
    /// holds it.
    pub async fn refresh(&self) {
        self.listings.fetch_add(1, Ordering::SeqCst);
        let listed = self.lister.list().await;
        let now = self.ticks.now();
        let mut state = self.state.write().unwrap();
        match listed {
            Ok(listing) => {
                if listing.unread > 0 {
                    tracing::info!("shortcuts: {} line(s) of the listing were not shortcuts", listing.unread);
                }
                state.library = Arc::new(listing.shortcuts);
                state.listed_at = Some(now);
                state.failed = None;
            }
            Err(e) => {
                tracing::warn!("shortcuts: listing failed: {e}");
                state.failed = Some((now, e.to_string()));
            }
        }
    }

    /// How many listings have run — the bounded count the tests assert instead of a time.
    pub fn listings(&self) -> usize {
        self.listings.load(Ordering::SeqCst)
    }

    pub fn status(&self) -> ShortcutsStatus {
        let state = self.state.read().unwrap();
        ShortcutsStatus {
            enabled: self.is_enabled(),
            count: u32::try_from(state.library.len()).unwrap_or(u32::MAX),
            refreshing: self.refreshing.load(Ordering::SeqCst),
            unlisted: state.listed_at.is_none(),
            error: state.failed.as_ref().map(|(_, why)| why.clone()),
        }
    }

}

/// `shortcut.<UUID>`, and back.
pub fn action_id(shortcut_id: &str) -> String {
    format!("{NAMESPACE}.{shortcut_id}")
}

/// The identifier in an action id, when it is one of this source's.
pub fn shortcut_id(action_id: &str) -> Option<&str> {
    action_id.strip_prefix(NAMESPACE)?.strip_prefix('.')
}

/// The Shortcuts as verbs on a clip — for `list_actions` and `run_action`.
pub struct ShortcutVerbs(pub Arc<Shortcuts>);

impl ShortcutVerbs {
    fn verb(&self, shortcut: Shortcut) -> Arc<dyn Action> {
        Arc::new(RunOnClip::new(shortcut, self.0.clone()))
    }
}

impl ActionSource for ShortcutVerbs {
    /// The shortcuts the filter names, by All's own rule (`matching`): nothing for an empty filter,
    /// at most `ALL_CAP`. Clip verbs, so a context with no clip is offered none of them.
    fn candidates(&self, filter: &str) -> Arc<Vec<Arc<dyn Action>>> {
        let found = self.0.catalog().search(filter, Scope::All);
        if found.is_empty() {
            return actions::no_candidates();
        }
        // A verb takes the clip as its input, never the rest of the filter: the filter only named it.
        Arc::new(found.into_iter().map(|m| self.verb(m.shortcut)).collect())
    }

    fn get(&self, id: &str) -> Option<Arc<dyn Action>> {
        let shortcut = self.0.catalog().shortcut(shortcut_id(id)?)?;
        Some(self.verb(shortcut))
    }

    /// `Shell` for its own verbs, while Shortcuts are on — the grant `AppCatalog` gives a launch,
    /// for the same reason: a registry verb that one day declares `Shell` must not inherit it.
    fn grants(&self) -> Grants {
        if self.0.catalog().is_enabled() {
            Grants::none().grant(Permission::Shell)
        } else {
            Grants::none()
        }
    }
}

/// Two sources offered as one — the applications and the Shortcuts — for the ⌘K panel's ranked
/// list (`ipc::commands::list_actions`).
///
/// **It grants nothing**, on purpose: grants are per source (`ActionSource::grants`), and a union
/// would hand an application launch the Shortcuts' grant and a shortcut the launcher's. So the run
/// path never resolves through this — `run_action` resolves each source on its own — and anything
/// that tried would be refused, which is the direction to fail in.
pub struct Both<'a>(pub &'a dyn ActionSource, pub &'a dyn ActionSource);

impl ActionSource for Both<'_> {
    fn candidates(&self, filter: &str) -> Arc<Vec<Arc<dyn Action>>> {
        let (first, second) = (self.0.candidates(filter), self.1.candidates(filter));
        match (first.is_empty(), second.is_empty()) {
            (_, true) => first,
            (true, false) => second,
            (false, false) => Arc::new(first.iter().chain(second.iter()).cloned().collect()),
        }
    }

    fn get(&self, id: &str) -> Option<Arc<dyn Action>> {
        self.0.get(id).or_else(|| self.1.get(id))
    }

    fn grants(&self) -> Grants {
        Grants::none()
    }
}

/// "Run “Translate” on this clip": a shortcut as a verb on a clip.
pub struct RunOnClip {
    shortcut: Shortcut,
    id: String,
    title: String,
    shortcuts: Arc<Shortcuts>,
}

impl RunOnClip {
    fn new(shortcut: Shortcut, shortcuts: Arc<Shortcuts>) -> Self {
        let id = action_id(&shortcut.id);
        let title = format!("Run “{}” on this clip", shortcut.name);
        Self { shortcut, id, title, shortcuts }
    }
}

const NEEDS: &[Permission] = &[Permission::Shell];

#[async_trait]
impl Action for RunOnClip {
    fn id(&self) -> &str {
        &self.id
    }

    fn title(&self) -> &str {
        &self.title
    }

    fn keywords(&self) -> Vec<&str> {
        vec![self.shortcut.name.as_str(), "shortcut"]
    }

    fn kind(&self) -> ActionKind {
        ActionKind::Clip
    }

    fn needs(&self) -> &[Permission] {
        NEEDS
    }

    /// A clip with text — and **never a hidden one**: a shortcut can send what it is given
    /// anywhere a shortcut can, and its output would reach a new clip unless the provenance gate
    /// refused it (`tests/privacy.rs`). `run_checked` asks this on every run, not only when offering.
    fn applies_to(&self, clip: &Clip) -> bool {
        !crate::store::clips::is_secret(clip) && actions::carries_text(clip.kind)
    }

    async fn run(&self, ctx: &ActionContext) -> actions::Result<ActionResult> {
        let ran = self
            .shortcuts
            .run_on_clip(&self.shortcut, ctx.text())
            .await
            .map_err(|e| match e {
                super::ShortcutError::Stopped => ActionError::Failed(format!("“{}” was stopped.", self.shortcut.name)),
                e => ActionError::Failed(e.to_string()),
            })?;
        if ran.exit.killed {
            return Err(ActionError::Failed(format!("“{}” was stopped.", self.shortcut.name)));
        }
        if ran.exit.timed_out {
            return Err(ActionError::Failed(format!(
                "“{}” was still running after {} seconds and was stopped. Run it from the field to give it as long as it needs.",
                self.shortcut.name,
                VERB_DEADLINE.as_secs()
            )));
        }
        if !ran.exit.success() {
            let why = if ran.error.is_empty() { format!("it stopped {}", ran.exit.describe()) } else { ran.error };
            return Err(ActionError::Failed(format!("“{}” failed: {why}", self.shortcut.name)));
        }
        if ran.text.trim().is_empty() {
            return Ok(ActionResult::Toast {
                message: format!("“{}” ran. It gave nothing back.", self.shortcut.name),
                variant: ToastVariant::Info,
            });
        }
        Ok(ActionResult::NewClip { text: ran.text })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::actions::test_support::clip;
    use crate::contracts::ClipKind;
    use std::sync::Mutex;

    pub(crate) const ID_A: &str = "6BD27B46-3F85-4A42-B8B1-04781446C6A7";
    pub(crate) const ID_B: &str = "206F9CE9-1652-402F-9B08-7083A95D4513";

    /// A clock the test moves.
    #[derive(Default)]
    pub(crate) struct Clock(Mutex<Duration>);

    impl Clock {
        pub(crate) fn advance(&self, by: Duration) {
            *self.0.lock().unwrap() += by;
        }
    }

    impl Ticks for Clock {
        fn now(&self) -> Duration {
            *self.0.lock().unwrap()
        }
    }

    /// A lister that answers from a script of results, counting every call, and that can be held
    /// mid-listing to test what a search sees while one runs.
    #[derive(Default)]
    pub(crate) struct ScriptedLister {
        pub(crate) answers: Mutex<Vec<Result<Listing, CliError>>>,
        pub(crate) calls: AtomicUsize,
        pub(crate) gate: Option<Arc<tokio::sync::Semaphore>>,
    }

    #[async_trait]
    impl Lister for ScriptedLister {
        async fn list(&self) -> Result<Listing, CliError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if let Some(gate) = &self.gate {
                let _held = gate.acquire().await.unwrap();
            }
            let mut answers = self.answers.lock().unwrap();
            if answers.is_empty() {
                Ok(Listing::default())
            } else {
                answers.remove(0)
            }
        }
    }

    /// What a fake run was asked: the identifier, the input and the deadline.
    pub(crate) type Asked = Vec<(String, Option<String>, Option<Duration>)>;

    /// Runs nothing; records what it was asked.
    #[derive(Default)]
    pub(crate) struct RecordingRuns {
        pub(crate) asked: Mutex<Asked>,
        pub(crate) answer: Mutex<Option<Result<Ran, CliError>>>,
    }

    #[async_trait]
    impl Runs for RecordingRuns {
        async fn run(&self, id: &str, input: Option<&str>, _control: Arc<Control>, deadline: Option<Duration>, _track: &RunTrack) -> Result<Ran, CliError> {
            self.asked.lock().unwrap().push((id.to_owned(), input.map(str::to_owned), deadline));
            self.answer.lock().unwrap().clone().unwrap_or_else(|| Ok(ran("", 0)))
        }
    }

    /// A text clip with the one `meta` key that hides it — keyed on `META_SECRET_KEY`, so a rename
    /// cannot leave this building a clip that is not hidden and a test that passes for nothing.
    pub(crate) fn hidden_clip(text: &str) -> Clip {
        let mut hidden = clip(ClipKind::Text, text);
        hidden
            .meta
            .as_object_mut()
            .expect("the fixture's meta is an object")
            .insert(crate::store::clips::META_SECRET_KEY.to_owned(), serde_json::Value::Bool(true));
        assert!(crate::store::clips::is_secret(&hidden), "the fixture is not hidden");
        hidden
    }

    pub(crate) fn ran(text: &str, code: i32) -> Ran {
        Ran {
            text: text.to_owned(),
            total: text.len() as u64,
            exit: crate::shell::run::ShellExit { code: Some(code), ..Default::default() },
            error: if code == 0 { String::new() } else { "Error: it broke".to_owned() },
        }
    }

    pub(crate) fn listing(entries: &[(&str, &str)]) -> Listing {
        Listing {
            shortcuts: entries.iter().map(|(name, id)| Shortcut { name: (*name).into(), id: (*id).into() }).collect(),
            unread: 0,
        }
    }

    struct Harness {
        catalog: Arc<Catalog>,
        /// The Shortcuts as verbs, over [`Self::runs`] — as `run_action` resolves them.
        verbs: ShortcutVerbs,
        lister: Arc<ScriptedLister>,
        runs: Arc<RecordingRuns>,
        clock: Arc<Clock>,
        on: Arc<AtomicBool>,
    }

    fn harness(answers: Vec<Result<Listing, CliError>>) -> Harness {
        let lister = Arc::new(ScriptedLister { answers: Mutex::new(answers), ..Default::default() });
        let runs = Arc::new(RecordingRuns::default());
        let clock = Arc::new(Clock::default());
        let on = Arc::new(AtomicBool::new(true));
        let flag = on.clone();
        let catalog = Arc::new(Catalog::new(lister.clone(), clock.clone(), Arc::new(move || flag.load(Ordering::SeqCst))));
        let shortcuts = Arc::new(Shortcuts::new(catalog.clone(), runs.clone(), Arc::new(crate::agenda::NoPromptHost)));
        Harness { catalog, verbs: ShortcutVerbs(shortcuts), lister, runs, clock, on }
    }

    async fn refreshed(catalog: &Arc<Catalog>) {
        if let Some(task) = catalog.refresh_if_stale() {
            task.await.unwrap();
        }
    }

    #[tokio::test]
    async fn nothing_is_listed_until_the_panel_asks_and_then_once() {
        let h = harness(vec![Ok(listing(&[("Take a Break", ID_A)]))]);
        // Searching — the keystroke path — never lists.
        assert!(h.catalog.search("take", Scope::All).is_empty());
        assert_eq!(h.lister.calls.load(Ordering::SeqCst), 0);
        assert!(h.catalog.status().unlisted);
        refreshed(&h.catalog).await;
        assert_eq!(h.lister.calls.load(Ordering::SeqCst), 1);
        assert_eq!(h.catalog.search("take", Scope::All).len(), 1);
        // Fresh: another panel open lists nothing.
        assert!(h.catalog.refresh_if_stale().is_none());
        assert_eq!(h.catalog.listings(), 1);
    }

    #[tokio::test]
    async fn a_listing_goes_stale_after_five_minutes_and_is_listed_again_once() {
        let h = harness(vec![Ok(listing(&[("Old", ID_A)])), Ok(listing(&[("New", ID_B)]))]);
        refreshed(&h.catalog).await;
        h.clock.advance(STALE_AFTER - Duration::from_secs(1));
        assert!(!h.catalog.is_stale());
        assert!(h.catalog.refresh_if_stale().is_none());
        h.clock.advance(Duration::from_secs(2));
        assert!(h.catalog.is_stale());
        refreshed(&h.catalog).await;
        assert_eq!(h.catalog.listings(), 2);
        assert_eq!(h.catalog.library().iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["New"]);
    }

    #[tokio::test]
    async fn panel_opens_during_a_listing_start_no_second_one() {
        let gate = Arc::new(tokio::sync::Semaphore::new(0));
        let lister = Arc::new(ScriptedLister { gate: Some(gate.clone()), ..Default::default() });
        let catalog = Arc::new(Catalog::new(lister.clone(), Arc::new(Clock::default()), Arc::new(|| true)));
        let first = catalog.refresh_if_stale().expect("the first open lists");
        for _ in 0..50 {
            assert!(catalog.refresh_if_stale().is_none(), "a second listing started while one ran");
        }
        assert!(catalog.status().refreshing);
        gate.add_permits(1);
        first.await.unwrap();
        assert_eq!(lister.calls.load(Ordering::SeqCst), 1);
        assert!(!catalog.status().refreshing);
    }

    #[tokio::test]
    async fn a_failed_listing_keeps_the_library_says_why_and_is_retried_sooner() {
        let h = harness(vec![Ok(listing(&[("Kept", ID_A)])), Err(CliError::ListTimedOut(10)), Ok(listing(&[("Back", ID_B)]))]);
        refreshed(&h.catalog).await;
        h.clock.advance(STALE_AFTER + Duration::from_secs(1));
        refreshed(&h.catalog).await;
        let status = h.catalog.status();
        assert_eq!(status.error.as_deref(), Some("Shortcuts did not list your shortcuts within 10 seconds."));
        assert_eq!(status.count, 1, "a failure must not empty the library the user had");
        assert_eq!(h.catalog.search("kept", Scope::All).len(), 1);
        // Not on the very next open…
        assert!(h.catalog.refresh_if_stale().is_none());
        // …but after the shorter retry, not the full five minutes.
        h.clock.advance(RETRY_AFTER + Duration::from_secs(1));
        refreshed(&h.catalog).await;
        assert_eq!(h.catalog.listings(), 3);
        assert_eq!(h.catalog.status().error, None);
    }

    #[tokio::test]
    async fn with_shortcuts_off_nothing_is_listed_searched_offered_or_granted() {
        let h = harness(vec![Ok(listing(&[("Take a Break", ID_A)]))]);
        refreshed(&h.catalog).await;
        h.on.store(false, Ordering::SeqCst);
        h.clock.advance(STALE_AFTER * 2);
        assert!(h.catalog.refresh_if_stale().is_none());
        assert_eq!(h.catalog.listings(), 1);
        assert!(h.catalog.search("take", Scope::All).is_empty());
        assert!(h.catalog.search("", Scope::Scoped).is_empty());
        assert!(h.verbs.candidates("take").is_empty());
        assert!(h.verbs.get(&action_id(ID_A)).is_none());
        assert_eq!(h.verbs.grants(), Grants::none());
    }

    #[tokio::test]
    async fn a_shortcut_is_a_verb_on_a_text_clip_and_never_on_a_hidden_one() {
        let h = harness(vec![Ok(listing(&[("Translate", ID_A)]))]);
        refreshed(&h.catalog).await;
        let verbs = h.verbs.candidates("transl");
        assert_eq!(verbs.len(), 1);
        let verb = &verbs[0];
        assert_eq!(verb.id(), action_id(ID_A));
        assert_eq!(verb.kind(), ActionKind::Clip);
        assert!(verb.applies_to(&clip(ClipKind::Text, "bonjour")));
        assert!(!verb.applies_to(&clip(ClipKind::Image, "")), "an image has no text to hand a shortcut");
        let hidden = hidden_clip("hunter2");
        assert!(!verb.applies_to(&hidden), "a hidden clip was offered to a shortcut");
        assert!(h.verbs.candidates("").is_empty(), "an empty filter offers no shortcut, like an application");
    }

    #[tokio::test]
    async fn running_the_verb_goes_through_the_registrys_checks_and_its_output_is_a_new_clip() {
        let h = harness(vec![Ok(listing(&[("Translate", ID_A)]))]);
        refreshed(&h.catalog).await;
        *h.runs.answer.lock().unwrap() = Some(Ok(ran("bonjour", 0)));
        let verb = h.verbs.get(&action_id(ID_A)).unwrap();

        // Without the source's grant: refused, and nothing ran.
        let ungranted = ActionContext::for_clip(clip(ClipKind::Text, "hello"), "hello");
        assert!(matches!(actions::run_checked(verb.as_ref(), &ungranted).await, Err(ActionError::PermissionDenied { .. })));
        assert!(h.runs.asked.lock().unwrap().is_empty());

        let ctx = ActionContext::for_clip(clip(ClipKind::Text, "hello"), "hello").with_grants(h.verbs.grants());
        let result = actions::run_checked(verb.as_ref(), &ctx).await.unwrap();
        assert_eq!(result, ActionResult::NewClip { text: "bonjour".into() });
        let asked = h.runs.asked.lock().unwrap().clone();
        assert_eq!(asked, [(ID_A.to_owned(), Some("hello".to_owned()), Some(VERB_DEADLINE))]);
    }

    #[tokio::test]
    async fn a_hidden_clip_is_refused_by_the_run_path_too_and_nothing_runs() {
        let h = harness(vec![Ok(listing(&[("Translate", ID_A)]))]);
        refreshed(&h.catalog).await;
        let verb = h.verbs.get(&action_id(ID_A)).unwrap();
        let ctx = ActionContext::for_clip(hidden_clip("hunter2"), "hunter2").with_grants(h.verbs.grants());
        assert!(matches!(actions::run_checked(verb.as_ref(), &ctx).await, Err(ActionError::NotApplicable { .. })));
        assert!(h.runs.asked.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_verb_run_that_prints_nothing_says_so_and_one_that_fails_says_why() {
        let h = harness(vec![Ok(listing(&[("Quiet", ID_A)]))]);
        refreshed(&h.catalog).await;
        let verb = h.verbs.get(&action_id(ID_A)).unwrap();
        let ctx = || ActionContext::for_clip(clip(ClipKind::Text, "x"), "x").with_grants(h.verbs.grants());
        *h.runs.answer.lock().unwrap() = Some(Ok(ran("", 0)));
        match actions::run_checked(verb.as_ref(), &ctx()).await.unwrap() {
            ActionResult::Toast { message, .. } => assert!(message.contains("Quiet"), "{message}"),
            other => panic!("{other:?}"),
        }
        *h.runs.answer.lock().unwrap() = Some(Ok(ran("", 1)));
        match actions::run_checked(verb.as_ref(), &ctx()).await {
            Err(ActionError::Failed(message)) => assert!(message.contains("it broke"), "{message}"),
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn both_sources_offer_their_own_verbs_together_and_grant_nothing_between_them() {
        let h = harness(vec![Ok(listing(&[("Translate", ID_A)]))]);
        refreshed(&h.catalog).await;
        let none = actions::NoSource;
        let both = Both(&none, &h.verbs);
        assert_eq!(both.candidates("transl").len(), 1);
        assert_eq!(both.get(&action_id(ID_A)).map(|a| a.id().to_owned()), Some(action_id(ID_A)));
        assert_eq!(both.grants(), Grants::none(), "a union of grants is the leak per-source grants exist to stop");
        // Resolved through `Both`, the verb gets no grant and refuses — the safe way round.
        let resolved = actions::resolve(&actions::Registry::new(), &both, &action_id(ID_A)).unwrap();
        let ctx = ActionContext::for_clip(clip(ClipKind::Text, "x"), "x").with_grants(resolved.grants);
        assert!(matches!(actions::run_checked(resolved.action.as_ref(), &ctx).await, Err(ActionError::PermissionDenied { .. })));
    }

    #[test]
    fn an_action_id_and_its_identifier_round_trip_and_nothing_else_is_ours() {
        assert_eq!(shortcut_id(&action_id(ID_A)), Some(ID_A));
        assert_eq!(shortcut_id("app.safari"), None);
        assert_eq!(shortcut_id("shortcutx.abc"), None);
    }
}
