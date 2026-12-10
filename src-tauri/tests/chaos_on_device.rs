//! Chaos for Apple's on-device model: a model that never says a word, one that will not stop, one
//! that fails part-way, one that goes away mid-answer — and turns stopped at random points —
//! driven through the whole of Ask's path (`AiService`, the Apple provider, the snapshot differ,
//! the budget) with the scripted model in place of the Swift bridge (`ai::apple::fake`).
//!
//! The promises are the ones the hosted providers' chaos suite (`chaos_network.rs`) makes, held
//! for a model with no socket: **every turn ends** — with an answer, a stop, or a sentence saying
//! what happened — **what arrived is kept**, the process stays up, and **nothing is left
//! generating**: every stream the bridge started is cancelled at it by the time the turn is over,
//! which is a count here because "not left running" cannot be read off a return value.

mod chaos;

use dibs_lib::ai::apple::fake::{FakeOnDevice, Script};
use dibs_lib::ai::apple::{Availability, Failure, FailureKind, Piece, Reason, MODEL_ID};
use dibs_lib::ai::fake::FakeTransport;
use dibs_lib::ai::provider::Message;
use dibs_lib::ai::service::{AiEventSink, AiService, CancelToken, Selection, Turn, TurnOutcome};
use dibs_lib::ai::ProviderId;
use dibs_lib::secrets::Secrets;
use dibs_lib::settings::Settings;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Counts what reached the panel.
#[derive(Default)]
struct Sink {
    text: Mutex<String>,
    alive: AtomicUsize,
    outcome: Mutex<Option<TurnOutcome>>,
}

impl AiEventSink for Sink {
    fn delta(&self, _conversation_id: &str, delta: &str) {
        self.text.lock().unwrap().push_str(delta);
    }
    fn alive(&self, _conversation_id: &str) {
        self.alive.fetch_add(1, Ordering::SeqCst);
    }
    fn finished(&self, _conversation_id: &str, outcome: TurnOutcome) {
        let mut slot = self.outcome.lock().unwrap();
        assert!(slot.is_none(), "a turn ends exactly once");
        *slot = Some(outcome);
    }
}

fn service(model: Arc<FakeOnDevice>) -> (tempfile::TempDir, Arc<AiService>) {
    let dir = tempfile::tempdir().unwrap();
    let settings = Arc::new(Settings::load(dir.path()));
    settings.set(dibs_lib::ai::ENABLED_KEY, serde_json::json!(true)).unwrap();
    let service = AiService::with_parts(Arc::new(FakeTransport::new()), Arc::new(Secrets::in_memory()), settings)
        .with_on_device(model);
    (dir, Arc::new(service))
}

fn turn(id: &str, question: &str) -> Turn {
    Turn::new(id, &Selection { provider: ProviderId::Apple, model: MODEL_ID.into() }, vec![Message::user(question)])
}

/// Wait until `done`, a bounded number of times: a count, not a wall-clock bound.
async fn eventually(mut done: impl FnMut() -> bool) -> bool {
    for _ in 0..2_000 {
        if done() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    done()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_model_that_never_answers_keeps_the_turn_alive_until_it_is_stopped() {
    let model = Arc::new(FakeOnDevice::scripted(Script::silent()));
    let (_dir, service) = service(model.clone());
    let sink = Arc::new(Sink::default());
    let cancel = CancelToken::new();
    let running = {
        let (service, sink, cancel) = (service.clone(), sink.clone(), cancel.clone());
        tokio::spawn(async move { service.stream(turn("silent", "hello?"), sink, cancel).await })
    };
    // Heard from at least twice — the panel's watchdog would otherwise give up on it.
    assert!(eventually(|| sink.alive.load(Ordering::SeqCst) >= 2).await, "no heartbeat from a silent model");
    cancel.cancel();
    let outcome = running.await.unwrap().unwrap();
    assert!(outcome.is_cancelled(), "{outcome:?}");
    assert_eq!(outcome.answer(), "");
    assert!(eventually(|| model.cancels() == 1).await, "the model was not stopped at the bridge");
}

#[tokio::test(flavor = "multi_thread")]
async fn cancelling_at_every_on_device_delta_boundary_emits_nothing_after_the_cancel() {
    // The framework returns cumulative snapshots, not token deltas. Hold it before each next
    // snapshot so the cancel is exercised at exact boundaries rather than after a sleep that may
    // let the whole answer win the race.
    for cancel_after in 0..=3 {
        let released = Arc::new(AtomicUsize::new(0));
        let permit = released.clone();
        let mut sent = 0usize;
        let script = Script::new(move |_, _| {
            if permit.load(Ordering::SeqCst) <= sent {
                return Piece::Pending;
            }
            let piece = match sent {
                0 => Piece::Snapshot {
                    base: 0,
                    text: "one".into(),
                },
                1 => Piece::Snapshot {
                    base: 3,
                    text: " two".into(),
                },
                2 => Piece::Snapshot {
                    base: 7,
                    text: " three".into(),
                },
                _ => Piece::Done,
            };
            sent += 1;
            piece
        });
        let model = Arc::new(FakeOnDevice::scripted(script));
        let (_dir, service) = service(model.clone());
        let sink = Arc::new(Sink::default());
        let cancel = CancelToken::new();
        if cancel_after == 0 {
            cancel.cancel();
        }
        let running = {
            let (service, sink, cancel) = (service.clone(), sink.clone(), cancel.clone());
            tokio::spawn(async move { service.stream(turn("boundary", "count"), sink, cancel).await })
        };

        if cancel_after > 0 {
            released.store(cancel_after, Ordering::SeqCst);
            let expected = ["", "one", "one two", "one two three"][cancel_after];
            assert!(
                eventually(|| sink.text.lock().unwrap().as_str() == expected).await,
                "boundary {cancel_after} never reached"
            );
            cancel.cancel();
        }
        released.store(usize::MAX, Ordering::SeqCst);
        let outcome = running.await.unwrap().unwrap();
        let expected = ["", "one", "one two", "one two three"][cancel_after];

        assert_eq!(outcome, TurnOutcome::Cancelled { answer: expected.into() });
        assert_eq!(sink.text.lock().unwrap().as_str(), expected, "boundary {cancel_after}: a late snapshot landed");
        assert_eq!(sink.outcome.lock().unwrap().as_ref(), Some(&outcome), "boundary {cancel_after}: one terminal outcome");
        assert_eq!(model.starts(), usize::from(cancel_after > 0));
        assert_eq!(model.cancels(), model.starts(), "boundary {cancel_after}: a generation remained alive");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn ten_megabytes_of_answer_end_at_the_ceiling_and_the_rest_is_kept() {
    let chunk = "z".repeat(64 * 1024);
    let model = Arc::new(FakeOnDevice::scripted(Script::endless(&chunk, 10 * 1024 * 1024)));
    let (_dir, service) = service(model.clone());
    let sink = Arc::new(Sink::default());
    let outcome = service.stream(turn("endless", "go"), sink.clone(), CancelToken::new()).await.unwrap();
    let TurnOutcome::Failed { answer, message, .. } = &outcome else { panic!("{outcome:?}") };
    assert!(answer.len() <= 4 * 1024 * 1024, "{} bytes kept", answer.len());
    assert!(answer.len() >= 4 * 1024 * 1024 - chunk.len(), "what arrived is kept: {}", answer.len());
    assert!(message.contains("MiB"), "{message}");
    assert_eq!(sink.text.lock().unwrap().len(), answer.len(), "the panel holds what the outcome says");
    assert!(eventually(|| model.cancels() == 1).await);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_error_mid_answer_keeps_the_text_and_says_why() {
    let model = Arc::new(FakeOnDevice::scripted(Script::then_fails(
        &["Partly", "Partly there"],
        Failure::new(FailureKind::Refusal, ""),
    )));
    let (_dir, service) = service(model.clone());
    let outcome = service.stream(turn("fails", "q"), Arc::new(Sink::default()), CancelToken::new()).await.unwrap();
    let TurnOutcome::Failed { answer, message, .. } = &outcome else { panic!("{outcome:?}") };
    assert_eq!(answer, "Partly there");
    assert!(message.contains("declined"), "{message}");
    assert!(eventually(|| model.cancels() == 1).await);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_model_going_away_mid_answer_ends_this_turn_and_refuses_the_next_before_it_starts() {
    let model = Arc::new(FakeOnDevice::scripted(Script::then_fails(
        &["Half an answer"],
        Failure::new(FailureKind::AssetsUnavailable, ""),
    )));
    model.flip_after_start(Availability::Unavailable(Reason::AppleIntelligenceNotEnabled));
    let (_dir, service) = service(model.clone());

    let first = service.stream(turn("flip", "q"), Arc::new(Sink::default()), CancelToken::new()).await.unwrap();
    let TurnOutcome::Failed { answer, message, .. } = &first else { panic!("{first:?}") };
    assert_eq!(answer, "Half an answer");
    assert!(message.contains("stopped being available"), "{message}");

    let second = service.stream(turn("flip-2", "again"), Arc::new(Sink::default()), CancelToken::new()).await.unwrap();
    let TurnOutcome::Failed { message, .. } = &second else { panic!("{second:?}") };
    assert_eq!(message, &Reason::AppleIntelligenceNotEnabled.objection());
    assert_eq!(model.starts(), 1, "the second question never started a generation");
    // And it comes back: Apple Intelligence on again, the next question is answered.
    model.set_availability(Availability::Available);
    model.push_script(Script::answering(&["Back."]));
    let third = service.stream(turn("flip-3", "now?"), Arc::new(Sink::default()), CancelToken::new()).await.unwrap();
    assert_eq!(third, TurnOutcome::Done { answer: "Back.".into(), usage: None });
}

#[tokio::test(flavor = "multi_thread")]
async fn turns_stopped_at_random_points_leave_nothing_generating() {
    // Answers, stops, a second question over the first: whatever the interleaving, every stream
    // the bridge started has been cancelled at it once the turns are over.
    let mut rng = chaos::Rng::from_env("on-device stops");
    let rounds = chaos::rounds("DIBS_CHAOS_ON_DEVICE_TURNS", 40);
    let model = Arc::new(FakeOnDevice::available());
    for _ in 0..rounds {
        model.push_script(match rng.range(0, 3) {
            0 => Script::silent(),
            1 => Script::endless(&"word ".repeat(200), 1 << 20),
            _ => Script::answering(&["a", "a b", "a b c"]),
        });
    }
    let (_dir, service) = service(model.clone());
    for i in 0..rounds {
        let sink = Arc::new(Sink::default());
        let cancel = CancelToken::new();
        let running = {
            let (service, sink, cancel) = (service.clone(), sink.clone(), cancel.clone());
            // One conversation for all of them: a new question cancels one still streaming.
            tokio::spawn(async move { service.stream(turn("one-thread", &format!("q{i}")), sink, cancel).await })
        };
        tokio::time::sleep(Duration::from_millis(rng.range(0, 40))).await;
        if rng.range(0, 2) == 0 {
            cancel.cancel();
        }
        // A silent model is only ended by a stop; everything else ends on its own.
        if !running.is_finished() {
            cancel.cancel();
        }
        let outcome = running.await.unwrap().unwrap();
        assert!(sink.outcome.lock().unwrap().is_some(), "round {i}: the turn ended without saying so");
        let _ = outcome;
    }
    assert!(
        eventually(|| model.cancels() == model.starts()).await,
        "{} generations started and {} stopped — some are still running",
        model.starts(),
        model.cancels()
    );
    // At most one generation a turn: a stop that lands before the turn reaches the bridge starts
    // none at all (`AiService::run`'s biased select), which is the cheaper way to be stopped.
    assert!(model.starts() <= rounds, "{} generations for {rounds} turns", model.starts());
    assert!(model.starts() > 0, "no turn ever reached the bridge, so this measured nothing");
}
