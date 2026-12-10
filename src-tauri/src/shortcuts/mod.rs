//! Apple Shortcuts from the field: listed, found by name, run on ↵, and their output pasted.
//!
//! ## What the user does
//!
//! - **Type the start of a shortcut's name** in All (`take`, `brea`) and it is a row, under the
//!   other results' sections, at most three of them (`matching`). `@shortcuts` lists the whole
//!   library, and the same rules narrow it.
//! - **↵ runs it.** With nothing after its name it is given no input; typed as its whole name and
//!   then text — `translate bonjour` — that text is its input. Its output comes back into the
//!   field's card, where ↵ pastes it and ⌘C copies it, as an answer does. ⌘. stops a run that is
//!   still going: a shortcut can wait on a question for as long as the user takes, so there is no
//!   timer, and the Stop is the user's.
//! - **On a clip, → lists the shortcuts as verbs** ("Run “Translate” on this clip"): the clip's
//!   text is the input and the output is a new clip, as with every verb on a clip. Never on a
//!   hidden clip (`catalog::RunOnClip`).
//!
//! ## The rules, and where each is kept
//!
//! | Rule | Where |
//! |---|---|
//! | Listing never runs on a keystroke; one at a time, off the keystroke path, cached | `catalog` |
//! | A shortcut runs by its identifier, never its name, with argv only | `list`, `run` |
//! | A minimal environment; input in a 0600 file in a 0700 folder that goes with the run | `run` |
//! | Only a shortcut the last listing found can be run from the field | [`Shortcuts::start`] |
//! | A hidden clip is never a shortcut's input | `catalog::RunOnClip::applies_to` (`tests/privacy.rs`) |
//! | Output is pasted from what Rust holds, by run id — never from text the webview sends | [`Shortcuts::output`] |
//! | `shortcuts.enabled` off: nothing listed, offered or run | every entry point |
//! | **Every run** — from the field or a clip's verbs — counts toward [`MAX_LIVE`], steps the panel aside for its dialogs, and can be stopped | [`Shortcuts::reserve`], [`Shortcuts::run_live`] |
//! | A verb's run is accepted from the clipboard panel's page alone, and its output never overwrites a newer copy | `deliver` |
//! | Quitting stops every run and takes its input with it; a launch sweeps what a crash left | [`Shortcuts::kill_all_now`], [`Shortcuts::new`] |

pub mod catalog;
pub mod commands;
pub mod deliver;
pub mod list;
pub mod matching;
pub mod run;

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::agenda::aside::Aside;
use crate::settings::Settings;
use crate::shell::run::Control;

use catalog::{Catalog, Runs};
use list::Shortcut;
use run::{CliError, Ran, RunTrack};

/// The setting. On by default: listing runs Apple's own tool and nothing leaves the Mac, and
/// nothing *runs* until the user presses ↵ on a shortcut they named.
pub const KEY_ENABLED: &str = "shortcuts.enabled";

/// Whether Shortcuts are on. `!= Some(false)`, so a settings file from before the key existed
/// reads as the schema's default, which is on.
pub fn enabled(settings: &Settings) -> bool {
    settings.get_bool(KEY_ENABLED) != Some(false)
}

/// How many runs may be live at once — from the field and from a clip's verbs together. Each is a
/// process; a held ↵ must not start a hundred.
pub const MAX_LIVE: usize = 4;

/// How many finished runs' output is kept for ↵ and ⌘C on the card.
pub const KEPT_OUTPUTS: usize = 8;

/// What the field hands a shortcut.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub enum ShortcutInput {
    /// Nothing: the shortcut was named and not given anything.
    None,
    /// What was typed after the shortcut's name (`matching::Match::input`).
    Text { text: String },
}

/// ↵ on a shortcut row.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct ShortcutRunRequest {
    /// The identifier the row carries.
    pub shortcut_id: String,
    pub input: ShortcutInput,
}

/// A run has started; its end arrives as [`ShortcutEvent::Finished`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct ShortcutStarted {
    pub run_id: String,
    pub name: String,
}

/// How a run ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub enum ShortcutRunState {
    /// It finished and said it succeeded.
    Done,
    /// It finished and said it failed, or could not be started.
    Failed,
    /// The user stopped it.
    Stopped,
}

/// What the card shows when a run ends.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct ShortcutOutcome {
    pub run_id: String,
    pub name: String,
    pub state: ShortcutRunState,
    /// What it printed, at most `run::OUTPUT_CAP` bytes. What ↵ pastes, through
    /// [`Shortcuts::output`] — the webview never sends this back.
    pub text: String,
    /// It printed more than `text` holds.
    pub truncated: bool,
    /// Everything it printed, in bytes.
    #[ts(type = "number")]
    pub total_bytes: u64,
    /// Why it failed, in a line: the tool's own words when it said any.
    pub message: Option<String>,
}

/// What a field run tells the panel, in order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(tag = "type", rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub enum ShortcutEvent {
    Finished { outcome: ShortcutOutcome },
}

/// Where a run's events go: a Tauri channel in the app, a recorder in a test.
pub type Sink = Arc<dyn Fn(ShortcutEvent) + Send + Sync>;

/// Why a field run did not start, or why its output cannot be had.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ShortcutError {
    #[error("Shortcuts are switched off in Settings › Shortcuts.")]
    Disabled,
    #[error("That shortcut is not in your library any more.")]
    NotListed,
    /// Every place taken. Said with how they end: ⌘. stops a field run, on its card, and runs on
    /// clips — which have no card — end on their own within [`catalog::VERB_DEADLINE`], or with ⌘.
    /// once no field run is going. Never "stop one first" with nothing on screen to stop.
    #[error("{}", too_many(*field))]
    TooMany {
        /// One of them is the field's, on its card.
        field: bool,
    },
    /// Stopped — with ⌘. — before it gave anything back.
    #[error("It was stopped.")]
    Stopped,
    #[error("That run is gone.")]
    NoSuchRun,
    #[error("That shortcut gave nothing back to paste.")]
    NothingToPaste,
    #[error("Dibs is quitting, so nothing more is run.")]
    Quitting,
    #[error("{0}")]
    Cli(#[from] CliError),
}

/// What [`ShortcutError::TooMany`] says.
fn too_many(field: bool) -> String {
    let deadline = catalog::VERB_DEADLINE.as_secs();
    if field {
        format!(
            "{MAX_LIVE} shortcuts are already running. ⌘. stops the one on the card; the ones running on clips end on their own within {deadline} seconds."
        )
    } else {
        format!("{MAX_LIVE} shortcuts are already running on clips. Each ends on its own within {deadline} seconds — or ⌘. stops them.")
    }
}

/// One run going now: its stop, what quitting needs to end it without waiting for it, and — for a
/// run on a clip — its shortcut's name, for ⌘. to say what it stopped.
#[derive(Debug, Default)]
struct Live {
    control: Arc<Control>,
    track: RunTrack,
    verb: Option<String>,
}

/// Every Shortcuts run, from the field and from a clip's verbs: the catalogue, the runs going now,
/// and the output of the last few field runs.
pub struct Shortcuts {
    catalog: Arc<Catalog>,
    runs: Arc<dyn Runs>,
    /// Steps the panel aside while a run could show a dialog — the same host the calendar's
    /// permission prompt uses (`agenda::aside`, `platform/macos/native/eventkit.rs`).
    host: Arc<dyn crate::agenda::PromptHost>,
    live: Mutex<HashMap<String, Arc<Live>>>,
    finished: Mutex<VecDeque<(String, String)>>,
    /// Set by [`Self::kill_all_now`]: nothing starts after it.
    quitting: AtomicBool,
}

/// A place among the [`MAX_LIVE`], given back when dropped — when the run ends, and when the task
/// holding it panics or is dropped, so a run that broke never keeps a place for good.
struct Ticket {
    shortcuts: Arc<Shortcuts>,
    run_id: String,
}

impl Drop for Ticket {
    fn drop(&mut self) {
        self.shortcuts.lock_live().remove(&self.run_id);
    }
}

/// Says a field run ended — and, if the task ends without saying it (a runner that panicked), says
/// it failed, so the card is never left "Running…" with nothing behind it.
struct Report {
    sink: Option<Sink>,
    run_id: String,
    name: String,
}

impl Report {
    fn send(mut self, outcome: ShortcutOutcome) {
        if let Some(sink) = self.sink.take() {
            sink(ShortcutEvent::Finished { outcome });
        }
    }
}

impl Drop for Report {
    fn drop(&mut self) {
        if let Some(sink) = self.sink.take() {
            sink(ShortcutEvent::Finished {
                outcome: ShortcutOutcome {
                    run_id: std::mem::take(&mut self.run_id),
                    name: std::mem::take(&mut self.name),
                    state: ShortcutRunState::Failed,
                    text: String::new(),
                    truncated: false,
                    total_bytes: 0,
                    message: Some("The shortcut stopped unexpectedly.".into()),
                },
            });
        }
    }
}

impl Shortcuts {
    /// The service — and, first, the folders a crash or a force quit left in the runs' scratch
    /// root swept away: each holds the text a shortcut was handed, a clip's whole text among them,
    /// and `clipboard.clearHistoryOnQuit` promised it would not outlive the session (bug hunt 030,
    /// mini #6). Here, before anything can start a run whose folder the sweep could meet.
    pub fn new(catalog: Arc<Catalog>, runs: Arc<dyn Runs>, host: Arc<dyn crate::agenda::PromptHost>) -> Self {
        if let Some(root) = runs.scratch_root() {
            let swept = run::sweep_scratch(&root);
            if swept > 0 {
                tracing::info!("shortcuts: removed {swept} run folder(s) a previous session left behind");
            }
        }
        Self {
            catalog,
            runs,
            host,
            live: Mutex::new(HashMap::new()),
            finished: Mutex::new(VecDeque::new()),
            quitting: AtomicBool::new(false),
        }
    }

    pub fn catalog(&self) -> &Arc<Catalog> {
        &self.catalog
    }

    fn lock_live(&self) -> std::sync::MutexGuard<'_, HashMap<String, Arc<Live>>> {
        self.live.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// A place among the [`MAX_LIVE`] for a run named `run_id` — a run on a clip of the shortcut
    /// `verb`, or a field run — or why there is none.
    fn reserve(self: &Arc<Self>, run_id: &str, verb: Option<&str>) -> Result<(Ticket, Arc<Live>), ShortcutError> {
        if self.quitting.load(Ordering::SeqCst) {
            return Err(ShortcutError::Quitting);
        }
        let live = Arc::new(Live { verb: verb.map(str::to_owned), ..Live::default() });
        {
            let mut all = self.lock_live();
            if all.len() >= MAX_LIVE {
                return Err(ShortcutError::TooMany { field: all.values().any(|run| run.verb.is_none()) });
            }
            all.insert(run_id.to_owned(), live.clone());
        }
        Ok((Ticket { shortcuts: self.clone(), run_id: run_id.to_owned() }, live))
    }

    /// One run, from either path: the panel steps aside for as long as the shortcut could ask
    /// anything, and comes back however the run ends (`agenda::aside::Aside`). `None` when it was
    /// stopped while the panel stepped aside — nothing was started, rather than started and ⌃C'd.
    async fn run_live(&self, live: &Live, id: &str, input: Option<&str>, deadline: Option<Duration>) -> Option<Result<Ran, CliError>> {
        // A shortcut can ask anything while it runs — "Choose from Menu", "Ask for Input" — and its
        // dialog is a layer-8 window of ShortcutsViewService (measured, 2026-10-28) under a panel
        // at 101. So the panel steps aside for the length of the run, and comes back when it ends.
        let aside = Aside::step(self.host.clone()).await;
        if live.control.kill_requested() || self.quitting.load(Ordering::SeqCst) {
            aside.back().await;
            return None;
        }
        let ran = self.runs.run(id, input, live.control.clone(), deadline, &live.track).await;
        aside.back().await;
        Some(ran)
    }

    /// Start a run of a shortcut the last listing found. Returns once it has started; its end
    /// goes to `sink`.
    pub async fn start(self: &Arc<Self>, request: ShortcutRunRequest, sink: Sink) -> Result<ShortcutStarted, ShortcutError> {
        if !self.catalog.is_enabled() {
            return Err(ShortcutError::Disabled);
        }
        // Only what the listing found: the webview names a shortcut by the identifier its row
        // carried, and an identifier the library does not hold — made up, or deleted since — runs
        // nothing. `Catalog::shortcut` is also what refuses anything that is not a UUID.
        let shortcut = self.catalog.shortcut(&request.shortcut_id).ok_or(ShortcutError::NotListed)?;
        let input = match request.input {
            ShortcutInput::None => None,
            // Blank is nothing: a file of spaces is not an input anyone typed.
            ShortcutInput::Text { text } if text.trim().is_empty() => None,
            ShortcutInput::Text { text } => {
                if text.len() > run::MAX_INPUT_BYTES {
                    return Err(ShortcutError::Cli(CliError::InputTooLarge(text.len())));
                }
                Some(text)
            }
        };
        let run_id = uuid::Uuid::now_v7().to_string();
        let (ticket, live) = self.reserve(&run_id, None)?;
        let started = ShortcutStarted { run_id: run_id.clone(), name: shortcut.name.clone() };
        let this = self.clone();
        tauri::async_runtime::spawn(async move {
            let report = Report { sink: Some(sink), run_id: run_id.clone(), name: shortcut.name.clone() };
            // No deadline (`run`'s module docs): the user's ⌘. is the stop.
            let outcome = match this.run_live(&live, &shortcut.id, input.as_deref(), None).await {
                Some(ran) => outcome(&run_id, &shortcut.name, ran),
                None => stopped(&run_id, &shortcut.name),
            };
            if outcome.state == ShortcutRunState::Done {
                let mut kept = this.finished.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                kept.push_back((run_id.clone(), outcome.text.clone()));
                while kept.len() > KEPT_OUTPUTS {
                    kept.pop_front();
                }
            }
            // Its place goes back before the card hears, so a ↵ the card answers finds it free.
            drop(ticket);
            report.send(outcome);
        });
        Ok(started)
    }

    /// A shortcut as a verb on a clip (`catalog::RunOnClip`): the clip's text in, what it printed
    /// out — through the same places, the same step aside and the same stop as a field run. It
    /// has [`catalog::VERB_DEADLINE`], because it has no card; ⌘. stops it ([`Self::stop_verbs`]).
    pub async fn run_on_clip(self: &Arc<Self>, shortcut: &Shortcut, text: &str) -> Result<Ran, ShortcutError> {
        if !self.catalog.is_enabled() {
            return Err(ShortcutError::Disabled);
        }
        if text.len() > run::MAX_INPUT_BYTES {
            return Err(ShortcutError::Cli(CliError::InputTooLarge(text.len())));
        }
        let run_id = uuid::Uuid::now_v7().to_string();
        let (ticket, live) = self.reserve(&run_id, Some(&shortcut.name))?;
        let ran = self.run_live(&live, &shortcut.id, Some(text), Some(catalog::VERB_DEADLINE)).await;
        drop(ticket);
        match ran {
            Some(ran) => Ok(ran?),
            None if self.quitting.load(Ordering::SeqCst) => Err(ShortcutError::Quitting),
            // ⌘. while the panel stepped aside: nothing was started.
            None => Err(ShortcutError::Stopped),
        }
    }

    /// Stop a run: ⌃C to its process group, escalating (`shell::run`).
    pub fn cancel(&self, run_id: &str) -> Result<(), ShortcutError> {
        let live = self.lock_live();
        let run = live.get(run_id).ok_or(ShortcutError::NoSuchRun)?;
        run.control.kill();
        Ok(())
    }

    /// Dibs is quitting: stop every run now, and take its input with it.
    ///
    /// `on_exit` runs with the async runtime on its way out, so a ⌃C that escalates on a timer
    /// (`shell::run`) would never get to SIGKILL, and a run's folder goes in its `Drop`, which a
    /// process that exits never reaches. So, as `shell::Shell::kill_all_now` does: SIGTERM to every
    /// group that started, a moment, SIGKILL — and each run's folder removed here, by name.
    pub fn kill_all_now(&self) {
        self.quitting.store(true, Ordering::SeqCst);
        let running: Vec<Arc<Live>> = self.lock_live().values().cloned().collect();
        for run in &running {
            run.control.kill();
        }
        let groups: Vec<i32> = running.iter().filter_map(|run| i32::try_from(run.track.pid()).ok()).filter(|pid| *pid > 0).collect();
        if !groups.is_empty() {
            for group in &groups {
                // SAFETY: plain integers; a group already gone answers ESRCH. The pid is cleared the
                // moment its run returns (`RunTrack`), so this never reaches a number since reused.
                unsafe {
                    libc::killpg(*group, libc::SIGTERM);
                }
            }
            std::thread::sleep(Duration::from_millis(150));
            for group in &groups {
                // SAFETY: as above.
                unsafe {
                    libc::killpg(*group, libc::SIGKILL);
                }
            }
        }
        for run in &running {
            if let Some(dir) = run.track.scratch() {
                if let Err(e) = std::fs::remove_dir_all(&dir) {
                    tracing::warn!("shortcuts: a run's folder could not be removed on quit: {e}");
                }
            }
        }
    }

    /// ⌘. with no field run going: stop every run on a clip — they have no card of their own to
    /// stop them from — and the names of the shortcuts stopped. ⌃C to each, escalating, as a field
    /// run's stop (`shell::run`).
    pub fn stop_verbs(&self) -> Vec<String> {
        let live = self.lock_live();
        let mut stopped = Vec::new();
        for run in live.values() {
            if let Some(name) = &run.verb {
                run.control.kill();
                stopped.push(name.clone());
            }
        }
        stopped.sort();
        stopped
    }

    /// Runs still going.
    pub fn live(&self) -> usize {
        self.lock_live().len()
    }

    /// The output of a finished run, for ↵ and ⌘C: what Rust kept, never what the webview drew.
    pub fn output(&self, run_id: &str) -> Result<String, ShortcutError> {
        let kept = self.finished.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let (_, text) = kept.iter().find(|(id, _)| id == run_id).ok_or(ShortcutError::NoSuchRun)?;
        if text.trim().is_empty() {
            return Err(ShortcutError::NothingToPaste);
        }
        Ok(text.clone())
    }
}

/// A run stopped before it started.
fn stopped(run_id: &str, name: &str) -> ShortcutOutcome {
    ShortcutOutcome {
        run_id: run_id.to_owned(),
        name: name.to_owned(),
        state: ShortcutRunState::Stopped,
        text: String::new(),
        truncated: false,
        total_bytes: 0,
        message: None,
    }
}

/// What the card is told about a run that ended.
///
/// **Stopped only when the stop reached it** (`ShellExit::killed`), never because ⌘. was pressed:
/// a ⌘. that races a run already done would otherwise throw its output away and call it stopped.
fn outcome(run_id: &str, name: &str, ran: Result<Ran, CliError>) -> ShortcutOutcome {
    let base = ShortcutOutcome { state: ShortcutRunState::Failed, ..stopped(run_id, name) };
    match ran {
        Err(e) => ShortcutOutcome { message: Some(e.to_string()), ..base },
        Ok(ran) if ran.exit.killed => ShortcutOutcome { state: ShortcutRunState::Stopped, ..base },
        Ok(ran) => {
            let truncated = ran.truncated();
            let failed = !ran.exit.success();
            let message = failed.then(|| if ran.error.is_empty() { format!("It stopped {}.", ran.exit.describe()) } else { ran.error.clone() });
            ShortcutOutcome {
                state: if failed { ShortcutRunState::Failed } else { ShortcutRunState::Done },
                text: ran.text,
                truncated,
                total_bytes: ran.total,
                message,
                ..base
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shortcuts::catalog::tests::{listing, ran, Clock, ScriptedLister, ID_A, ID_B};
    use crate::shortcuts::catalog::Runs;
    use crate::shortcuts::run::Ran;
    use async_trait::async_trait;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::time::Duration;

    /// Runs that end when the test says, or when stopped — counting how many are outstanding.
    #[derive(Default)]
    struct HeldRuns {
        release: tokio::sync::Notify,
        outstanding: AtomicUsize,
        most: AtomicUsize,
        asked: Mutex<crate::shortcuts::catalog::tests::Asked>,
        answer: Mutex<Option<Ran>>,
        /// The next run panics, as a bug in a runner would.
        panic_next: AtomicBool,
    }

    #[async_trait]
    impl Runs for HeldRuns {
        async fn run(&self, id: &str, input: Option<&str>, control: Arc<Control>, deadline: Option<Duration>, _track: &RunTrack) -> Result<Ran, CliError> {
            self.asked.lock().unwrap().push((id.to_owned(), input.map(str::to_owned), deadline));
            if self.panic_next.swap(false, Ordering::SeqCst) {
                panic!("the runner broke, as the test asked");
            }
            let now = self.outstanding.fetch_add(1, Ordering::SeqCst) + 1;
            self.most.fetch_max(now, Ordering::SeqCst);
            // Until released, or until a kill is asked for — checked a bounded number of times.
            let mut stopped = false;
            for _ in 0..10_000 {
                if control.kill_requested() {
                    stopped = true;
                    break;
                }
                tokio::select! {
                    _ = self.release.notified() => break,
                    _ = tokio::time::sleep(Duration::from_millis(1)) => {}
                }
            }
            self.outstanding.fetch_sub(1, Ordering::SeqCst);
            if stopped {
                let mut r = ran("", 0);
                r.exit.code = None;
                r.exit.signal = Some(libc::SIGINT);
                r.exit.killed = true;
                return Ok(r);
            }
            Ok(self.answer.lock().unwrap().clone().unwrap_or_else(|| ran("done", 0)))
        }
    }

    /// Counts the panel stepping aside and coming back, and whether a run was going between.
    #[derive(Default)]
    struct CountingHost {
        aside: AtomicUsize,
        back: AtomicUsize,
    }

    impl crate::agenda::PromptHost for CountingHost {
        fn before_prompt(&self) {
            self.aside.fetch_add(1, Ordering::SeqCst);
        }
        fn after_prompt(&self) {
            self.back.fetch_add(1, Ordering::SeqCst);
        }
    }

    struct Harness {
        shortcuts: Arc<Shortcuts>,
        runs: Arc<HeldRuns>,
        on: Arc<AtomicBool>,
        events: Arc<Mutex<Vec<ShortcutEvent>>>,
        host: Arc<CountingHost>,
    }

    async fn harness() -> Harness {
        let lister = Arc::new(ScriptedLister { answers: Mutex::new(vec![Ok(listing(&[("Translate", ID_A), ("Quiet", ID_B)]))]), ..Default::default() });
        let runs = Arc::new(HeldRuns::default());
        let on = Arc::new(AtomicBool::new(true));
        let flag = on.clone();
        let catalog = Arc::new(Catalog::new(lister, Arc::new(Clock::default()), Arc::new(move || flag.load(Ordering::SeqCst))));
        if let Some(task) = catalog.refresh_if_stale() {
            task.await.unwrap();
        }
        let host = Arc::new(CountingHost::default());
        Harness { shortcuts: Arc::new(Shortcuts::new(catalog, runs.clone(), host.clone())), runs, on, events: Arc::new(Mutex::new(Vec::new())), host }
    }

    fn sink(events: &Arc<Mutex<Vec<ShortcutEvent>>>) -> Sink {
        let events = events.clone();
        Arc::new(move |e| events.lock().unwrap().push(e))
    }

    fn request(id: &str, input: ShortcutInput) -> ShortcutRunRequest {
        ShortcutRunRequest { shortcut_id: id.to_owned(), input }
    }

    async fn finished(h: &Harness) -> ShortcutOutcome {
        for _ in 0..5_000 {
            if let Some(ShortcutEvent::Finished { outcome }) = h.events.lock().unwrap().last().cloned() {
                return outcome;
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        panic!("the run never finished");
    }

    #[tokio::test]
    async fn a_run_has_no_deadline_and_its_input_is_the_text_after_the_name() {
        let h = harness().await;
        let started = h.shortcuts.start(request(ID_A, ShortcutInput::Text { text: "bonjour".into() }), sink(&h.events)).await.unwrap();
        assert_eq!(started.name, "Translate");
        h.runs.release.notify_one();
        let outcome = finished(&h).await;
        assert_eq!(outcome.run_id, started.run_id);
        assert_eq!(outcome.state, ShortcutRunState::Done);
        assert_eq!(outcome.text, "done");
        assert_eq!(h.runs.asked.lock().unwrap().clone(), [(ID_A.to_owned(), Some("bonjour".to_owned()), None)]);
    }

    #[tokio::test]
    async fn the_panel_steps_aside_for_the_length_of_a_run_so_the_shortcuts_own_dialog_is_seen() {
        // Measured on this Mac, 2026-10-28: a shortcut's "Choose from Menu" is a layer-8 window of
        // ShortcutsViewService, and the panel is at 101 — so a shortcut that asks anything would
        // ask it behind the panel. Aside before the run starts, back once it has ended — however
        // it ends — and exactly once each.
        let h = harness().await;
        let started = h.shortcuts.start(request(ID_A, ShortcutInput::None), sink(&h.events)).await.unwrap();
        for _ in 0..1_000 {
            if h.runs.outstanding.load(Ordering::SeqCst) == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        assert_eq!(h.host.aside.load(Ordering::SeqCst), 1, "the run started with the panel in front of its dialogs");
        assert_eq!(h.host.back.load(Ordering::SeqCst), 0, "the panel came back while the shortcut could still ask");
        h.shortcuts.cancel(&started.run_id).unwrap();
        finished(&h).await;
        assert_eq!((h.host.aside.load(Ordering::SeqCst), h.host.back.load(Ordering::SeqCst)), (1, 1));

        // A run that fails puts it back too.
        h.events.lock().unwrap().clear();
        *h.runs.answer.lock().unwrap() = Some(ran("", 1));
        h.shortcuts.start(request(ID_A, ShortcutInput::None), sink(&h.events)).await.unwrap();
        h.runs.release.notify_one();
        finished(&h).await;
        assert_eq!((h.host.aside.load(Ordering::SeqCst), h.host.back.load(Ordering::SeqCst)), (2, 2));
    }

    #[tokio::test]
    async fn no_input_is_no_input_and_not_an_empty_file() {
        let h = harness().await;
        h.shortcuts.start(request(ID_A, ShortcutInput::None), sink(&h.events)).await.unwrap();
        h.runs.release.notify_one();
        finished(&h).await;
        assert_eq!(h.runs.asked.lock().unwrap()[0].1, None);
        // And blank text is no input either, rather than a file holding spaces.
        h.events.lock().unwrap().clear();
        h.shortcuts.start(request(ID_A, ShortcutInput::Text { text: "  ".into() }), sink(&h.events)).await.unwrap();
        h.runs.release.notify_one();
        finished(&h).await;
        assert_eq!(h.runs.asked.lock().unwrap()[1].1, None);
    }

    #[tokio::test]
    async fn only_a_shortcut_the_listing_found_can_be_run() {
        let h = harness().await;
        let unknown = "11111111-2222-4333-8444-555555555555";
        assert_eq!(h.shortcuts.start(request(unknown, ShortcutInput::None), sink(&h.events)).await, Err(ShortcutError::NotListed));
        assert_eq!(h.shortcuts.start(request("--help", ShortcutInput::None), sink(&h.events)).await, Err(ShortcutError::NotListed));
        assert!(h.runs.asked.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn with_shortcuts_off_nothing_runs() {
        let h = harness().await;
        h.on.store(false, Ordering::SeqCst);
        assert_eq!(h.shortcuts.start(request(ID_A, ShortcutInput::None), sink(&h.events)).await, Err(ShortcutError::Disabled));
        assert!(h.runs.asked.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn stopping_a_run_stops_it_and_says_it_was_stopped() {
        let h = harness().await;
        let started = h.shortcuts.start(request(ID_A, ShortcutInput::None), sink(&h.events)).await.unwrap();
        assert_eq!(h.shortcuts.live(), 1);
        h.shortcuts.cancel(&started.run_id).unwrap();
        let outcome = finished(&h).await;
        assert_eq!(outcome.state, ShortcutRunState::Stopped);
        assert_eq!(h.shortcuts.live(), 0, "a stopped run stayed live");
        assert_eq!(h.shortcuts.cancel(&started.run_id), Err(ShortcutError::NoSuchRun));
    }

    #[tokio::test]
    async fn no_more_than_four_run_at_once_however_often_return_is_pressed() {
        let h = harness().await;
        let mut started = 0;
        for _ in 0..20 {
            if h.shortcuts.start(request(ID_A, ShortcutInput::None), sink(&h.events)).await.is_ok() {
                started += 1;
            }
        }
        assert_eq!(started, MAX_LIVE);
        assert!(h.runs.most.load(Ordering::SeqCst) <= MAX_LIVE);
        for _ in 0..MAX_LIVE {
            h.runs.release.notify_one();
        }
    }

    #[tokio::test]
    async fn the_output_to_paste_is_what_rust_kept_by_run_id() {
        let h = harness().await;
        *h.runs.answer.lock().unwrap() = Some(ran("bonjour", 0));
        let started = h.shortcuts.start(request(ID_A, ShortcutInput::None), sink(&h.events)).await.unwrap();
        h.runs.release.notify_one();
        finished(&h).await;
        assert_eq!(h.shortcuts.output(&started.run_id).unwrap(), "bonjour");
        assert_eq!(h.shortcuts.output("not-a-run"), Err(ShortcutError::NoSuchRun));
    }

    #[tokio::test]
    async fn a_run_that_printed_nothing_has_nothing_to_paste_and_one_that_failed_says_why() {
        let h = harness().await;
        *h.runs.answer.lock().unwrap() = Some(ran("", 0));
        let quiet = h.shortcuts.start(request(ID_B, ShortcutInput::None), sink(&h.events)).await.unwrap();
        h.runs.release.notify_one();
        assert_eq!(finished(&h).await.state, ShortcutRunState::Done);
        assert_eq!(h.shortcuts.output(&quiet.run_id), Err(ShortcutError::NothingToPaste));

        h.events.lock().unwrap().clear();
        *h.runs.answer.lock().unwrap() = Some(ran("", 1));
        h.shortcuts.start(request(ID_B, ShortcutInput::None), sink(&h.events)).await.unwrap();
        h.runs.release.notify_one();
        let failed = finished(&h).await;
        assert_eq!(failed.state, ShortcutRunState::Failed);
        assert_eq!(failed.message.as_deref(), Some("Error: it broke"));
    }

    /// Release every held run, and wait — by count — until none is outstanding.
    async fn release_all(h: &Harness) {
        for _ in 0..10_000 {
            if h.runs.outstanding.load(Ordering::SeqCst) == 0 {
                return;
            }
            h.runs.release.notify_waiters();
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        panic!("held runs never ended");
    }

    async fn until(what: &str, mut done: impl FnMut() -> bool) {
        for _ in 0..10_000 {
            if done() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        panic!("never: {what}");
    }

    /// The shortcut `id` as a verb on a clip, from what `run_action` resolves verbs through.
    fn verb(h: &Harness, id: &str) -> (Arc<dyn crate::actions::Action>, crate::actions::Grants) {
        use crate::actions::ActionSource;
        let source = catalog::ShortcutVerbs(h.shortcuts.clone());
        (source.get(&catalog::action_id(id)).expect("the verb"), source.grants())
    }

    #[tokio::test]
    async fn twenty_verb_runs_at_once_run_no_more_than_four_and_each_steps_the_panel_aside() {
        use crate::actions::test_support::clip;
        use crate::contracts::ClipKind;
        let h = harness().await;
        let (action, grants) = verb(&h, ID_A);
        let mut runs = Vec::new();
        for _ in 0..20 {
            let action = action.clone();
            let ctx = crate::actions::ActionContext::for_clip(clip(ClipKind::Text, "hello"), "hello").with_grants(grants.clone());
            runs.push(tokio::spawn(async move { crate::actions::run_checked(action.as_ref(), &ctx).await }));
        }
        until("every verb run started or was refused", || {
            h.runs.outstanding.load(Ordering::SeqCst) + runs.iter().filter(|r| r.is_finished()).count() >= 20
                || h.runs.outstanding.load(Ordering::SeqCst) == MAX_LIVE
        })
        .await;
        release_all(&h).await;
        let mut refused = 0;
        for run in runs {
            if run.await.unwrap().is_err() {
                refused += 1;
            }
        }
        assert!(h.runs.most.load(Ordering::SeqCst) <= MAX_LIVE, "{} verb runs at once", h.runs.most.load(Ordering::SeqCst));
        assert_eq!(refused, 20 - MAX_LIVE);
        until("the panel came back for every run", || h.host.back.load(Ordering::SeqCst) == MAX_LIVE).await;
        assert_eq!(h.host.aside.load(Ordering::SeqCst), MAX_LIVE, "a verb run's dialog opened behind the panel");
    }

    /// `n` runs of `ID_A` on a clip, going until stopped.
    fn verb_runs(h: &Harness, n: usize) -> Vec<tokio::task::JoinHandle<crate::actions::Result<crate::contracts::ActionResult>>> {
        use crate::actions::test_support::clip;
        use crate::contracts::ClipKind;
        let (action, grants) = verb(h, ID_A);
        (0..n)
            .map(|_| {
                let action = action.clone();
                let ctx = crate::actions::ActionContext::for_clip(clip(ClipKind::Text, "hello"), "hello").with_grants(grants.clone());
                tokio::spawn(async move { crate::actions::run_checked(action.as_ref(), &ctx).await })
            })
            .collect()
    }

    #[tokio::test]
    async fn four_runs_on_clips_are_said_to_end_on_their_own_and_command_period_stops_them() {
        // "Stop one first" with nothing on screen to stop: a run on a clip has no card.
        let h = harness().await;
        let runs = verb_runs(&h, MAX_LIVE);
        until("four runs on clips going", || h.runs.outstanding.load(Ordering::SeqCst) == MAX_LIVE).await;
        let refused = h.shortcuts.start(request(ID_B, ShortcutInput::None), sink(&h.events)).await.unwrap_err().to_string();
        assert!(!refused.contains("Stop one first"), "{refused}");
        assert!(refused.contains("120 seconds") && refused.contains("⌘."), "the refusal does not say how they end: {refused}");
        // ⌘. in the panel, with no field run going: each run on a clip is stopped, and says so.
        assert_eq!(h.shortcuts.stop_verbs(), vec!["Translate".to_owned(); MAX_LIVE]);
        for run in runs {
            let said = run.await.unwrap().unwrap_err().to_string();
            assert!(said.contains("was stopped"), "{said}");
        }
        until("every place given back", || h.shortcuts.live() == 0).await;
    }

    #[tokio::test]
    async fn with_a_field_run_among_the_four_the_refusal_names_its_stop() {
        let h = harness().await;
        h.shortcuts.start(request(ID_B, ShortcutInput::None), sink(&h.events)).await.unwrap();
        let runs = verb_runs(&h, MAX_LIVE - 1);
        until("four going", || h.runs.outstanding.load(Ordering::SeqCst) == MAX_LIVE).await;
        let (action, grants) = verb(&h, ID_A);
        let ctx = crate::actions::ActionContext::for_clip(crate::actions::test_support::clip(crate::contracts::ClipKind::Text, "x"), "x").with_grants(grants);
        let refused = crate::actions::run_checked(action.as_ref(), &ctx).await.unwrap_err().to_string();
        assert!(refused.contains("⌘.") && refused.contains("card"), "{refused}");
        // ⌘. stops the field's own run first — the runs on clips are not its to stop.
        assert!(h.shortcuts.stop_verbs().len() == MAX_LIVE - 1);
        for run in runs {
            let _ = run.await;
        }
        release_all(&h).await;
    }

    #[tokio::test]
    async fn quitting_stops_every_run_at_once() {
        let h = harness().await;
        h.shortcuts.start(request(ID_A, ShortcutInput::None), sink(&h.events)).await.unwrap();
        h.shortcuts.start(request(ID_B, ShortcutInput::None), sink(&h.events)).await.unwrap();
        until("both runs started", || h.runs.outstanding.load(Ordering::SeqCst) == 2).await;
        h.shortcuts.kill_all_now();
        until("both runs ended", || h.events.lock().unwrap().len() == 2).await;
        for event in h.events.lock().unwrap().iter() {
            let ShortcutEvent::Finished { outcome } = event;
            assert_eq!(outcome.state, ShortcutRunState::Stopped);
        }
        assert_eq!(h.shortcuts.live(), 0);
    }

    #[tokio::test]
    async fn a_run_that_panics_still_puts_the_panel_back_frees_its_place_and_says_it_failed() {
        let h = harness().await;
        h.runs.panic_next.store(true, Ordering::SeqCst);
        h.shortcuts.start(request(ID_A, ShortcutInput::None), sink(&h.events)).await.unwrap();
        let outcome = finished(&h).await;
        assert_eq!(outcome.state, ShortcutRunState::Failed);
        until("the panel came back", || h.host.back.load(Ordering::SeqCst) == 1).await;
        assert_eq!(h.host.aside.load(Ordering::SeqCst), 1);
        assert_eq!(h.shortcuts.live(), 0, "a run that panicked kept its place among the four");
    }

    /// A panel that takes its time stepping aside, so a stop can land while it does.
    #[derive(Default)]
    struct SlowHost {
        stepping: AtomicBool,
        go: std::sync::Mutex<bool>,
        went: std::sync::Condvar,
    }

    impl crate::agenda::PromptHost for SlowHost {
        fn before_prompt(&self) {
            self.stepping.store(true, Ordering::SeqCst);
            let mut go = self.go.lock().unwrap();
            while !*go {
                go = self.went.wait(go).unwrap();
            }
        }
        fn after_prompt(&self) {}
    }

    #[tokio::test]
    async fn a_stop_pressed_while_the_panel_steps_aside_runs_nothing() {
        let h = harness().await;
        let host = Arc::new(SlowHost::default());
        let shortcuts = Arc::new(Shortcuts::new(h.shortcuts.catalog().clone(), h.runs.clone(), host.clone()));
        let started = shortcuts.start(request(ID_A, ShortcutInput::None), sink(&h.events)).await.unwrap();
        until("the panel began to step aside", || host.stepping.load(Ordering::SeqCst)).await;
        shortcuts.cancel(&started.run_id).unwrap();
        *host.go.lock().unwrap() = true;
        host.went.notify_all();
        assert_eq!(finished(&h).await.state, ShortcutRunState::Stopped);
        assert!(h.runs.asked.lock().unwrap().is_empty(), "a run stopped before it started was started anyway");
    }

    #[test]
    fn a_stop_that_lands_after_the_run_finished_keeps_what_it_gave_back() {
        // ⌘. was pressed — and the run had already exited, so the stop never reached it.
        let outcome = outcome("r", "Translate", Ok(ran("bonjour", 0)));
        assert_eq!((outcome.state, outcome.text.as_str()), (ShortcutRunState::Done, "bonjour"));
    }

    #[tokio::test]
    async fn only_the_last_few_outputs_are_kept() {
        let h = harness().await;
        let mut ids = Vec::new();
        for i in 0..KEPT_OUTPUTS + 3 {
            *h.runs.answer.lock().unwrap() = Some(ran(&format!("out {i}"), 0));
            h.events.lock().unwrap().clear();
            ids.push(h.shortcuts.start(request(ID_A, ShortcutInput::None), sink(&h.events)).await.unwrap().run_id);
            h.runs.release.notify_one();
            finished(&h).await;
        }
        assert_eq!(h.shortcuts.output(&ids[0]), Err(ShortcutError::NoSuchRun));
        assert_eq!(h.shortcuts.output(ids.last().unwrap()).unwrap(), format!("out {}", KEPT_OUTPUTS + 2));
    }
}
