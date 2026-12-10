//! The one thread every EventKit call runs on, with room for one call.
//!
//! ## Why one, and why a queue of one
//!
//! EventKit can block: the permission prompt holds its call until the user answers, a first read
//! after login waits on the calendar daemon, and a store whose daemon is wedged does not return at
//! all. A call per Tokio task would park a runtime worker per keystroke; a call per thread would
//! leave a thread behind per press of ↵ against a hung daemon — the stacking this exists to stop.
//!
//! So there is one thread, it owns the store, and **at most one call is outstanding** — queued or
//! running. [`Worker::submit`] takes the one slot or answers [`Busy`] at once; it never waits for
//! it. A hung EventKit therefore costs one thread and one call, however many times the user
//! presses ↵, and every press after the first is told the calendar is busy rather than queued
//! behind a call that will never return. The count is kept ([`Worker::outstanding`],
//! [`Worker::most_outstanding`]) because "never more than one" is the claim the chaos tests
//! assert — by counting, not by timing.
//!
//! A call that panics does not take the thread with it: the slot is given back, and its caller is
//! told it failed.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{sync_channel, SyncSender};
use std::sync::Arc;

use tokio::sync::oneshot;

use super::store::EventStore;

/// The slot was taken: a call is already queued or running.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("Calendar is still answering the last request.")]
pub struct Busy;

type Job = Box<dyn FnOnce(&dyn EventStore) + Send>;

/// Who holds the one slot. A read as you type gives way to ↵ (`agenda::Agenda`), so a ↵ that finds
/// the slot taken has to know whose it is — and know it **from the same atomic step that found it
/// taken**: two reads, a count and then the slot, left a moment in which a new read could take the
/// slot after ↵ had looked and before it tried.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Holder {
    /// ↵, or any call that is not a read as you type.
    Call = 1,
    /// A read as you type.
    Peek = 2,
}

impl Holder {
    fn from_slot(value: usize) -> Self {
        if value == Holder::Peek as usize {
            Holder::Peek
        } else {
            Holder::Call
        }
    }
}

/// Why [`Worker::try_submit`] did not take a call — with the call given back when it can be.
pub enum Refused<F> {
    /// The slot is taken, by `by`; the call, untouched.
    Held { by: Holder, call: F },
    /// The thread is gone.
    Gone,
}

/// The one slot, given back when dropped — at the end of a call, in a panic, or with a job the
/// thread never took — and **then** anyone waiting for it told, so nobody woken finds it taken.
struct Slot {
    slot: Arc<AtomicUsize>,
    freed: Arc<tokio::sync::Notify>,
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.slot.store(0, Ordering::SeqCst);
        self.freed.notify_waiters();
    }
}

/// The EventKit thread.
pub struct Worker {
    jobs: SyncSender<Job>,
    /// `0` free, or the [`Holder`] that has it.
    slot: Arc<AtomicUsize>,
    most: Arc<AtomicUsize>,
    /// Told each time the slot is given back.
    freed: Arc<tokio::sync::Notify>,
}

impl Worker {
    /// Start the thread, which owns `store` from here on.
    pub fn start(store: Box<dyn EventStore>) -> std::io::Result<Self> {
        // Room for the one call: `submit` only sends after taking the slot, so this never blocks.
        let (jobs, inbox) = sync_channel::<Job>(1);
        let slot = Arc::new(AtomicUsize::new(0));
        std::thread::Builder::new().name("dibs-eventkit".into()).spawn(move || {
            for job in inbox {
                // A call that panics — an Objective-C exception the bridge let through — drops its
                // answer's sender, which its caller reads as a failure; the thread lives on.
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| job(store.as_ref())));
            }
        })?;
        Ok(Self { jobs, slot, most: Arc::new(AtomicUsize::new(0)), freed: Arc::new(tokio::sync::Notify::new()) })
    }

    /// Run `call` on the thread, if the slot is free; its answer arrives on the receiver. A
    /// receiver that errors means the call panicked, or the thread is gone.
    pub fn submit<T: Send + 'static>(
        &self,
        call: impl FnOnce(&dyn EventStore) -> T + Send + 'static,
    ) -> Result<oneshot::Receiver<T>, Busy> {
        self.try_submit(Holder::Call, call).map_err(|_| Busy)
    }

    /// [`Self::submit`], as `holder` — and, when the slot is taken, who took it and the call back,
    /// read in the one compare-and-swap that failed to take it.
    pub fn try_submit<T: Send + 'static, F: FnOnce(&dyn EventStore) -> T + Send + 'static>(
        &self,
        holder: Holder,
        call: F,
    ) -> Result<oneshot::Receiver<T>, Refused<F>> {
        // Take the slot or say who has it — never wait for it.
        if let Err(held) = self.slot.compare_exchange(0, holder as usize, Ordering::SeqCst, Ordering::SeqCst) {
            return Err(Refused::Held { by: Holder::from_slot(held), call });
        }
        // Measured, not assumed: what is outstanding now, which is the claim the tests hold to one.
        self.most.fetch_max(self.outstanding(), Ordering::SeqCst);
        let (answer, receiver) = oneshot::channel();
        let slot = Slot { slot: self.slot.clone(), freed: self.freed.clone() };
        let job: Job = Box::new(move |store| {
            // Declared in this order so they drop in the other: the slot is free *before* the
            // caller hears back — or hears, from a panic, that there is no answer — so a caller
            // that has its answer never sees the slot still taken.
            let answer = answer;
            let slot = slot;
            let value = call(store);
            drop(slot);
            // A caller that stopped waiting dropped the receiver; the answer goes nowhere.
            let _ = answer.send(value);
        });
        if self.jobs.try_send(job).is_err() {
            // The thread is gone (it cannot be full: the slot was free). The job, and its slot
            // guard with it, came back in the error and was dropped: the slot is free again.
            return Err(Refused::Gone);
        }
        Ok(receiver)
    }

    /// Resolves the next time the slot is given back. Made — and `enable`d — before a
    /// [`Self::try_submit`] that may find it taken, so a release in between is not missed.
    pub fn freed(&self) -> tokio::sync::futures::Notified<'_> {
        self.freed.notified()
    }

    /// Calls queued or running now: 0 or 1.
    pub fn outstanding(&self) -> usize {
        usize::from(self.slot.load(Ordering::SeqCst) != 0)
    }

    /// The most that were ever outstanding at once.
    pub fn most_outstanding(&self) -> usize {
        self.most.load(Ordering::SeqCst)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agenda::fake::FakeEventStore;
    use crate::agenda::store::{AgendaAccess, AgendaEntity};

    #[tokio::test]
    async fn a_call_runs_on_the_thread_and_its_answer_comes_back() {
        let fake = FakeEventStore::granted();
        let worker = Worker::start(Box::new(fake.clone())).unwrap();
        let answer = worker.submit(|store| store.access(AgendaEntity::Events)).unwrap().await.unwrap();
        assert_eq!(answer, AgendaAccess::FullAccess);
        assert_eq!(worker.outstanding(), 0);
        assert_eq!(fake.calls(), 1);
    }

    #[tokio::test]
    async fn the_calls_run_one_after_another_never_two_at_once() {
        let fake = FakeEventStore::granted();
        let worker = Worker::start(Box::new(fake.clone())).unwrap();
        for _ in 0..100 {
            worker.submit(|store| store.access(AgendaEntity::Events)).unwrap().await.unwrap();
        }
        assert_eq!(fake.calls(), 100);
        assert_eq!(fake.most_at_once(), 1);
        assert_eq!(worker.most_outstanding(), 1);
    }

    #[tokio::test]
    async fn while_a_call_hangs_every_other_is_turned_away_and_never_queued() {
        let fake = FakeEventStore::granted();
        fake.shut();
        let worker = Worker::start(Box::new(fake.clone())).unwrap();
        let hung = worker.submit(|store| store.access(AgendaEntity::Events)).unwrap();
        let mut refused = 0;
        for _ in 0..1_000 {
            if worker.submit(|store| store.access(AgendaEntity::Events)).is_err() {
                refused += 1;
            }
        }
        assert_eq!(refused, 1_000, "a call was queued behind a hung one");
        assert_eq!(worker.outstanding(), 1);
        assert_eq!(worker.most_outstanding(), 1);
        // The store saw at most the one call — it may not have been picked up yet.
        assert!(fake.calls() <= 1);
        fake.open();
        assert_eq!(hung.await.unwrap(), AgendaAccess::FullAccess);
        // The slot is free again once the call is back.
        assert!(worker.submit(|store| store.access(AgendaEntity::Events)).unwrap().await.is_ok());
        assert_eq!(fake.calls(), 2);
    }

    #[tokio::test]
    async fn a_refused_call_learns_who_holds_the_slot_from_the_same_step_and_gets_its_call_back() {
        let fake = FakeEventStore::granted();
        fake.shut();
        let worker = Worker::start(Box::new(fake.clone())).unwrap();
        let Ok(held) = worker.try_submit(Holder::Peek, |store| store.access(AgendaEntity::Events)) else { panic!("the slot was free") };
        let Err(Refused::Held { by, call }) = worker.try_submit(Holder::Call, |store| store.access(AgendaEntity::Reminders)) else {
            panic!("a second call took a taken slot")
        };
        assert_eq!(by, Holder::Peek, "the refusal named the wrong holder");
        // Told only once the slot is free: registered now, before the holder ends.
        let freed = worker.freed();
        tokio::pin!(freed);
        freed.as_mut().enable();
        fake.open();
        assert_eq!(held.await.unwrap(), AgendaAccess::FullAccess);
        tokio::time::timeout(std::time::Duration::from_secs(5), freed).await.expect("never told the slot was free");
        assert_eq!(worker.outstanding(), 0);
        // And the call given back is the call: it runs, now the slot is free.
        assert_eq!(worker.submit(call).unwrap().await.unwrap(), AgendaAccess::FullAccess);
    }

    #[tokio::test]
    async fn a_call_that_panics_gives_the_slot_back_and_the_thread_lives_on() {
        let fake = FakeEventStore::granted();
        let worker = Worker::start(Box::new(fake.clone())).unwrap();
        let panicked = worker.submit(|_store| -> u8 { panic!("EventKit threw") }).unwrap();
        assert!(panicked.await.is_err(), "a panicked call must read as failed, not as an answer");
        assert_eq!(worker.outstanding(), 0);
        assert_eq!(worker.submit(|store| store.access(AgendaEntity::Reminders)).unwrap().await.unwrap(), AgendaAccess::FullAccess);
    }

    #[tokio::test]
    async fn a_caller_that_gave_up_waiting_does_not_take_the_thread_with_it() {
        // The command stops waiting on a hung call (its own timeout) and drops the receiver; when
        // the call does come back, the answer goes nowhere and the slot is free.
        let fake = FakeEventStore::granted();
        fake.shut();
        let worker = Worker::start(Box::new(fake.clone())).unwrap();
        drop(worker.submit(|store| store.access(AgendaEntity::Events)).unwrap());
        fake.open();
        let mut freed = false;
        // A deadline, not a count of yields: under the whole suite's load (the container release gate,
        // 2026-12-07) a count ran out in milliseconds, before the thread or task it waits for was scheduled.
        let give_up_at = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while std::time::Instant::now() < give_up_at {
            if worker.outstanding() == 0 {
                freed = true;
                break;
            }
            tokio::task::yield_now().await;
            std::thread::yield_now();
        }
        assert!(freed, "the slot of an abandoned call was never given back");
    }
}
