//! Chaos for Calendar & Reminders: the real service and its one EventKit thread
//! (`agenda::Agenda`, `agenda::worker::Worker`) against a store that hangs, floods, refuses,
//! revokes and throws (`agenda::fake::FakeEventStore`).
//!
//! What is asserted is counted — calls made, calls outstanding, the most ever outstanding — never
//! how long anything took. The waits are short so a hung store is reported quickly; no assertion
//! depends on them.

use std::time::Duration;

use dibs_lib::agenda::fake::FakeEventStore;
use dibs_lib::agenda::store::{AgendaAccess, AgendaEntity, CalendarEvent, EventStatus};
use dibs_lib::agenda::worker::Worker;
use dibs_lib::agenda::{Agenda, AgendaAnswer, AgendaError, NoPromptHost, EVENTS_CAP};
use dibs_lib::answers::Env;

fn env() -> Env {
    Env { now: "2026-10-27T10:00:00[Asia/Dubai]".parse().unwrap(), place: Some("AE".into()), locale: Some("US".into()), hour12: None }
}

fn agenda(fake: &FakeEventStore) -> Agenda {
    let worker = Worker::start(Box::new(fake.clone())).unwrap();
    Agenda::new(worker, std::sync::Arc::new(|| true), std::sync::Arc::new(NoPromptHost))
        .with_waits(Duration::from_millis(150), Duration::from_millis(150))
}

fn at(stamp: &str) -> i64 {
    let z: jiff::Zoned = format!("{stamp}[Asia/Dubai]").parse().unwrap();
    z.timestamp().as_second()
}

fn event(title: &str) -> CalendarEvent {
    CalendarEvent {
        title: title.into(),
        start: at("2026-10-27T11:00:00"),
        end: at("2026-10-27T11:30:00"),
        all_day: false,
        calendar: "Work".into(),
        location: None,
        status: EventStatus::Going,
    }
}

#[tokio::test]
async fn a_hung_eventkit_holds_one_call_and_every_return_after_is_told_it_is_busy() {
    let fake = FakeEventStore::granted();
    fake.shut();
    let agenda = agenda(&fake);
    assert_eq!(agenda.run("agenda", &env()).await, Err(AgendaError::NotAnswering));
    let mut busy = 0;
    for _ in 0..200 {
        match agenda.run("agenda", &env()).await {
            Err(AgendaError::Busy) => busy += 1,
            other => panic!("a call got past a hung one: {other:?}"),
        }
    }
    assert_eq!(busy, 200);
    assert_eq!(agenda.worker().outstanding(), 1);
    assert_eq!(agenda.worker().most_outstanding(), 1, "calls stacked behind a hung EventKit");
    assert!(fake.calls() <= 1, "{} calls reached a hung store", fake.calls());
    assert!(fake.most_at_once() <= 1);

    // When EventKit comes back, so does the calendar.
    fake.open();
    let mut answered = false;
    for _ in 0..1_000 {
        if agenda.worker().outstanding() == 0 {
            answered = matches!(agenda.run("agenda", &env()).await, Ok(AgendaAnswer::Day { .. }));
            break;
        }
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    assert!(answered, "the calendar did not answer once EventKit did");
}

#[tokio::test]
async fn reading_as_you_type_against_a_hung_eventkit_never_stacks_either() {
    let fake = FakeEventStore::granted();
    fake.shut();
    let agenda = agenda(&fake);
    for _ in 0..200 {
        assert_eq!(agenda.peek("agenda", &env()).await, None);
    }
    assert_eq!(agenda.worker().most_outstanding(), 1);
    assert!(fake.calls() <= 1);
    fake.open();
}

#[tokio::test]
async fn a_store_that_sends_a_hundred_thousand_events_is_cut_to_the_cap_and_counted() {
    let fake = FakeEventStore::granted();
    for i in 0..100_000 {
        fake.add_event(event(&format!("Event {i}")));
    }
    let agenda = agenda(&fake);
    let Ok(AgendaAnswer::Day { events, more, .. }) = agenda.run("agenda", &env()).await else { panic!("no day") };
    assert_eq!(events.len(), EVENTS_CAP);
    assert_eq!(more as usize, 100_000 - EVENTS_CAP);
}

#[tokio::test]
async fn an_event_title_of_a_megabyte_is_cut_for_the_row() {
    let fake = FakeEventStore::granted();
    fake.add_event(event(&"x".repeat(1024 * 1024)));
    let agenda = agenda(&fake);
    let Ok(AgendaAnswer::Day { events, .. }) = agenda.run("agenda", &env()).await else { panic!("no day") };
    assert!(events[0].title.chars().count() <= 200);
}

#[tokio::test]
async fn denied_is_said_and_allowed_later_in_system_settings_reads_without_asking_again() {
    let fake = FakeEventStore::granted();
    fake.set_access(AgendaEntity::Events, AgendaAccess::Denied);
    let agenda = agenda(&fake);
    assert!(matches!(agenda.run("next meeting", &env()).await, Ok(AgendaAnswer::NeedsAccess { denied: true, .. })));
    fake.set_access(AgendaEntity::Events, AgendaAccess::FullAccess);
    assert!(matches!(agenda.run("next meeting", &env()).await, Ok(AgendaAnswer::Next { .. })));
    assert_eq!(fake.prompts(), 0, "a decision the user made was asked again");
}

#[tokio::test]
async fn access_revoked_between_the_check_and_the_read_is_said_and_reads_nothing() {
    let fake = FakeEventStore::granted();
    fake.add_event(event("Secret meeting"));
    // Call 1 is the check; access goes before call 2, the read.
    fake.revoke_at_call(2, AgendaEntity::Events);
    let agenda = agenda(&fake);
    let answer = agenda.run("agenda", &env()).await.unwrap();
    assert!(matches!(answer, AgendaAnswer::NeedsAccess { denied: true, .. }), "{answer:?}");
}

#[tokio::test]
async fn access_revoked_between_the_check_and_the_write_writes_nothing() {
    let fake = FakeEventStore::granted();
    fake.revoke_at_call(2, AgendaEntity::Reminders);
    let agenda = agenda(&fake);
    let answer = agenda.run("remind me to call Sam", &env()).await.unwrap();
    assert!(matches!(answer, AgendaAnswer::NeedsAccess { denied: true, .. }), "{answer:?}");
    assert!(fake.reminders().is_empty());
}

#[tokio::test]
async fn restricted_by_a_profile_says_so_and_never_asks() {
    let fake = FakeEventStore::unasked();
    fake.set_access(AgendaEntity::Reminders, AgendaAccess::Restricted);
    let agenda = agenda(&fake);
    let answer = agenda.run("remind me to call Sam", &env()).await.unwrap();
    assert!(matches!(answer, AgendaAnswer::NeedsAccess { restricted: true, .. }), "{answer:?}");
    assert_eq!(fake.prompts(), 0);
}

#[tokio::test]
async fn a_prompt_nobody_answers_is_said_and_holds_the_one_slot() {
    // The user walks away from macOS's question: the request blocks. The row says the calendar did
    // not answer; nothing queues behind it.
    let fake = FakeEventStore::unasked();
    // Call 1, the check, answers "never asked"; call 2, the request, waits on the user for good.
    fake.shut_at_call(2);
    let agenda = agenda(&fake);
    assert_eq!(agenda.run("agenda", &env()).await, Err(AgendaError::NotAnswering));
    assert_eq!(agenda.run("remind me to call Sam", &env()).await, Err(AgendaError::Busy));
    assert_eq!(agenda.worker().most_outstanding(), 1);
    fake.open();
}

#[tokio::test]
async fn a_reminder_whose_write_goes_unanswered_is_never_called_unwritten() {
    // The write is not stopped when the wait ends — EventKit has no way to stop it — so it can
    // still land. "Calendar did not answer. Try again in a moment." invites the second ↵ that makes
    // it two reminders, the first with no ⌘Z. The row has to say it may still be added.
    let fake = FakeEventStore::granted();
    // Call 1, the check, answers; call 2, the write, hangs.
    fake.shut_at_call(2);
    let calendar = agenda(&fake);
    let err = calendar.run("remind me to call Sam", &env()).await.unwrap_err();
    assert_ne!(err, AgendaError::NotAnswering, "an unanswered write was reported as an unanswered read");
    let said = err.to_string();
    assert!(said.contains("call Sam") && said.contains("Reminders"), "{said}");
    assert!(!said.to_lowercase().contains("try again"), "a write that may yet land was called a failure: {said}");
    // And it does land, once EventKit answers.
    fake.open();
    for _ in 0..1_000 {
        if calendar.worker().outstanding() == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    assert_eq!(fake.reminders().len(), 1);

    // A read that goes unanswered changed nothing, so it keeps its plain sentence.
    let fake = FakeEventStore::granted();
    fake.shut_at_call(2);
    let calendar = agenda(&fake);
    assert_eq!(calendar.run("agenda", &env()).await, Err(AgendaError::NotAnswering));
    fake.open();
}

#[tokio::test]
async fn a_store_call_that_throws_is_a_failure_on_the_row_and_the_calendar_still_works() {
    let fake = FakeEventStore::granted();
    let agenda = agenda(&fake);
    fake.panic_next();
    assert!(matches!(agenda.run("agenda", &env()).await, Err(AgendaError::Store(_))));
    assert!(matches!(agenda.run("agenda", &env()).await, Ok(AgendaAnswer::Day { .. })));
}

#[tokio::test]
async fn undoing_a_reminder_already_deleted_in_reminders_is_not_an_error() {
    let fake = FakeEventStore::granted();
    let agenda = agenda(&fake);
    let Ok(AgendaAnswer::Added { undo_token, .. }) = agenda.run("remind me to call Sam", &env()).await else { panic!() };
    // The user deleted it in Reminders first.
    let (id, _) = fake.reminders().remove(0);
    let remover = fake.clone();
    agenda
        .worker()
        .submit(move |_store| {
            use dibs_lib::agenda::store::EventStore;
            remover.remove_reminder(&id)
        })
        .unwrap()
        .await
        .unwrap()
        .unwrap();
    assert_eq!(agenda.undo(&undo_token, &env()).await, Ok(()));
}

#[tokio::test]
async fn a_thousand_returns_on_a_reminder_add_a_thousand_reminders_one_at_a_time() {
    // Not a stacking test — each ↵ is the user's own — but every one runs alone on the thread.
    let fake = FakeEventStore::granted();
    let agenda = agenda(&fake);
    for _ in 0..1_000 {
        assert!(matches!(agenda.run("remind me to drink water", &env()).await, Ok(AgendaAnswer::Added { .. })));
    }
    assert_eq!(fake.reminders().len(), 1_000);
    assert_eq!(fake.most_at_once(), 1);
}
