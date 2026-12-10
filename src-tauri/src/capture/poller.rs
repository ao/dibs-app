//! The `changeCount` poller — spec §7.1, §15.5.12.
//!
//! macOS exposes no notification for pasteboard changes, so the only way to
//! notice a copy is to ask. `NSPasteboard.changeCount` is a monotonic counter
//! that is cheap enough to read five times a second, and reading it touches no
//! pasteboard *data* — which is what makes polling compatible with the privacy
//! gate rather than a way around it.
//!
//! Three requirements shape this loop, and each one is a real bug report:
//!
//! - **Idle cost is a budget** (§15.5.12, Maccy #993/#934). A fixed 200 ms tick
//!   forever is a laptop battery complaint. The interval doubles once the
//!   clipboard has been still for a while, up to [`DEFAULT_IDLE_INTERVAL`], and
//!   snaps back to 200 ms the moment anything happens — including the user
//!   merely switching apps, which is the best available signal that a copy is
//!   about to arrive. The ceiling is low on purpose: two copies inside one tick
//!   are one copy to a poller, so the slowest tick is the shortest gap between
//!   two copies that can lose the first.
//! - **One bad iteration must not end capture.** A panic inside a capture would
//!   otherwise silently stop the clipboard manager for the rest of the session,
//!   and the user's only symptom is that Dibs "stopped working" with nothing
//!   in the log.
//! - **Pausing must be real.** "Turn off temporarily" (Maccy's own feature, and
//!   the tray's escape hatch) has to mean the pasteboard is not touched at all,
//!   and that a copy made while paused is not captured retroactively when
//!   capture resumes.

use crate::platform::{Clipboard, FocusedApp};
use std::fmt;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Notify;

/// Spec §7.1: "Poll `changeCount` at 200ms."
pub const DEFAULT_INTERVAL: Duration = Duration::from_millis(200);

/// The ceiling the backoff climbs to: 500 ms, Maccy's fixed interval
/// (`clipboardCheckInterval`, default 0.5 s).
///
/// It was two seconds, on the argument that the app switch which almost always
/// precedes a copy would reset it. It does not for two copies in the *same* app,
/// and an app switch is itself only seen at a poll: after a quiet spell, two
/// copies a second apart lost the first about half the time, because the poll
/// that would have seen it fell after the second had replaced it on the
/// pasteboard. A clipboard manager that drops a copy is the one failure it exists
/// to prevent, so that outranks the idle budget the backoff was for. What twice a
/// second costs on battery has not been measured here; a `changeCount` read touches
/// no pasteboard data, and the backoff from 200 ms still exists. Copies closer
/// together than this can still collapse into the later one — polling has no
/// better floor, because macOS has no change notification — so the ceiling is held
/// to the gap a person leaves between two deliberate copies.
pub const DEFAULT_IDLE_INTERVAL: Duration = Duration::from_millis(500);

/// How often a paused loop wakes: every two seconds, as the whole idle loop did
/// before [`DEFAULT_IDLE_INTERVAL`] came down to 500 ms.
///
/// A paused loop reads no pasteboard, so the ceiling's reason does not apply to it,
/// and it is the state a user leaves capture in for hours. It wakes at all only to
/// ask the external pause (the tray's and Settings' switch, `pause_when`), so a
/// resume made there is seen within this — as it was. [`PollerHandle::resume`] and
/// [`PollerHandle::stop`] wake it at once.
pub const DEFAULT_PAUSED_INTERVAL: Duration = Duration::from_secs(2);

/// Polls of stillness before backing off: 50 × 200 ms ≈ 10 seconds. Short
/// enough to matter while reading, long enough that ordinary pauses in typing
/// never leave the base interval.
pub const DEFAULT_BACKOFF_AFTER: u32 = 50;

/// How the loop is timed, and how it can be paused from outside.
///
/// Intervals are injected rather than read from settings so the backoff is
/// testable in milliseconds instead of minutes — the behaviour under test is the
/// *shape* of the curve, not the constants.
#[derive(Clone)]
pub struct PollerConfig {
    /// The tick while the clipboard is active.
    pub base_interval: Duration,
    /// The slowest the loop ticks while capturing.
    pub idle_interval: Duration,
    /// The tick while paused, when no pasteboard is read ([`DEFAULT_PAUSED_INTERVAL`]).
    pub paused_interval: Duration,
    /// Consecutive unchanged polls before the interval starts doubling.
    pub backoff_after: u32,
    /// Consulted every tick. While it returns `true` the loop neither reads
    /// `change_count` nor calls the callback.
    ///
    /// This exists so `capture/` never has to know that a menu bar exists: the
    /// tray owns a global pause flag, and this is the seam that lets the poller
    /// respect it without importing it.
    externally_paused: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    /// A baseline handed over by the process this one replaced, instead of "now".
    ///
    /// See [`PollerConfig::resume_from`] and `instance.rs`.
    resume_from: Option<u64>,
}

impl Default for PollerConfig {
    fn default() -> Self {
        Self {
            base_interval: DEFAULT_INTERVAL,
            idle_interval: DEFAULT_IDLE_INTERVAL,
            paused_interval: DEFAULT_PAUSED_INTERVAL,
            backoff_after: DEFAULT_BACKOFF_AFTER,
            externally_paused: None,
            resume_from: None,
        }
    }
}

impl fmt::Debug for PollerConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PollerConfig")
            .field("base_interval", &self.base_interval)
            .field("idle_interval", &self.idle_interval)
            .field("paused_interval", &self.paused_interval)
            .field("backoff_after", &self.backoff_after)
            .field("externally_paused", &self.externally_paused.is_some())
            .field("resume_from", &self.resume_from)
            .finish()
    }
}

impl PollerConfig {
    /// Short intervals for tests, and for anyone who wants a different curve. A paused
    /// loop ticks at `idle`.
    pub fn with_intervals(base: Duration, idle: Duration, backoff_after: u32) -> Self {
        Self {
            base_interval: base,
            idle_interval: idle,
            paused_interval: idle,
            backoff_after,
            externally_paused: None,
            resume_from: None,
        }
    }

    /// Consult `f` before every poll — e.g. `|| crate::tray::is_paused()`.
    ///
    /// Composes with [`PollerHandle::pause`]: either being true pauses capture,
    /// which is what lets the tray, the CLI and a caller-held handle all have a
    /// say without coordinating.
    #[must_use]
    pub fn pause_when(mut self, f: impl Fn() -> bool + Send + Sync + 'static) -> Self {
        self.externally_paused = Some(Arc::new(f));
        self
    }

    /// Start from the pasteboard state a predecessor last processed, rather than from now.
    ///
    /// Only ever set when `instance.rs` relaunched into this build. The predecessor stopped
    /// capturing, so a copy made between its last tick and this process's first is already on
    /// the pasteboard — and an ordinary start ignores what is there at launch (see [`start`]).
    /// With this, the first tick sees any different count, above or below, and captures it through
    /// the normal privacy and dedup path. `None` is the ordinary cold start.
    #[must_use]
    pub fn resume_from(mut self, handed_over: Option<u64>) -> Self {
        self.resume_from = handed_over;
        self
    }
}

/// The `changeCount` the loop starts from: a predecessor's last processed count when this is a
/// relaunch handover, and the current pasteboard count on an ordinary cold start.
///
/// A pasteboard-server restart can make the handed-over count larger than the current one. That is
/// still a change under decision 1: adopting `now` would drop a copy made during the relaunch gap,
/// while keeping the handover sends it through the normal privacy and dedup path.
pub fn initial_baseline(handed_over: Option<u64>, now: u64) -> u64 {
    handed_over.unwrap_or(now)
}

/// One changed pasteboard state, named without reading its bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CounterObservation {
    pub count: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CounterStep {
    Still,
    Capture,
    Rebaseline,
}

/// Decide one pasteboard observation without reading data. Every active counter change takes the
/// same capture path; only equality is stillness.
fn counter_step(last: u64, current: u64) -> CounterStep {
    if current == last {
        CounterStep::Still
    } else {
        CounterStep::Capture
    }
}

/// The pasteboard decision. Effects stay outside: this state only says whether one observation is
/// stillness, a copy, or the first baseline after an explicit pause.
#[derive(Debug, Clone, Copy)]
struct PollObservations {
    last_change: u64,
    needs_baseline: bool,
}

impl PollObservations {
    fn new(last_change: u64) -> Self {
        Self {
            last_change,
            needs_baseline: false,
        }
    }

    fn pause(&mut self) {
        self.needs_baseline = true;
    }

    fn observe(&mut self, count: u64) -> CounterStep {
        // An explicit pause means "do not record what I do next", so it adopts even a changed
        // count. Outside that user-requested boundary, capture wins over guessing at a reset.
        let step = if self.needs_baseline {
            CounterStep::Rebaseline
        } else {
            counter_step(self.last_change, count)
        };
        self.needs_baseline = false;
        if step != CounterStep::Still {
            self.last_change = count;
        }
        step
    }
}

/// State shared between the loop and its handle. All of it is atomic rather
/// than behind a lock, because the loop must never block on a caller and a
/// caller must never block on the loop.
struct Shared {
    paused: AtomicBool,
    /// Set from the moment the loop wakes until it goes back to sleep — so while it is
    /// deciding whether to poll and while a capture runs. Set *before* the loop reads
    /// `paused`, which is what lets [`PollerHandle::pause_and_settle`] promise that no
    /// capture starts after it returns: either the loop saw the pause, or the settle sees
    /// it busy and waits.
    busy: AtomicBool,
    stopped: AtomicBool,
    finished: AtomicBool,
    polls: AtomicU64,
    captures: AtomicU64,
    interval_ms: AtomicU64,
    /// The last `changeCount` the loop *processed* — captured, skipped as our own write, or
    /// adopted as a baseline. What a predecessor hands its successor (`instance.rs`).
    last_change: AtomicU64,
    /// Wakes the loop out of its sleep so `resume` and `stop` take effect
    /// immediately instead of after up to a full idle interval.
    wake: Notify,
}

/// A running poller.
///
/// Dropping this does **not** stop the loop — a `let _ = start(...)` that
/// silently disabled clipboard capture would be a much nastier bug than a task
/// that outlives its handle. Keep it (`app.manage(handle)`) so pause, resume and
/// stop remain reachable.
pub struct PollerHandle {
    shared: Arc<Shared>,
}

impl PollerHandle {
    /// Stop capturing without ending the loop.
    ///
    /// The loop keeps ticking at its idle interval but touches neither the
    /// pasteboard nor the callback, so "paused" costs almost nothing and
    /// resumes instantly.
    pub fn pause(&self) {
        self.shared.paused.store(true, Ordering::SeqCst);
        self.shared.wake.notify_one();
    }

    /// Resume capturing.
    ///
    /// The first poll after resuming re-reads `change_count` as a new baseline
    /// *without* capturing, so a copy made while paused is not recorded
    /// retroactively. Pausing means "do not record what I do next", and a
    /// pause that captured everything the moment it lifted would be worse than
    /// no pause at all.
    pub fn resume(&self) {
        self.shared.paused.store(false, Ordering::SeqCst);
        self.shared.wake.notify_one();
    }

    /// Pause, then wait until no capture is running — so that when this returns, nothing
    /// will be recorded until [`Self::resume`]. `false` if `timeout` passed first.
    ///
    /// [`Self::pause`] alone only stops the *next* poll: a capture already past its pause
    /// check finishes and writes. That is harmless for a user's pause and fatal for
    /// `clipboard.clearHistoryOnQuit`, where a copy written between the erase and the exit
    /// is the one clip that survives "clear on quit".
    ///
    /// Blocks the calling thread; the loop runs on the async runtime, so call it from a
    /// command or a menu handler, never from inside a task on a single-threaded runtime.
    pub fn pause_and_settle(&self, timeout: std::time::Duration) -> bool {
        self.pause();
        let deadline = std::time::Instant::now() + timeout;
        while self.shared.busy.load(Ordering::SeqCst) {
            if std::time::Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        true
    }

    /// End the loop. Idempotent, and the task exits at its next wake.
    pub fn stop(&self) {
        self.shared.stopped.store(true, Ordering::SeqCst);
        self.shared.wake.notify_one();
    }

    pub fn is_paused(&self) -> bool {
        self.shared.paused.load(Ordering::SeqCst)
    }

    /// Whether the loop has actually exited, as opposed to having been asked to.
    pub fn has_finished(&self) -> bool {
        self.shared.finished.load(Ordering::SeqCst)
    }

    /// Polls taken. Skipped ticks (paused) do not count, which is what makes
    /// this an assertion about work done rather than time passed.
    pub fn polls(&self) -> u64 {
        self.shared.polls.load(Ordering::SeqCst)
    }

    /// Times the callback has been invoked — i.e. clipboard changes seen.
    pub fn captures(&self) -> u64 {
        self.shared.captures.load(Ordering::SeqCst)
    }

    /// The interval currently in effect. Exposed so the backoff is observable:
    /// a battery budget that cannot be asserted on is a comment, not a
    /// requirement.
    pub fn current_interval(&self) -> Duration {
        Duration::from_millis(self.shared.interval_ms.load(Ordering::SeqCst))
    }

    /// The last pasteboard state the loop processed. Read it after [`Self::has_finished`] to
    /// know exactly where capture stopped.
    pub fn last_change_count(&self) -> u64 {
        self.shared.last_change.load(Ordering::SeqCst)
    }
}

/// Start polling. Returns immediately; the loop runs on its own tokio task.
///
/// `on_change` is called once per observed `change_count` change, with that count — in practice [`capture_change`](crate::capture::capture_change) or
/// [`capture_observed_change`](crate::capture::capture_observed_change) plus the event emit. It
/// runs inline on the poller's task, so it should stay short (a SQLite insert is
/// fine); the poller has its own task precisely so that a few milliseconds of
/// blocking work cannot delay anything else.
///
/// And with the capture's turn with Dibs's own writes, already begun
/// ([`self_write::begin_capture`](crate::self_write::begin_capture)): the poll takes it
/// before it reads the count, so no paste can begin between this poll seeing a copy and
/// the capture reading it — a paste there would overwrite the copy unread, and the next
/// poll would skip its count as Dibs's, so the copy would be lost for good. One guard,
/// handed on rather than a second taken inside the callback: between two, a waiting
/// paste could win. The callback ends it — `capture_change` drops it once its re-check
/// has passed, before any store work, so a paste never waits on SQLite — and a callback
/// that does not, ends it when it returns.
///
/// The count is passed because the pasteboard can move again while the capture runs,
/// and the capture must record the state this poll saw or nothing: a capture that
/// read whatever was there by the time it got to it would store a later copy under
/// the earlier copy's privacy verdict, and the next poll would record that later copy
/// a second time.
///
/// `focused_app`, when supplied, is used only to reset the backoff on an app
/// switch (§15.5.12). It is optional because platforms that cannot report the
/// frontmost app should still get a working poller, just a slightly less
/// responsive one after an idle spell.
///
/// The baseline is taken at start, so whatever is already on the clipboard when
/// Dibs launches is not captured: re-recording it on every restart would
/// inflate that clip's copy count and reorder the history for no user action.
/// The one exception is a handover from a predecessor
/// ([`PollerConfig::resume_from`]), which starts from where *it* stopped.
#[must_use]
pub fn start(
    clipboard: Arc<dyn Clipboard>,
    focused_app: Option<Arc<dyn FocusedApp>>,
    config: PollerConfig,
    mut on_change: impl FnMut(CounterObservation, crate::self_write::CaptureInFlight) + Send + 'static,
) -> PollerHandle {
    let shared = Arc::new(Shared {
        paused: AtomicBool::new(false),
        busy: AtomicBool::new(false),
        stopped: AtomicBool::new(false),
        finished: AtomicBool::new(false),
        polls: AtomicU64::new(0),
        captures: AtomicU64::new(0),
        interval_ms: AtomicU64::new(config.base_interval.as_millis() as u64),
        last_change: AtomicU64::new(0),
        wake: Notify::new(),
    });

    // Taken here rather than inside the task, so "the baseline is whatever was
    // on the clipboard when `start` returned" is a guarantee the caller can rely
    // on. Read inside the task it would depend on when the executor first
    // scheduled it, which would make a copy racing startup captured or dropped
    // at random.
    let baseline = initial_baseline(config.resume_from, clipboard.change_count());
    shared.last_change.store(baseline, Ordering::SeqCst);
    let mut last_app = frontmost_id(focused_app.as_deref());
    let mut observations = PollObservations::new(baseline);

    let loop_shared = shared.clone();
    tokio::spawn(async move {
        let mut interval = config.base_interval;
        let mut still_polls: u32 = 0;

        loop {
            loop_shared.busy.store(false, Ordering::SeqCst);
            // Sleep, but let pause/resume/stop cut it short.
            tokio::select! {
                () = tokio::time::sleep(interval) => {}
                () = loop_shared.wake.notified() => {}
            }
            loop_shared.busy.store(true, Ordering::SeqCst);

            if loop_shared.stopped.load(Ordering::SeqCst) {
                break;
            }

            let externally_paused = config
                .externally_paused
                .as_ref()
                .is_some_and(|is_paused| is_paused());
            if loop_shared.paused.load(Ordering::SeqCst) || externally_paused {
                // Deliberately no `change_count()` call: paused means the
                // pasteboard is not touched.
                observations.pause();
                still_polls = 0;
                set_interval(&loop_shared, &mut interval, config.paused_interval);
                continue;
            }

            // The capture's turn, from before the count is read: see `start`. Dropped at the end
            // of this tick unless a change hands it to `on_change`.
            let reading = crate::self_write::begin_capture();
            let count = clipboard.change_count();
            let app = frontmost_id(focused_app.as_deref());
            // Counted before the resync check: re-baselining reads the
            // pasteboard, so it is a poll. Only the *paused* branch above skips
            // the counter, which is what makes `polls()` an assertion about
            // whether a paused poller is truly idle.
            loop_shared.polls.fetch_add(1, Ordering::SeqCst);
            let counter = observations.observe(count);

            if counter == CounterStep::Rebaseline {
                // First poll after an explicit pause: adopt the current state once and record
                // nothing. A counter reset while active is captured below, because it may already
                // include a new copy and data loss is worse than a possible duplicate.
                loop_shared.last_change.store(count, Ordering::SeqCst);
                last_app = app;
                set_interval(&loop_shared, &mut interval, config.base_interval);
                continue;
            }

            if counter == CounterStep::Capture {
                loop_shared.last_change.store(count, Ordering::SeqCst);
                last_app = app;
                still_polls = 0;
                set_interval(&loop_shared, &mut interval, config.base_interval);

                loop_shared.captures.fetch_add(1, Ordering::SeqCst);
                // One panicking capture must not end capture for the session.
                // The release profile keeps `panic = "unwind"` for exactly this
                // (`Cargo.toml`, `[profile.release]`); under `abort` it would be inert.
                // This is the net under a bug, not a licence to have one.
                if catch_unwind(AssertUnwindSafe(|| {
                    on_change(CounterObservation { count }, reading)
                }))
                .is_err()
                {
                    tracing::error!("capture iteration panicked; the poller is continuing");
                }
                continue;
            }

            if app != last_app {
                // Switching apps is the cheapest available predictor of a copy:
                // the user is doing something. Reset without capturing.
                last_app = app;
                still_polls = 0;
                set_interval(&loop_shared, &mut interval, config.base_interval);
                continue;
            }

            still_polls = still_polls.saturating_add(1);
            if still_polls > config.backoff_after {
                let doubled = interval
                    .saturating_mul(2)
                    .min(config.idle_interval)
                    .max(config.base_interval);
                set_interval(&loop_shared, &mut interval, doubled);
            }
        }

        loop_shared.busy.store(false, Ordering::SeqCst);
        loop_shared.finished.store(true, Ordering::SeqCst);
        tracing::debug!("clipboard poller stopped");
    });

    PollerHandle { shared }
}

/// The interval lives in two places — a local for the sleep and an atomic for
/// the handle — so it is changed in one function to keep them from drifting.
fn set_interval(shared: &Shared, current: &mut Duration, next: Duration) {
    *current = next;
    shared
        .interval_ms
        .store(next.as_millis() as u64, Ordering::SeqCst);
}

fn frontmost_id(focused_app: Option<&dyn FocusedApp>) -> Option<String> {
    focused_app
        .and_then(FocusedApp::frontmost)
        .and_then(|a| a.bundle_id.or(a.name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::fake::{FakeClipboard, FakeFocusedApp};
    use std::sync::atomic::AtomicUsize;
    use std::time::Instant;

    /// Fast enough that a whole backoff curve fits in a test, with the same
    /// shape as production: base, a ceiling 20× higher, and a short stillness
    /// threshold.
    fn fast() -> PollerConfig {
        PollerConfig::with_intervals(Duration::from_millis(2), Duration::from_millis(40), 3)
    }

    /// Poll a condition until it holds or the deadline passes.
    ///
    /// Timing assertions in a loop test are otherwise a choice between flaky
    /// and slow: this waits only as long as it has to, and fails on the
    /// condition rather than on a fixed sleep being long enough.
    async fn wait_for(what: &str, mut cond: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if cond() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        panic!("timed out waiting for {what}");
    }

    fn counter() -> (Arc<AtomicUsize>, impl FnMut(CounterObservation, crate::self_write::CaptureInFlight) + Send + 'static) {
        let calls = Arc::new(AtomicUsize::new(0));
        let for_closure = calls.clone();
        (calls, move |_, _| {
            for_closure.fetch_add(1, Ordering::SeqCst);
        })
    }

    #[test]
    fn a_counter_reset_with_new_content_captures_instead_of_dropping_the_copy() {
        // pasteboard-server can reset changeCount and receive a copy before Dibs polls again.
        // There is no safe way to distinguish that content from a baseline without reading it;
        // capture is the only decision that never loses the user's new value.
        let mut state = PollObservations::new(41);

        assert_eq!(state.observe(1), CounterStep::Capture);
        assert_eq!(state.observe(1), CounterStep::Still);
    }

    #[test]
    fn an_explicit_pause_rebaselines_once_then_captures_any_changed_counter() {
        let mut state = PollObservations::new(40);

        assert_eq!(state.observe(40), CounterStep::Still);
        assert_eq!(state.observe(41), CounterStep::Capture);
        state.pause();
        // Several changes while paused become one baseline, never a retroactive capture.
        assert_eq!(state.observe(9), CounterStep::Rebaseline);
        // Changed in either direction after that boundary means new content may be waiting.
        assert_eq!(state.observe(2), CounterStep::Capture);
        assert_eq!(state.observe(3), CounterStep::Capture);
    }

    /// Bounded generated operation sequences over still ticks, pauses, resets and jumps. The
    /// oracle is independent of the implementation: only an explicit pause rebaselines; every
    /// changed active counter captures, whether it rose or reset.
    #[test]
    fn every_active_counter_change_is_captured_and_only_pause_rebaselines() {
        const SEQUENCES: usize = 256;
        const STEPS: usize = 64;
        let mut seed = 0x7a21_94d3_18f0_c55du64;

        for sequence in 0..SEQUENCES {
            let mut state = PollObservations::new(20);
            for step_index in 0..STEPS {
                seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                let operation = (seed >> 61) as u8;
                if operation == 2 {
                    state.pause();
                }
                let before = state;
                let count = match operation {
                    1 => before.last_change.saturating_add(1),
                    2 => before.last_change.saturating_add((seed % 5) + 1),
                    3 => before.last_change.saturating_sub((seed % 5) + 1),
                    4 => 0,
                    5 => before.last_change.saturating_add((seed % 9) + 2),
                    _ => before.last_change,
                };
                let decision = state.observe(count);
                let expected = if before.needs_baseline {
                    CounterStep::Rebaseline
                } else if count != before.last_change {
                    CounterStep::Capture
                } else {
                    CounterStep::Still
                };
                assert_eq!(
                    decision, expected,
                    "sequence {sequence}, step {step_index}, operation {operation}, before {before:?}, count {count}"
                );
            }
        }
    }

    #[test]
    fn the_default_interval_is_the_specs_two_hundred_milliseconds() {
        // Spec §7.1. A constant, not a literal, so this can be asserted.
        //
        // The ceiling used to be asserted as two seconds. It is asserted as a bound now,
        // because the number is not arbitrary: it is the shortest gap between two copies
        // that can lose the first (`DEFAULT_IDLE_INTERVAL`), and
        // `two_copies_a_second_apart_after_a_quiet_spell_are_both_captured` is the copy
        // two seconds lost.
        let config = PollerConfig::default();
        assert_eq!(config.base_interval, Duration::from_millis(200));
        assert!(config.idle_interval > config.base_interval, "the backoff has no room to back off");
        assert!(config.idle_interval <= Duration::from_millis(500));
        assert!(config.backoff_after > 0);
    }

    #[tokio::test]
    async fn a_paused_loop_wakes_at_its_own_slower_interval() {
        let _capture_turns = crate::self_write::share_capture_turns();
        // The ceiling came down to 500 ms for copies, which a paused loop does not read; it kept
        // waking at the ceiling all the same. It ticks at `paused_interval`, and resumes at once.
        let clipboard = Arc::new(FakeClipboard::new());
        let (calls, on_change) = counter();
        let mut config = fast();
        config.paused_interval = Duration::from_secs(60);
        let poller = start(clipboard.clone(), None, config.clone(), on_change);
        poller.pause();
        wait_for("the paused interval", || poller.current_interval() == config.paused_interval).await;

        let polls_while_paused = poller.polls();
        poller.resume();
        wait_for("the re-baselining poll", || poller.polls() > polls_while_paused).await;
        clipboard.set_text("copied after resuming");
        wait_for("the copy after the resume", || calls.load(Ordering::SeqCst) >= 1).await;
        poller.stop();
    }

    /// The reported loss: after a quiet spell the interval had climbed to two seconds, and
    /// two copies a second apart in one app — no app switch to reset it — were one change
    /// to the poller, so the first was never captured. About half the time in use; every
    /// time here, because the first copy lands just after a poll.
    ///
    /// The production ceiling, reached quickly: a short base and stillness threshold get
    /// the backoff there in about a second instead of fourteen.
    #[tokio::test]
    async fn two_copies_a_second_apart_after_a_quiet_spell_are_both_captured() {
        let _capture_turns = crate::self_write::share_capture_turns();
        let clipboard = Arc::new(FakeClipboard::new());
        let (calls, on_change) = counter();
        let config = PollerConfig::with_intervals(Duration::from_millis(2), DEFAULT_IDLE_INTERVAL, 3);
        let poller = start(clipboard.clone(), None, config.clone(), on_change);
        wait_for("the idle ceiling", || poller.current_interval() == config.idle_interval).await;
        // Copy just after a poll, so the next one is a whole ceiling away.
        let polls = poller.polls();
        wait_for("a poll at the ceiling", || poller.polls() > polls).await;

        clipboard.set_text("the first of two copies");
        tokio::time::sleep(Duration::from_secs(1)).await;
        clipboard.set_text("the second, a second later");

        wait_for("both copies to be captured", || calls.load(Ordering::SeqCst) >= 2).await;
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        poller.stop();
    }

    #[tokio::test]
    async fn a_clipboard_change_triggers_exactly_one_capture() {
        let _capture_turns = crate::self_write::share_capture_turns();
        let clipboard = Arc::new(FakeClipboard::new());
        let (calls, on_change) = counter();
        let poller = start(clipboard.clone(), None, fast(), on_change);

        clipboard.set_text("something new");

        wait_for("the first capture", || calls.load(Ordering::SeqCst) >= 1).await;
        // Give the loop several more ticks: an unchanged counter must not
        // produce a second capture.
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        poller.stop();
    }

    #[tokio::test]
    async fn a_still_clipboard_is_not_captured_at_all() {
        let _capture_turns = crate::self_write::share_capture_turns();
        let clipboard = Arc::new(FakeClipboard::new());
        let (calls, on_change) = counter();
        let poller = start(clipboard, None, fast(), on_change);

        wait_for("some polls", || poller.polls() >= 5).await;

        assert_eq!(calls.load(Ordering::SeqCst), 0);
        poller.stop();
    }

    #[tokio::test]
    async fn stillness_backs_the_interval_off_to_the_idle_ceiling() {
        let _capture_turns = crate::self_write::share_capture_turns();
        // Spec §15.5.12 / Maccy #993: a fixed 200 ms tick forever is a battery
        // complaint. The ceiling is asserted, not just the direction.
        let clipboard = Arc::new(FakeClipboard::new());
        let (_calls, on_change) = counter();
        let config = fast();
        let poller = start(clipboard, None, config.clone(), on_change);

        wait_for("the idle ceiling", || {
            poller.current_interval() == config.idle_interval
        })
        .await;

        // And it stops there rather than growing without bound.
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert_eq!(poller.current_interval(), config.idle_interval);
        poller.stop();
    }

    #[tokio::test]
    async fn a_copy_snaps_the_interval_back_to_the_base() {
        let _capture_turns = crate::self_write::share_capture_turns();
        // The backoff must be invisible in use: the first copy after a quiet
        // spell has to feel as fast as any other.
        let clipboard = Arc::new(FakeClipboard::new());
        let (_calls, on_change) = counter();
        let config = fast();
        let poller = start(clipboard.clone(), None, config.clone(), on_change);
        wait_for("the idle ceiling", || {
            poller.current_interval() == config.idle_interval
        })
        .await;

        clipboard.set_text("wake up");

        wait_for("the base interval", || {
            poller.current_interval() == config.base_interval
        })
        .await;
        poller.stop();
    }

    #[tokio::test]
    async fn switching_apps_resets_the_backoff_without_capturing() {
        let _capture_turns = crate::self_write::share_capture_turns();
        // §15.5.12 names both signals: `changeCount` static *and* no
        // frontmost-app change. An app switch means the user is active and a
        // copy is plausibly imminent — but it is not itself a copy.
        let clipboard = Arc::new(FakeClipboard::new());
        let app = Arc::new(FakeFocusedApp::with_app("com.apple.Safari", "Safari"));
        let (calls, on_change) = counter();
        let config = fast();
        let poller = start(
            clipboard,
            Some(app.clone() as Arc<dyn FocusedApp>),
            config.clone(),
            on_change,
        );
        wait_for("the idle ceiling", || {
            poller.current_interval() == config.idle_interval
        })
        .await;

        app.set_frontmost("com.microsoft.VSCode", "Code");

        wait_for("the base interval", || {
            poller.current_interval() == config.base_interval
        })
        .await;
        assert_eq!(
            calls.load(Ordering::SeqCst),
            0,
            "an app switch is not a copy"
        );
        poller.stop();
    }

    #[tokio::test]
    async fn pausing_stops_capture_and_stops_polling_altogether() {
        let _capture_turns = crate::self_write::share_capture_turns();
        // "Turn off temporarily" has to mean the pasteboard is not touched.
        let clipboard = Arc::new(FakeClipboard::new());
        let (calls, on_change) = counter();
        let poller = start(clipboard.clone(), None, fast(), on_change);
        wait_for("the loop to be running", || poller.polls() >= 2).await;

        poller.pause();
        tokio::time::sleep(Duration::from_millis(10)).await;
        let polls_when_paused = poller.polls();
        clipboard.set_text("copied while paused");
        tokio::time::sleep(Duration::from_millis(60)).await;

        assert!(poller.is_paused());
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert_eq!(
            poller.polls(),
            polls_when_paused,
            "a paused poller must not poll"
        );
        poller.stop();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn after_pause_and_settle_returns_no_capture_is_running_or_will_start() {
        let _capture_turns = crate::self_write::share_capture_turns();
        // `clipboard.clearHistoryOnQuit` erases, then exits; a capture still running when
        // the erase began wrote its clip afterwards and outlived "clear on quit". The
        // capture here is slow on purpose and the settle is called while it is inside it,
        // so a settle that only set the flag would return with the capture unfinished.
        let clipboard = Arc::new(FakeClipboard::new());
        let entered = Arc::new(AtomicUsize::new(0));
        let left = Arc::new(AtomicUsize::new(0));
        let (e, l) = (entered.clone(), left.clone());
        // Not a capture: the turn is ended at once, so the sleep holds back no other test's paste.
        let poller = start(clipboard.clone(), None, fast(), move |_, reading| {
            drop(reading);
            e.fetch_add(1, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(80));
            l.fetch_add(1, Ordering::SeqCst);
        });
        wait_for("the loop to be running", || poller.polls() >= 2).await;
        clipboard.set_text("copied just before quitting");
        wait_for("the capture to begin", || entered.load(Ordering::SeqCst) == 1).await;

        let poller = Arc::new(poller);
        let settling = poller.clone();
        let settled = tokio::task::spawn_blocking(move || {
            settling.pause_and_settle(Duration::from_secs(2))
        })
        .await
        .unwrap();

        assert!(settled);
        assert_eq!(left.load(Ordering::SeqCst), 1, "settle returned with a capture still running");
        clipboard.set_text("copied after the settle");
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert_eq!(entered.load(Ordering::SeqCst), 1, "a capture started after the settle");
        poller.stop();
    }

    #[tokio::test]
    async fn a_copy_made_while_paused_is_not_captured_when_capture_resumes() {
        let _capture_turns = crate::self_write::share_capture_turns();
        // The whole point of pausing. Capturing on resume would record exactly
        // the thing the user paused to keep out.
        let clipboard = Arc::new(FakeClipboard::new());
        let (calls, on_change) = counter();
        let poller = start(clipboard.clone(), None, fast(), on_change);
        wait_for("the loop to be running", || poller.polls() >= 2).await;

        poller.pause();
        tokio::time::sleep(Duration::from_millis(10)).await;
        clipboard.set_text("a password, say");
        // A paused poller does not poll, so this is a stable baseline to wait
        // past — the next poll to be counted is the re-baselining one.
        let polls_while_paused = poller.polls();
        poller.resume();
        wait_for("the re-baselining poll", || {
            poller.polls() > polls_while_paused
        })
        .await;
        tokio::time::sleep(Duration::from_millis(30)).await;

        assert_eq!(calls.load(Ordering::SeqCst), 0, "captured retroactively");

        // But the next copy after resuming is captured normally.
        clipboard.set_text("something else");
        wait_for("the next capture", || calls.load(Ordering::SeqCst) == 1).await;
        poller.stop();
    }

    #[tokio::test]
    async fn an_external_pause_predicate_is_honoured() {
        let _capture_turns = crate::self_write::share_capture_turns();
        // How the tray's global pause reaches the poller without `capture/`
        // knowing that a menu bar exists.
        let clipboard = Arc::new(FakeClipboard::new());
        let tray_paused = Arc::new(AtomicBool::new(true));
        let probe = tray_paused.clone();
        let (calls, on_change) = counter();
        let poller = start(
            clipboard.clone(),
            None,
            fast().pause_when(move || probe.load(Ordering::SeqCst)),
            on_change,
        );

        clipboard.set_text("while the tray says paused");
        tokio::time::sleep(Duration::from_millis(40)).await;
        assert_eq!(calls.load(Ordering::SeqCst), 0);

        let polls_while_paused = poller.polls();
        tray_paused.store(false, Ordering::SeqCst);
        wait_for("the re-baselining poll", || {
            poller.polls() > polls_while_paused
        })
        .await;
        clipboard.set_text("after unpausing");

        wait_for("capture to resume", || calls.load(Ordering::SeqCst) >= 1).await;
        poller.stop();
    }

    #[tokio::test]
    async fn a_panic_in_one_iteration_does_not_kill_the_loop() {
        let _capture_turns = crate::self_write::share_capture_turns();
        // Without this, a single bad clip stops clipboard capture for the rest
        // of the session and the only symptom is that Dibs "stopped working".
        let clipboard = Arc::new(FakeClipboard::new());
        let calls = Arc::new(AtomicUsize::new(0));
        let for_closure = calls.clone();
        let poller = start(clipboard.clone(), None, fast(), move |_, _| {
            let n = for_closure.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                panic!("a deliberately bad capture");
            }
        });

        clipboard.set_text("the one that panics");
        wait_for("the panicking capture", || calls.load(Ordering::SeqCst) >= 1).await;
        clipboard.set_text("the one after it");

        wait_for("a capture after the panic", || {
            calls.load(Ordering::SeqCst) >= 2
        })
        .await;
        assert!(!poller.has_finished(), "the loop died with the iteration");
        poller.stop();
    }

    #[tokio::test]
    async fn stopping_ends_the_loop() {
        let _capture_turns = crate::self_write::share_capture_turns();
        let clipboard = Arc::new(FakeClipboard::new());
        let (calls, on_change) = counter();
        let poller = start(clipboard.clone(), None, fast(), on_change);
        wait_for("the loop to be running", || poller.polls() >= 2).await;

        poller.stop();
        wait_for("the loop to exit", || poller.has_finished()).await;

        clipboard.set_text("nobody is listening");
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn stopping_twice_is_harmless() {
        let poller = start(
            Arc::new(FakeClipboard::new()),
            None,
            fast(),
            |_, _| {},
        );
        poller.stop();
        poller.stop();
        wait_for("the loop to exit", || poller.has_finished()).await;
    }

    #[tokio::test]
    async fn whatever_is_already_on_the_clipboard_at_startup_is_not_captured() {
        let _capture_turns = crate::self_write::share_capture_turns();
        // Otherwise every restart re-records the current clipboard, inflating
        // that clip's copy count and reordering the history for no user action.
        let clipboard = Arc::new(FakeClipboard::new());
        clipboard.set_text("copied before Dibs started");
        let (calls, on_change) = counter();

        let poller = start(clipboard, None, fast(), on_change);

        wait_for("some polls", || poller.polls() >= 5).await;
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        poller.stop();
    }

    #[tokio::test]
    // The write turn is held across the awaits on purpose: it is a std mutex taken only by tests,
    // and a `tokio::test` runtime is single-threaded, so nothing else waits on it from here.
    #[allow(clippy::await_holding_lock)]
    async fn a_clipboard_state_dibs_wrote_itself_is_not_captured() {
        let _writes = crate::self_write::serialise_tests();
        // The poller sends every changed count through the privacy-first capture path. Dibs's
        // private marker and exact registration suppress the paste there, while the next external
        // copy is still recorded.
        let dir = Arc::new(tempfile::tempdir().unwrap());
        let store = Arc::new(crate::store::Store::open_in_memory().unwrap());
        let settings = Arc::new(crate::settings::Settings::load(dir.path()));
        let clipboard = Arc::new(FakeClipboard::new());
        let completed = Arc::new(AtomicU64::new(0));
        let poller = {
            let (board, store, settings, dir, completed) = (
                clipboard.clone(),
                store.clone(),
                settings.clone(),
                dir.clone(),
                completed.clone(),
            );
            start(board.clone(), None, fast(), move |observation, reading| {
                let _ = crate::capture::capture_observed_change(
                    board.as_ref(),
                    &FakeFocusedApp::new(),
                    &store,
                    &settings,
                    dir.path(),
                    observation,
                    reading,
                );
                completed.fetch_add(1, Ordering::SeqCst);
            })
        };

        crate::self_write::write(
            &store,
            clipboard.as_ref(),
            &[("public.utf8-plain-text".into(), b"pasted".to_vec())],
            crate::self_write::WriteProvenance::default(),
        )
        .unwrap();
        wait_for("the suppressed capture to finish", || completed.load(Ordering::SeqCst) == 1).await;
        assert_eq!(crate::store::clips::count(&store).unwrap(), 0);

        clipboard.set_text("the user copying something");
        wait_for("the external capture to finish", || completed.load(Ordering::SeqCst) == 2).await;
        assert_eq!(crate::store::clips::count(&store).unwrap(), 1);
        let only: String = store
            .conn()
            .query_row("SELECT preview_text FROM clips", [], |row| row.get(0))
            .unwrap();
        assert_eq!(only, "the user copying something");
        poller.stop();
    }

    /// `instance.rs` relaunches into a newer build. The copy made in the second that takes is
    /// already on the pasteboard when the successor starts, so a successor that took "now" as
    /// its baseline would skip it — a clipboard manager losing a copy because it upgraded.
    #[tokio::test]
    async fn a_copy_made_during_a_handover_is_captured_by_the_successor() {
        let _capture_turns = crate::self_write::share_capture_turns();
        let clipboard = Arc::new(FakeClipboard::new());
        clipboard.set_text("captured by the predecessor");
        let handed_over = clipboard.change_count();
        clipboard.set_text("copied while the successor was starting");
        let (calls, on_change) = counter();

        let poller = start(clipboard, None, fast().resume_from(Some(handed_over)), on_change);

        wait_for("the gap's copy", || calls.load(Ordering::SeqCst) == 1).await;
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(calls.load(Ordering::SeqCst), 1, "captured the gap twice");
        poller.stop();
    }

    #[tokio::test]
    async fn a_successor_records_the_first_marked_state_without_a_registry_entry() {
        let _capture_turns = crate::self_write::share_capture_turns();
        let dir = Arc::new(tempfile::tempdir().unwrap());
        let store = Arc::new(crate::store::Store::open_in_memory().unwrap());
        let settings = Arc::new(crate::settings::Settings::load(dir.path()));
        let clipboard = Arc::new(FakeClipboard::new());
        clipboard.set_text("processed by the predecessor");
        let handed_over = clipboard.change_count();
        // The predecessor wrote this after its last processed count. Its in-memory registration
        // cannot cross the process boundary, so amendment 1''' treats it as an ordinary copy.
        clipboard.set_contents(&[
            ("public.utf8-plain-text", b"new clip requested during handoff".to_vec()),
            (crate::self_write::OWN_WRITE_UTI, Vec::new()),
        ]);
        let completed = Arc::new(AtomicU64::new(0));
        let poller = {
            let (board, store, settings, dir, completed) = (
                clipboard.clone(),
                store.clone(),
                settings.clone(),
                dir.clone(),
                completed.clone(),
            );
            start(
                board.clone(),
                None,
                fast().resume_from(Some(handed_over)),
                move |observation, reading| {
                    let _ = crate::capture::capture_observed_change(
                        board.as_ref(),
                        &FakeFocusedApp::new(),
                        &store,
                        &settings,
                        dir.path(),
                        observation,
                        reading,
                    );
                    completed.fetch_add(1, Ordering::SeqCst);
                },
            )
        };

        wait_for("the successor's first marked capture", || completed.load(Ordering::SeqCst) == 1).await;
        let preview: String = store
            .conn()
            .query_row("SELECT preview_text FROM clips", [], |row| row.get(0))
            .unwrap();
        assert_eq!(preview, "new clip requested during handoff");
        poller.stop();
    }

    /// A handover with nothing copied in the gap is an ordinary start: re-recording the clip
    /// the predecessor already stored would bump its copy count for no user action.
    #[tokio::test]
    async fn a_handover_with_nothing_copied_in_the_gap_captures_nothing() {
        let _capture_turns = crate::self_write::share_capture_turns();
        let clipboard = Arc::new(FakeClipboard::new());
        clipboard.set_text("captured by the predecessor");
        let handed_over = clipboard.change_count();
        let (calls, on_change) = counter();

        let poller = start(clipboard, None, fast().resume_from(Some(handed_over)), on_change);

        wait_for("some polls", || poller.polls() >= 5).await;
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        poller.stop();
    }

    /// Decision 1 applies at startup too: a pasteboard-server restart can make the predecessor's
    /// handed-over count larger than this server's. If the user copied during the relaunch gap,
    /// adopting the smaller current count would drop that copy instead of sending it through the
    /// normal privacy and dedup path.
    #[test]
    fn a_handed_over_count_above_the_pasteboard_enters_the_normal_capture_path() {
        let current = 1;
        let baseline = initial_baseline(Some(101), current);

        assert_eq!(counter_step(baseline, current), CounterStep::Capture);
        assert_eq!(
            counter_step(initial_baseline(None, current), current),
            CounterStep::Still,
            "an ordinary cold launch captured old clipboard content",
        );
    }

    /// When the predecessor's last capture was still running at its deadline, it hands over
    /// `CAPTURE_WHAT_IS_THERE` (instance.rs): the copy it may never have finished storing is
    /// captured by the successor rather than by neither. Exactly once — dedupe absorbs a
    /// double in the store, and the poller must not add one of its own.
    #[tokio::test]
    async fn a_handover_that_says_capture_what_is_there_captures_the_pasteboard_once() {
        let _capture_turns = crate::self_write::share_capture_turns();
        let clipboard = Arc::new(FakeClipboard::new());
        clipboard.set_text("the copy the predecessor was still storing");
        let (calls, on_change) = counter();

        let baseline = Some(crate::instance::CAPTURE_WHAT_IS_THERE);
        let poller = start(clipboard, None, fast().resume_from(baseline), on_change);

        wait_for("the copy", || calls.load(Ordering::SeqCst) == 1).await;
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(calls.load(Ordering::SeqCst), 1, "captured it twice");
        poller.stop();
    }

    /// What a predecessor hands over must be the last state it *processed*, so it tracks the
    /// loop rather than the pasteboard.
    #[tokio::test]
    async fn the_handle_reports_the_last_pasteboard_state_the_loop_processed() {
        let _capture_turns = crate::self_write::share_capture_turns();
        let clipboard = Arc::new(FakeClipboard::new());
        let (calls, on_change) = counter();
        let poller = start(clipboard.clone(), None, fast(), on_change);
        assert_eq!(poller.last_change_count(), clipboard.change_count());

        clipboard.set_text("one");
        wait_for("the capture", || calls.load(Ordering::SeqCst) == 1).await;
        assert_eq!(poller.last_change_count(), clipboard.change_count());

        poller.stop();
        wait_for("the loop to exit", || poller.has_finished()).await;
        let at_stop = poller.last_change_count();
        clipboard.set_text("after the stop");
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(poller.last_change_count(), at_stop, "moved after the loop stopped");
    }

    #[test]
    fn the_config_debug_output_does_not_pretend_to_print_a_closure() {
        let config = PollerConfig::default().pause_when(|| false);
        let rendered = format!("{config:?}");
        assert!(rendered.contains("externally_paused: true"));
        assert!(!rendered.contains("is_own_write"));
    }
}
