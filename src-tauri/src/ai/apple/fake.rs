//! A scripted on-device model: every availability reason, and every way a stream can go —
//! answering, silent for ever, endless, failing part-way, the model going away mid-answer.
//!
//! Not `#[cfg(test)]`, for the reason `ai::fake` gives: other modules' tests (`service`,
//! `on_device`, `ipc::commands`) drive it too. Deliberately dumb: it hands over exactly the
//! pieces it was scripted with and counts what was asked of it, so a test can assert that a
//! refused question never *started* a generation, and that a turn's end always reached the
//! bridge as a cancel — a count, because "it was not called" cannot be read off a return value.

use super::{differ, Availability, Failure, FailureKind, Generation, OnDeviceModel, OnDeviceStream, Piece, Reason};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

type Step = Box<dyn FnMut(usize, usize) -> Piece + Send>;

/// What one generation does: piece `index` of it, given the answer's length so far.
pub struct Script {
    step: Step,
}

impl Script {
    pub fn new(step: impl FnMut(usize, usize) -> Piece + Send + 'static) -> Self {
        Self { step: Box::new(step) }
    }

    /// These snapshots, as the bridge would encode them, then the end.
    pub fn answering(snapshots: &[&str]) -> Self {
        let pieces = encoded(snapshots);
        Self::new(move |index, _| pieces.get(index).cloned().unwrap_or(Piece::Done))
    }

    /// These snapshots, then `failure`.
    pub fn then_fails(snapshots: &[&str], failure: Failure) -> Self {
        let pieces = encoded(snapshots);
        Self::new(move |index, _| pieces.get(index).cloned().unwrap_or_else(|| Piece::Failed(failure.clone())))
    }

    /// `failure` before anything else.
    pub fn fails_at_once(failure: Failure) -> Self {
        Self::new(move |_, _| Piece::Failed(failure.clone()))
    }

    /// Nothing, for ever: a model that loads and never says a word.
    pub fn silent() -> Self {
        Self::new(|_, _| Piece::Pending)
    }

    /// `chunk` appended again and again until the answer is `total` bytes, then the end.
    pub fn endless(chunk: &str, total: usize) -> Self {
        let chunk = chunk.to_owned();
        Self::new(move |_, len| if len >= total { Piece::Done } else { Piece::Snapshot { base: len, text: chunk.clone() } })
    }
}

fn encoded(snapshots: &[&str]) -> Vec<Piece> {
    let mut previous = String::new();
    snapshots
        .iter()
        .map(|next| {
            let (base, text) = differ::encode(&previous, next);
            let piece = Piece::Snapshot { base, text: text.to_owned() };
            previous = (*next).to_owned();
            piece
        })
        .collect()
}

/// The scripted model.
pub struct FakeOnDevice {
    availability: Mutex<Availability>,
    /// What availability becomes once a generation has started — Apple Intelligence switched off
    /// while the model answers.
    flip_after_start: Mutex<Option<Availability>>,
    /// One per generation, in order.
    scripts: Mutex<VecDeque<Script>>,
    generations: Mutex<Vec<Generation>>,
    starts: AtomicUsize,
    cancels: Arc<AtomicUsize>,
    streams: Mutex<Vec<Arc<FakeStream>>>,
    /// How many times availability was asked.
    checks: AtomicUsize,
    /// How long `start` takes — a model loading — and how many starts have begun.
    start_delay: Mutex<Duration>,
    entered: AtomicUsize,
    /// What `token_count` answers — the model's own count, macOS 26.4's `tokenCount(for:)` — and
    /// how often it was asked. `None`: a Mac that cannot be asked.
    counter: Mutex<Option<TokenCounter>>,
    counted: AtomicUsize,
}

type TokenCounter = Box<dyn Fn(&str) -> usize + Send + Sync>;

impl FakeOnDevice {
    fn with(availability: Availability, scripts: Vec<Script>) -> Self {
        Self {
            availability: Mutex::new(availability),
            flip_after_start: Mutex::new(None),
            scripts: Mutex::new(scripts.into()),
            generations: Mutex::new(Vec::new()),
            starts: AtomicUsize::new(0),
            cancels: Arc::new(AtomicUsize::new(0)),
            streams: Mutex::new(Vec::new()),
            checks: AtomicUsize::new(0),
            start_delay: Mutex::new(Duration::ZERO),
            entered: AtomicUsize::new(0),
            counter: Mutex::new(None),
            counted: AtomicUsize::new(0),
        }
    }

    /// Answer `token_count` with `count`, as a Mac on macOS 26.4 or later does.
    pub fn counting(&self, count: impl Fn(&str) -> usize + Send + Sync + 'static) {
        *self.counter.lock().unwrap() = Some(Box::new(count));
    }

    /// How many times the model's own count was asked for.
    pub fn counts_asked(&self) -> usize {
        self.counted.load(Ordering::SeqCst)
    }

    /// Make every start take `delay` before it returns, as a cold model does.
    pub fn slow_start(&self, delay: Duration) {
        *self.start_delay.lock().unwrap() = delay;
    }

    /// Starts that have begun, finished or not.
    pub fn starts_begun(&self) -> usize {
        self.entered.load(Ordering::SeqCst)
    }

    /// Available, answering with these snapshots once.
    pub fn answering(snapshots: &[&str]) -> Self {
        Self::scripted(Script::answering(snapshots))
    }

    /// Available, running `script` for the first generation.
    pub fn scripted(script: Script) -> Self {
        Self::with(Availability::Available, vec![script])
    }

    /// Available, one script per generation.
    pub fn scripted_each(scripts: Vec<Script>) -> Self {
        Self::with(Availability::Available, scripts)
    }

    /// Unavailable for `reason`; never starts anything.
    pub fn unavailable(reason: Reason) -> Self {
        Self::with(Availability::Unavailable(reason), Vec::new())
    }

    /// Available, with nothing scripted: for tests about availability alone.
    pub fn available() -> Self {
        Self::with(Availability::Available, Vec::new())
    }

    pub fn set_availability(&self, availability: Availability) {
        *self.availability.lock().unwrap() = availability;
    }

    pub fn flip_after_start(&self, availability: Availability) {
        *self.flip_after_start.lock().unwrap() = Some(availability);
    }

    pub fn push_script(&self, script: Script) {
        self.scripts.lock().unwrap().push_back(script);
    }

    /// Generations started.
    pub fn starts(&self) -> usize {
        self.starts.load(Ordering::SeqCst)
    }

    /// Streams cancelled — each counted once, however often it was told.
    pub fn cancels(&self) -> usize {
        self.cancels.load(Ordering::SeqCst)
    }

    /// Whether the last stream started was cancelled.
    pub fn stream_cancelled(&self) -> bool {
        self.streams.lock().unwrap().last().is_some_and(|s| s.cancelled.load(Ordering::SeqCst))
    }

    /// What each generation was asked, in order.
    pub fn generations(&self) -> Vec<Generation> {
        self.generations.lock().unwrap().clone()
    }

    /// How many times availability was asked.
    pub fn checks(&self) -> usize {
        self.checks.load(Ordering::SeqCst)
    }
}

impl OnDeviceModel for FakeOnDevice {
    fn availability(&self) -> Availability {
        self.checks.fetch_add(1, Ordering::SeqCst);
        self.availability.lock().unwrap().clone()
    }

    fn start(&self, generation: &Generation) -> Result<Arc<dyn OnDeviceStream>, Failure> {
        self.entered.fetch_add(1, Ordering::SeqCst);
        let delay = *self.start_delay.lock().unwrap();
        if !delay.is_zero() {
            std::thread::sleep(delay);
        }
        // As the bridge does: availability is checked again at the start.
        if let Availability::Unavailable(reason) = self.availability.lock().unwrap().clone() {
            return Err(Failure::new(FailureKind::Unavailable, reason.word()));
        }
        let script = self
            .scripts
            .lock()
            .unwrap()
            .pop_front()
            .ok_or_else(|| Failure::new(FailureKind::Other, "the fake has no script for another generation"))?;
        self.starts.fetch_add(1, Ordering::SeqCst);
        self.generations.lock().unwrap().push(generation.clone());
        if let Some(next) = self.flip_after_start.lock().unwrap().take() {
            *self.availability.lock().unwrap() = next;
        }
        let stream = Arc::new(FakeStream {
            state: Mutex::new(State { script, index: 0, len: 0 }),
            cancelled: AtomicBool::new(false),
            cancels: self.cancels.clone(),
        });
        self.streams.lock().unwrap().push(stream.clone());
        Ok(stream)
    }

    fn token_count(&self, text: &str) -> Option<usize> {
        self.counted.fetch_add(1, Ordering::SeqCst);
        self.counter.lock().unwrap().as_ref().map(|count| count(text))
    }

    /// A Mac on macOS 26.4 or later once [`Self::counting`] is set; an earlier one before.
    fn counts_tokens(&self) -> bool {
        self.counter.lock().unwrap().is_some()
    }
}

struct State {
    script: Script,
    index: usize,
    len: usize,
}

pub struct FakeStream {
    state: Mutex<State>,
    cancelled: AtomicBool,
    cancels: Arc<AtomicUsize>,
}

impl OnDeviceStream for FakeStream {
    fn next(&self, wait: Duration) -> Piece {
        if self.cancelled.load(Ordering::SeqCst) {
            return Piece::Failed(Failure::new(FailureKind::Cancelled, ""));
        }
        let piece = {
            let mut state = self.state.lock().unwrap();
            let State { script, index, len } = &mut *state;
            let piece = (script.step)(*index, *len);
            *index += 1;
            if let Piece::Snapshot { base, text } = &piece {
                *len = base + text.len();
            }
            piece
        };
        if piece == Piece::Pending {
            // The wait a real `next` spends, in slices, so a cancel ends it early as the bridge's does.
            let mut left = wait;
            while !left.is_zero() && !self.cancelled.load(Ordering::SeqCst) {
                let slice = left.min(Duration::from_millis(2));
                std::thread::sleep(slice);
                left = left.saturating_sub(slice);
            }
        }
        piece
    }

    fn cancel(&self) {
        if !self.cancelled.swap(true, Ordering::SeqCst) {
            self.cancels.fetch_add(1, Ordering::SeqCst);
        }
    }
}
