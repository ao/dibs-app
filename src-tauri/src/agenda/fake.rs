//! An [`EventStore`] in memory, for the tests and `tests/chaos_eventkit.rs`.
//!
//! **It refuses what EventKit refuses** (AGENTS.md §1.5's corollary): no events are read and no
//! reminder is added without the access that would allow it, whatever the test set up — so a
//! test that forgets to grant access fails, as the real Mac would, instead of passing on a
//! lenient double. It counts every call, can be made to hang (a gate the test opens), and can have
//! its access taken away mid-session, the way System Settings can.
//!
//! **And it answers as EventKit does**: earliest first and at most `limit` events, the way the
//! Swift side cuts them (`EventKit.swift`) — a fake that sent everything hid that "…and N more"
//! could never pass 1 on a real Mac. A store made before a grant that came from System Settings
//! sees nothing until it is reset ([`FakeEventStore::stale_until_reset`]), as an `EKEventStore`
//! does.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use super::store::{AgendaAccess, AgendaEntity, CalendarEvent, EventList, EventStore, NewReminder, StoreError};

/// A shared handle on the fake's state, so the test keeps one while the worker owns the store.
#[derive(Debug, Default, Clone)]
pub struct FakeEventStore {
    inner: Arc<Inner>,
}

#[derive(Debug, Default)]
struct Inner {
    state: Mutex<State>,
    /// Calls of any kind.
    calls: AtomicUsize,
    /// Calls in progress right now, and the most there ever were at once.
    inside: AtomicUsize,
    most_inside: AtomicUsize,
    gate: Gate,
}

#[derive(Debug, Default)]
struct State {
    access: HashMap<AgendaEntityKey, AgendaAccess>,
    /// What the user answers when asked.
    answer: HashMap<AgendaEntityKey, bool>,
    events: Vec<CalendarEvent>,
    reminders: Vec<(String, NewReminder)>,
    next_id: u64,
    prompts: usize,
    fail_next: Option<String>,
    panic_next: bool,
    /// Panic at this call, before it runs — a throw at one particular call.
    panic_at: Option<usize>,
    /// Whether a grant made outside the store leaves it blind until [`EventStore::reset`].
    stale_mode: bool,
    /// Blind now: a grant arrived and the store has not been reset since.
    stale: bool,
    resets: usize,
    /// Take this entity's access away once this many calls have been made — between a check
    /// and the read it allowed, the window System Settings can close at any time.
    revoke_at: Option<(usize, AgendaEntity)>,
    /// Shut the gate when the call count reaches this — a hang at one particular call.
    shut_at: Option<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct AgendaEntityKey(u8);

fn key(entity: AgendaEntity) -> AgendaEntityKey {
    AgendaEntityKey(match entity {
        AgendaEntity::Events => 0,
        AgendaEntity::Reminders => 1,
    })
}

/// While shut, every call waits inside the store — a hung EventKit.
#[derive(Debug, Default)]
struct Gate {
    shut: Mutex<bool>,
    opened: Condvar,
}

impl FakeEventStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Never asked, for both entities, and the user will say yes.
    pub fn unasked() -> Self {
        let fake = Self::new();
        fake.set_access(AgendaEntity::Events, AgendaAccess::NotDetermined);
        fake.set_access(AgendaEntity::Reminders, AgendaAccess::NotDetermined);
        fake.answer_prompt(AgendaEntity::Events, true);
        fake.answer_prompt(AgendaEntity::Reminders, true);
        fake
    }

    /// Full access to both.
    pub fn granted() -> Self {
        let fake = Self::new();
        fake.set_access(AgendaEntity::Events, AgendaAccess::FullAccess);
        fake.set_access(AgendaEntity::Reminders, AgendaAccess::FullAccess);
        fake
    }

    pub fn set_access(&self, entity: AgendaEntity, access: AgendaAccess) {
        let mut state = self.inner.state.lock().unwrap();
        let before = state.access.insert(key(entity), access);
        // System Settings granted it behind the store's back: EventKit's store goes on seeing what
        // it saw when it was made, until it is reset.
        if state.stale_mode && access == AgendaAccess::FullAccess && before != Some(AgendaAccess::FullAccess) {
            state.stale = true;
        }
    }

    /// From now on, a grant made outside the store ([`Self::set_access`]) leaves it seeing no events
    /// until it is reset — what an `EKEventStore` made before the grant does.
    pub fn stale_until_reset(&self) {
        self.inner.state.lock().unwrap().stale_mode = true;
    }

    /// How many times the store was reset.
    pub fn resets(&self) -> usize {
        self.inner.state.lock().unwrap().resets
    }

    /// Panic at call `calls` — the request for access, say, rather than the status check before it.
    pub fn panic_at_call(&self, calls: usize) {
        self.inner.state.lock().unwrap().panic_at = Some(calls);
    }

    /// What the user will answer the next time macOS asks.
    pub fn answer_prompt(&self, entity: AgendaEntity, yes: bool) {
        self.inner.state.lock().unwrap().answer.insert(key(entity), yes);
    }

    /// Take access away, as System Settings does while Dibs runs.
    pub fn revoke(&self, entity: AgendaEntity) {
        self.set_access(entity, AgendaAccess::Denied);
    }

    pub fn add_event(&self, event: CalendarEvent) {
        self.inner.state.lock().unwrap().events.push(event);
    }

    /// The next read or write fails with EventKit's own words. Not a status check or a request:
    /// those are not where EventKit fails with a sentence, and a failed check would only send the
    /// service on to ask.
    pub fn fail_next(&self, message: &str) {
        self.inner.state.lock().unwrap().fail_next = Some(message.to_owned());
    }

    /// The next call panics, as an Objective-C exception crossing the bridge would.
    pub fn panic_next(&self) {
        self.inner.state.lock().unwrap().panic_next = true;
    }

    /// Revoke `entity` when the call count reaches `calls`, before that call runs.
    pub fn revoke_at_call(&self, calls: usize, entity: AgendaEntity) {
        self.inner.state.lock().unwrap().revoke_at = Some((calls, entity));
    }

    /// Hang from call `calls` on: the first `calls - 1` answer, that one and every later one wait.
    pub fn shut_at_call(&self, calls: usize) {
        self.inner.state.lock().unwrap().shut_at = Some(calls);
    }

    /// Make every call wait inside the store until [`Self::open`].
    pub fn shut(&self) {
        *self.inner.gate.shut.lock().unwrap() = true;
    }

    pub fn open(&self) {
        *self.inner.gate.shut.lock().unwrap() = false;
        self.inner.gate.opened.notify_all();
    }

    pub fn calls(&self) -> usize {
        self.inner.calls.load(Ordering::SeqCst)
    }

    /// The most calls that were ever inside the store at once.
    pub fn most_at_once(&self) -> usize {
        self.inner.most_inside.load(Ordering::SeqCst)
    }

    pub fn prompts(&self) -> usize {
        self.inner.state.lock().unwrap().prompts
    }

    pub fn reminders(&self) -> Vec<(String, NewReminder)> {
        self.inner.state.lock().unwrap().reminders.clone()
    }

    /// Count the call, wait at the gate while it is shut, and fail it when a failure is queued.
    fn enter(&self) -> Result<Inside<'_>, StoreError> {
        self.enter_as(false)
    }

    /// [`Self::enter`] for a read or a write, which a queued failure applies to.
    fn enter_operation(&self) -> Result<Inside<'_>, StoreError> {
        self.enter_as(true)
    }

    fn enter_as(&self, operation: bool) -> Result<Inside<'_>, StoreError> {
        let calls = self.inner.calls.fetch_add(1, Ordering::SeqCst) + 1;
        {
            let mut state = self.inner.state.lock().unwrap();
            if state.shut_at.is_some_and(|at| calls >= at) {
                state.shut_at = None;
                *self.inner.gate.shut.lock().unwrap() = true;
            }
        }
        let now = self.inner.inside.fetch_add(1, Ordering::SeqCst) + 1;
        self.inner.most_inside.fetch_max(now, Ordering::SeqCst);
        let inside = Inside { fake: self };
        let mut shut = self.inner.gate.shut.lock().unwrap();
        while *shut {
            shut = self.inner.gate.opened.wait(shut).unwrap();
        }
        drop(shut);
        let mut state = self.inner.state.lock().unwrap();
        if let Some((at, entity)) = state.revoke_at {
            if calls >= at {
                state.revoke_at = None;
                state.access.insert(key(entity), AgendaAccess::Denied);
            }
        }
        let panic_here = state.panic_at.is_some_and(|at| calls >= at);
        if panic_here {
            state.panic_at = None;
        }
        if std::mem::take(&mut state.panic_next) || panic_here {
            drop(state);
            panic!("the fake EventKit threw, as asked");
        }
        if operation {
            if let Some(message) = state.fail_next.take() {
                return Err(StoreError::Failed(message));
            }
        }
        Ok(inside)
    }

    fn access_now(&self, entity: AgendaEntity) -> AgendaAccess {
        self.inner.state.lock().unwrap().access.get(&key(entity)).copied().unwrap_or(AgendaAccess::NotDetermined)
    }

    /// EventKit's own rule, kept here so a test cannot read what the Mac would refuse.
    fn require(&self, entity: AgendaEntity, write: bool) -> Result<(), StoreError> {
        match self.access_now(entity) {
            AgendaAccess::FullAccess => Ok(()),
            AgendaAccess::WriteOnly if write => Ok(()),
            _ => Err(StoreError::NotAllowed),
        }
    }
}

/// One call inside the store; leaving is counted when it drops.
struct Inside<'a> {
    fake: &'a FakeEventStore,
}

impl Drop for Inside<'_> {
    fn drop(&mut self) {
        self.fake.inner.inside.fetch_sub(1, Ordering::SeqCst);
    }
}

impl EventStore for FakeEventStore {
    fn access(&self, entity: AgendaEntity) -> AgendaAccess {
        // Counted, gated and able to panic like every call; never failed (`fail_next`).
        let _inside = self.enter();
        self.access_now(entity)
    }

    fn request_access(&self, entity: AgendaEntity) -> Result<bool, StoreError> {
        let _inside = self.enter()?;
        let mut state = self.inner.state.lock().unwrap();
        let current = state.access.get(&key(entity)).copied().unwrap_or(AgendaAccess::NotDetermined);
        // macOS asks once: a decided entity is answered from the decision, with no prompt.
        match current {
            AgendaAccess::FullAccess => return Ok(true),
            AgendaAccess::Denied | AgendaAccess::Restricted => return Ok(false),
            AgendaAccess::NotDetermined | AgendaAccess::WriteOnly => {}
        }
        state.prompts += 1;
        let yes = state.answer.get(&key(entity)).copied().unwrap_or(false);
        state.access.insert(key(entity), if yes { AgendaAccess::FullAccess } else { AgendaAccess::Denied });
        Ok(yes)
    }

    fn events(&self, from: i64, to: i64, limit: usize) -> Result<EventList, StoreError> {
        let _inside = self.enter_operation()?;
        self.require(AgendaEntity::Events, false)?;
        let state = self.inner.state.lock().unwrap();
        if state.stale {
            // Granted, and blind: EventKit answers a store that has not looked again with nothing.
            return Ok(EventList::default());
        }
        // EventKit's way (`EventKit.swift`): earliest first, cut to `limit`, and counted.
        let mut found: Vec<CalendarEvent> = state.events.iter().filter(|e| e.start < to && e.end > from).cloned().collect();
        found.sort_by_key(|e| e.start);
        let total = found.len();
        found.truncate(limit);
        Ok(EventList { events: found, total })
    }

    fn add_reminder(&self, reminder: &NewReminder) -> Result<String, StoreError> {
        let _inside = self.enter_operation()?;
        self.require(AgendaEntity::Reminders, true)?;
        let mut state = self.inner.state.lock().unwrap();
        state.next_id += 1;
        let id = format!("fake-reminder-{}", state.next_id);
        state.reminders.push((id.clone(), reminder.clone()));
        Ok(id)
    }

    fn remove_reminder(&self, id: &str) -> Result<bool, StoreError> {
        let _inside = self.enter_operation()?;
        self.require(AgendaEntity::Reminders, true)?;
        let mut state = self.inner.state.lock().unwrap();
        let before = state.reminders.len();
        state.reminders.retain(|(rid, _)| rid != id);
        Ok(state.reminders.len() < before)
    }

    fn reset(&self) {
        let _inside = self.enter();
        let mut state = self.inner.state.lock().unwrap();
        state.resets += 1;
        state.stale = false;
    }
}
