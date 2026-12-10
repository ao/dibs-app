//! Calendar and Reminders from the field: `next meeting`, `agenda`, `tomorrow`,
//! `remind me at 5 to call Sam`.
//!
//! ## What happens when
//!
//! | Moment | What runs | EventKit? |
//! |---|---|---|
//! | Typing | [`Agenda::preview`] — the grammar, with the clock: the row and the moment it resolved to | **never** |
//! | Typing, with `agenda.readAsYouType` on | [`Agenda::peek`] — a *read*, and only once access was already granted | reads, never asks, never writes |
//! | ↵ | [`Agenda::run_previewed`] — the text is **read again here**, from the field's text, at the instant its row was drawn (the row's [`PreviewStamp`]), and acted on | asks the first time; reads; writes |
//! | ⌘Z within 30 s of a new reminder | [`Agenda::undo`] — the reminder is removed | removes |
//!
//! **The webview never supplies a reminder's fields.** ↵ sends the field's text and the row's
//! stamp, which this module made and checks; the title and the due time are what it reads out of
//! the text at the stamp's instant — the moment the row showed, so a ↵ just past midnight or the
//! hour acts on what the user saw, and a moment passed by then is said, not written. A stale row, a
//! crafted call or a race with a keystroke can only ever write what the user's own text says.
//!
//! **Permission is asked on first explicit use**, not at launch and not while typing: the first ↵
//! on a calendar row is the user asking Dibs to look, which is when macOS's question makes sense.
//! On macOS 14+ that is full access (`requestFullAccessToEvents`/`…Reminders`); on macOS 13 the
//! older single grant (`platform/macos/native/eventkit.rs`). A denial is said, with the way to
//! change it (System Settings › Privacy & Security), never retried behind the user's back.
//!
//! **Every EventKit call is on one thread with room for one call** ([`worker`]), so a hung
//! calendar daemon costs one thread and tells every later ↵ that the calendar is busy.

pub mod aside;
pub mod commands;
pub mod fake;
pub mod grammar;
pub mod store;
pub mod worker;

use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::answers::Env;
use crate::settings::Settings;

use grammar::{Day, Due, Intent};
use store::{AgendaAccess, AgendaEntity, CalendarEvent, DueParts, EventStatus, NewReminder, StoreError};
use worker::Worker;

/// The setting for the whole feature. On by default: nothing is read until ↵, and macOS asks
/// before the first read.
pub const KEY_ENABLED: &str = "agenda.enabled";

/// Read the calendar as you type, once access is granted. Off by default: a read per settled
/// keystroke is the calendar daemon's time, and most people want the row, not the read.
pub const KEY_READ_AS_YOU_TYPE: &str = "agenda.readAsYouType";

pub fn enabled(settings: &Settings) -> bool {
    settings.get_bool(KEY_ENABLED) != Some(false)
}

pub fn reads_as_you_type(settings: &Settings) -> bool {
    settings.get_bool(KEY_READ_AS_YOU_TYPE) == Some(true)
}

/// How long ⌘Z can take back a reminder just added.
pub const UNDO_WINDOW: Duration = Duration::from_secs(30);

/// Events one day's answer lists; the rest are counted.
pub const EVENTS_CAP: usize = 50;

/// How far ahead "next meeting" looks.
pub const NEXT_WITHIN_DAYS: i64 = 7;

/// How long a read or a write may go unanswered before the row says the calendar is not
/// answering. The call itself is not stopped — EventKit has no way to — but it holds the one slot,
/// so nothing stacks behind it.
pub const CALL_WAIT: Duration = Duration::from_secs(15);

/// How long macOS's question may wait for the user.
pub const PROMPT_WAIT: Duration = Duration::from_secs(10 * 60);

/// What a row is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub enum AgendaKind {
    Next,
    Day,
    Remind,
}

/// The row, drawn as the user types: what it will do and the moment it resolved to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct AgendaPreview {
    /// The text this reads, trimmed — so a reply that lands after another keystroke is not drawn.
    pub query: String,
    pub kind: AgendaKind,
    /// `Next meeting`, `Today's agenda`, `Remind me: call Sam`.
    pub title: String,
    /// The resolved moment: `Today, 5:00 PM`, `In 20 minutes · 10:20 AM`, `Wed 28 Oct`.
    pub when: String,
    pub entity: AgendaEntity,
    /// ↵ adds something to the user's Reminders.
    pub writes: bool,
    /// Handed back with ↵ ([`Agenda::run_previewed`]), so ↵ acts on the moment this row said.
    pub stamp: PreviewStamp,
}

/// What a row was drawn from, handed back with ↵: the instant its moment was resolved at, and a
/// check that ties that instant to the row's text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct PreviewStamp {
    /// The instant, as `jiff` writes a timestamp (RFC 3339).
    pub as_of: String,
    pub check: String,
}

/// One event in an answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct AgendaEventRow {
    pub title: String,
    /// `10:00 AM – 11:00 AM`, `All day`.
    pub time: String,
    pub calendar: String,
    pub location: Option<String>,
    /// Going on now.
    pub now: bool,
}

/// What ↵ (or a read as you type) found or did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(tag = "type", rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub enum AgendaAnswer {
    /// One day's events, earliest first.
    // `rename_all` on each variant: on the enum it renames the variants and leaves their fields
    // as Rust spells them, which put `undo_token` on the wire beside `camelCase` everywhere else.
    #[serde(rename_all = "camelCase")]
    Day {
        query: String,
        title: String,
        events: Vec<AgendaEventRow>,
        /// Events past [`EVENTS_CAP`], not listed.
        more: u32,
    },
    /// What is on now, and the next thing after it.
    #[serde(rename_all = "camelCase")]
    Next { query: String, current: Vec<AgendaEventRow>, next: Option<AgendaEventRow>, when: Option<String> },
    /// A reminder was added; ⌘Z removes it until [`UNDO_WINDOW`] has passed.
    #[serde(rename_all = "camelCase")]
    Added {
        query: String,
        title: String,
        when: String,
        undo_token: String,
        undo_seconds: u32,
    },
    /// macOS has not given access. `denied`: the user said no, so System Settings is the way;
    /// `restricted`: a profile forbids it.
    #[serde(rename_all = "camelCase")]
    NeedsAccess { query: String, entity: AgendaEntity, denied: bool, restricted: bool, message: String },
}

/// Why nothing was found or done.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AgendaError {
    #[error("Calendar and Reminders are switched off in Settings › Calendar & Reminders.")]
    Disabled,
    #[error("That is not something Dibs can ask the calendar.")]
    NotACalendarQuery,
    #[error("Calendar is still answering the last request.")]
    Busy,
    #[error("Calendar did not answer. Try again in a moment.")]
    NotAnswering,
    /// A reminder's write went unanswered within [`CALL_WAIT`]. EventKit cannot be told to stop,
    /// so it may still land — and [`Self::NotAnswering`]'s "try again" would make it two, the
    /// first with no ⌘Z. So it is said as what it is.
    #[error("Reminders has not answered yet, so “{title}” may still be added. Look in Reminders before you add it again.")]
    WriteUnconfirmed { title: String },
    /// Access was taken away between the check and the call. ↵ reports it as [`AgendaAnswer::NeedsAccess`].
    #[error("macOS has not given Dibs access to this.")]
    NotAllowed,
    #[error("{0}")]
    Store(String),
    #[error("It is too late to undo that here — remove it in Reminders.")]
    UndoExpired,
    #[error("There is nothing to undo.")]
    NothingToUndo,
    #[error("The text changed since its row was drawn, so nothing was asked. Press ↵ again on the row as it is now.")]
    RowChanged,
    #[error("“{when}” has passed since its row was drawn, so nothing was added. Type the time again for the next one.")]
    MomentPassed { when: String },
}

/// Puts macOS's question where the user can see it. The panel sits above ordinary windows, so
/// the prompt could open behind it (the measured answer is in `platform/macos/native/eventkit.rs`).
pub trait PromptHost: Send + Sync {
    fn before_prompt(&self);
    fn after_prompt(&self);
}

/// For a build with no panel to move.
pub struct NoPromptHost;

impl PromptHost for NoPromptHost {
    fn before_prompt(&self) {}
    fn after_prompt(&self) {}
}

#[derive(Debug, Clone)]
struct Undo {
    token: String,
    reminder_id: String,
    added_at: jiff::Timestamp,
}

/// The field's calendar.
pub struct Agenda {
    worker: Worker,
    enabled: Arc<dyn Fn() -> bool + Send + Sync>,
    host: Arc<dyn PromptHost>,
    undo: Mutex<VecDeque<Undo>>,
    call_wait: Duration,
    prompt_wait: Duration,
    /// What macOS last said about each entity, `[events, reminders]`: a change since is a grant or
    /// a revocation made in System Settings, which the store does not see until it is reset.
    seen: Mutex<[Option<AgendaAccess>; 2]>,
    /// ↵s waiting for a read as you type to give the EventKit thread back.
    waiting: AtomicUsize,
}

/// Who a call is for: a read as you type gives way to ↵ (bug hunt 030, mini #14).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum For {
    /// The user pressed ↵ (or opened the Permissions pane): it waits for a read as you type.
    Return,
    /// A read as you type.
    Peek,
}

impl Agenda {
    pub fn new(worker: Worker, enabled: Arc<dyn Fn() -> bool + Send + Sync>, host: Arc<dyn PromptHost>) -> Self {
        Self {
            worker,
            enabled,
            host,
            undo: Mutex::new(VecDeque::new()),
            call_wait: CALL_WAIT,
            prompt_wait: PROMPT_WAIT,
            seen: Mutex::new([None, None]),
            waiting: AtomicUsize::new(0),
        }
    }

    /// With shorter waits — for the chaos tests, so a hung store is reported in milliseconds.
    pub fn with_waits(mut self, call: Duration, prompt: Duration) -> Self {
        self.call_wait = call;
        self.prompt_wait = prompt;
        self
    }

    pub fn worker(&self) -> &Worker {
        &self.worker
    }

    /// How many ↵s are waiting for a read as you type to give the EventKit thread back.
    pub fn waiting_for_a_read(&self) -> usize {
        self.waiting.load(Ordering::SeqCst)
    }

    /// The row for `text`, or `None`. Pure: the grammar and the clock, no EventKit.
    pub fn preview(&self, text: &str, env: &Env) -> Option<AgendaPreview> {
        if !(self.enabled)() {
            return None;
        }
        let intent = grammar::parse(text, env)?;
        let (kind, title, when) = match &intent {
            Intent::NextEvent => (AgendaKind::Next, "Next meeting".to_owned(), format!("After {}", moment(&env.now, env))),
            Intent::Agenda { day, date } => (AgendaKind::Day, day_title(*day).to_owned(), crate::answers::time::date_text(*date)),
            Intent::Remind { title, due } => (AgendaKind::Remind, format!("Remind me: {title}"), due_text(due.as_ref(), env)),
        };
        Some(AgendaPreview {
            query: text.trim().to_owned(),
            kind,
            title,
            when,
            entity: entity_of(&intent),
            writes: intent.writes(),
            stamp: stamp(text.trim(), &env.now.timestamp().to_string(), env),
        })
    }

    /// ↵ on a row: **what the row said**, never the text read again at ↵'s clock.
    ///
    /// The text is resolved at the instant its row was (`stamp.as_of`), so a ↵ that lands after
    /// midnight, or after the hour, acts on the day and the moment the row showed — read again,
    /// "tomorrow at 9" at 23:59:59 became Thursday's two seconds later, and "at 9" at 20:59:59
    /// tomorrow's 9 AM. A moment the row said that has passed by ↵ is said, and nothing is added
    /// ([`AgendaError::MomentPassed`]). And a stamp that is not this text's row — the text changed,
    /// or a stamp from somewhere else — is said too, and nothing is asked ([`AgendaError::RowChanged`]).
    /// Everything else — the events read, "now" on a row, the undo window — is ↵'s own clock.
    pub async fn run_previewed(&self, text: &str, stamp: &PreviewStamp, env: &Env) -> Result<AgendaAnswer, AgendaError> {
        let query = text.trim();
        let as_of: jiff::Timestamp = stamp.as_of.parse().map_err(|_| AgendaError::RowChanged)?;
        if self::stamp(query, &stamp.as_of, env).check != stamp.check
            // A row is drawn before its ↵, never after: one from ahead of this clock is not a row.
            || as_of.as_second() > env.now.timestamp().as_second() + 5
        {
            return Err(AgendaError::RowChanged);
        }
        let shown = Env { now: as_of.to_zoned(env.now.time_zone().clone()), ..env.clone() };
        self.run_resolved(text, &shown, env).await
    }

    /// ↵: read `text` at `env`'s clock, ask macOS the first time, and read or write — for a caller
    /// with no row. The panel's ↵ is [`Self::run_previewed`].
    pub async fn run(&self, text: &str, env: &Env) -> Result<AgendaAnswer, AgendaError> {
        self.run_resolved(text, env, env).await
    }

    /// `text` resolved at `shown`'s clock — the row's — and acted on at `env`'s, ↵'s own.
    async fn run_resolved(&self, text: &str, shown: &Env, env: &Env) -> Result<AgendaAnswer, AgendaError> {
        if !(self.enabled)() {
            return Err(AgendaError::Disabled);
        }
        let query = text.trim().to_owned();
        let intent = grammar::parse(text, shown).ok_or(AgendaError::NotACalendarQuery)?;
        if let Intent::Remind { due, .. } = &intent {
            if passed(due.as_ref(), env) {
                return Err(AgendaError::MomentPassed { when: due_text(due.as_ref(), shown) });
            }
        }
        let entity = entity_of(&intent);
        let access = self.access_of(entity, For::Return).await?;
        let allowed = match access {
            AgendaAccess::FullAccess => true,
            AgendaAccess::WriteOnly if intent.writes() => true,
            AgendaAccess::Denied => false,
            AgendaAccess::Restricted => {
                return Ok(needs_access(query, entity, Access::Restricted));
            }
            // Never asked — or calendars write-only and this is a read, which full access upgrades.
            AgendaAccess::NotDetermined | AgendaAccess::WriteOnly => {
                let host = self.host.clone();
                // The panel steps aside and back on the EventKit thread itself, around the question,
                // so the prompt is never asked for before the panel has moved — and back through a
                // guard, so an exception across the bridge does not leave it lowered for the session.
                let granted = self
                    .call(self.prompt_wait, For::Return, move |store| {
                        let _aside = aside::Aside::here(host);
                        store.request_access(entity)
                    })
                    .await?
                    .map_err(failure)?;
                if !granted && access == AgendaAccess::WriteOnly {
                    // Calendars stay write-only: Dibs may add to them, and may not read them.
                    return Ok(needs_access(query, entity, Access::WriteOnly));
                }
                granted
            }
        };
        if !allowed {
            return Ok(needs_access(query, entity, Access::Denied));
        }
        let answer = match intent {
            Intent::NextEvent => self.next(query, env, For::Return).await,
            Intent::Agenda { day, date } => self.day(query, day, date, env, For::Return).await,
            Intent::Remind { title, due } => self.remind(query, title, due, env).await,
        };
        match answer {
            // Access went between the check and the call — System Settings, mid-session.
            Err(AgendaError::NotAllowed) => Ok(needs_access(text.trim().to_owned(), entity, Access::Denied)),
            other => other,
        }
    }

    /// What macOS says about `entity` now — and, when that changed since it was last asked, the
    /// store told to look again first (`EventStore::reset`), in the same call. A grant made in
    /// System Settings while Dibs runs is otherwise invisible to a store made before it: the
    /// read went on answering "Nothing on." until a relaunch (bug hunt 030, mini #8).
    async fn access_of(&self, entity: AgendaEntity, who: For) -> Result<AgendaAccess, AgendaError> {
        let slot = entity_slot(entity);
        let before = self.seen.lock().unwrap_or_else(std::sync::PoisonError::into_inner)[slot];
        let now = self
            .call(self.call_wait, who, move |store| {
                let now = store.access(entity);
                if before.is_some_and(|before| before != now) {
                    store.reset();
                }
                now
            })
            .await?;
        self.seen.lock().unwrap_or_else(std::sync::PoisonError::into_inner)[slot] = Some(now);
        Ok(now)
    }

    /// A read as the user types: only for a read, only once access is already granted, and never
    /// a question or a write. `None` for anything else.
    pub async fn peek(&self, text: &str, env: &Env) -> Option<AgendaAnswer> {
        if !(self.enabled)() {
            return None;
        }
        let intent = grammar::parse(text, env)?;
        if intent.writes() {
            return None;
        }
        let access = self.access_of(AgendaEntity::Events, For::Peek).await.ok()?;
        if !access.reads() {
            return None;
        }
        let query = text.trim().to_owned();
        let answer = match intent {
            Intent::NextEvent => self.next(query, env, For::Peek).await,
            Intent::Agenda { day, date } => self.day(query, day, date, env, For::Peek).await,
            Intent::Remind { .. } => return None,
        };
        answer.ok()
    }

    /// ⌘Z on a reminder just added. The token is spent only once the reminder is gone: a ⌘Z that
    /// EventKit failed can be pressed again (bug hunt 030, mini #10).
    pub async fn undo(&self, token: &str, env: &Env) -> Result<(), AgendaError> {
        let entry = {
            let mut undo = self.undo.lock().unwrap();
            let at = undo.iter().position(|u| u.token == token).ok_or(AgendaError::NothingToUndo)?;
            let entry = undo[at].clone();
            let since = env.now.timestamp().as_second() - entry.added_at.as_second();
            if since > UNDO_WINDOW.as_secs() as i64 {
                // Too late now, and too late on every later ⌘Z.
                undo.remove(at);
                return Err(AgendaError::UndoExpired);
            }
            entry
        };
        let id = entry.reminder_id;
        // `false` is a reminder already gone — deleted in Reminders first — which is what undo wanted.
        self.call(self.call_wait, For::Return, move |store| store.remove_reminder(&id)).await?.map_err(failure)?;
        self.undo.lock().unwrap().retain(|u| u.token != entry.token);
        Ok(())
    }

    /// What macOS says about each, for the Permissions pane. Never asks.
    pub async fn access(&self) -> Result<(AgendaAccess, AgendaAccess), AgendaError> {
        self.call(self.call_wait, For::Return, |store| (store.access(AgendaEntity::Events), store.access(AgendaEntity::Reminders))).await
    }

    /// One call on the EventKit thread, waited for at most `wait`.
    ///
    /// The thread has room for one call ([`worker`]), so a second is told the calendar is busy —
    /// except that **↵ waits for a read as you type** rather than being told that: the read is
    /// Dibs's own, made while the user was still typing, and "Calendar is still answering the
    /// last request." was the answer to a request nobody made. It waits as long as a call may take
    /// ([`Self::call_wait`]), for as many reads as end in that time.
    async fn call<T: Send + 'static>(
        &self,
        wait: Duration,
        who: For,
        call: impl FnOnce(&dyn store::EventStore) -> T + Send + 'static,
    ) -> Result<T, AgendaError> {
        let answer = match who {
            For::Peek => self.worker.try_submit(worker::Holder::Peek, call).map_err(|_| AgendaError::Busy)?,
            For::Return => self.submit_after_peeks(call).await?,
        };
        match tokio::time::timeout(wait, answer).await {
            Ok(Ok(value)) => Ok(value),
            // The call panicked — an exception across the bridge — and the thread lived on.
            Ok(Err(_)) => Err(AgendaError::Store("Calendar stopped answering that request.".into())),
            Err(_) => Err(AgendaError::NotAnswering),
        }
    }

    async fn day(&self, query: String, day: Day, date: jiff::civil::Date, env: &Env, who: For) -> Result<AgendaAnswer, AgendaError> {
        let zone = env.now.time_zone().clone();
        let from = date.to_zoned(zone.clone()).map_err(|e| AgendaError::Store(e.to_string()))?;
        let to = date.tomorrow().and_then(|d| d.to_zoned(zone)).map_err(|e| AgendaError::Store(e.to_string()))?;
        let list = self.events(from.timestamp().as_second(), to.timestamp().as_second(), DAY_READ, who).await?;
        // Every event past what the store sent is counted, as well as what this cut: the store
        // cuts to the limit it was asked for, so the length of what came back cannot say how many
        // there were (bug hunt 030, mini #9). One past the page that the user declined is counted
        // too — a "more" a little high, never one that hides a day's events.
        let unsent = list.total.saturating_sub(list.events.len());
        let mut events: Vec<CalendarEvent> = list.events.into_iter().filter(going).collect();
        events.sort_by_key(|e| (!e.all_day, e.start));
        let more = u32::try_from(events.len().saturating_sub(EVENTS_CAP) + unsent).unwrap_or(u32::MAX);
        let now = env.now.timestamp().as_second();
        let rows = events.iter().take(EVENTS_CAP).map(|e| row(e, env, now)).collect();
        Ok(AgendaAnswer::Day { query, title: format!("{}, {}", day_word(day), crate::answers::time::date_text(date)), events: rows, more })
    }

    async fn next(&self, query: String, env: &Env, who: For) -> Result<AgendaAnswer, AgendaError> {
        let now = env.now.timestamp().as_second();
        let until = now + NEXT_WITHIN_DAYS * 86_400;
        let mut events: Vec<CalendarEvent> =
            self.events(now, until, NEXT_READ, who).await?.events.into_iter().filter(|e| !e.all_day && going(e)).collect();
        events.sort_by_key(|e| e.start);
        let current = events.iter().filter(|e| e.start <= now && e.end > now).map(|e| row(e, env, now)).collect();
        let next = events.iter().find(|e| e.start > now);
        let when = next.and_then(|e| zoned(e.start, env)).map(|at| relative(&at, env));
        Ok(AgendaAnswer::Next { query, current, next: next.map(|e| row(e, env, now)), when })
    }

    async fn remind(&self, query: String, title: String, due: Option<Due>, env: &Env) -> Result<AgendaAnswer, AgendaError> {
        let when = due_text(due.as_ref(), env);
        let reminder = NewReminder { title: title.clone(), due: due.as_ref().map(parts) };
        let id = match self.call(self.call_wait, For::Return, move |store| store.add_reminder(&reminder)).await {
            // Still running on the EventKit thread, and it may yet write: never "try again".
            Err(AgendaError::NotAnswering) => return Err(AgendaError::WriteUnconfirmed { title }),
            other => other?.map_err(failure)?,
        };
        let token = uuid::Uuid::now_v7().to_string();
        {
            let mut undo = self.undo.lock().unwrap();
            undo.push_back(Undo { token: token.clone(), reminder_id: id, added_at: env.now.timestamp() });
            while undo.len() > KEPT_UNDOS {
                undo.pop_front();
            }
        }
        Ok(AgendaAnswer::Added { query, title, when, undo_token: token, undo_seconds: UNDO_WINDOW.as_secs() as u32 })
    }

    /// Events in `[from, to)`, cut to `limit` whatever the store sent — and how many there were.
    async fn events(&self, from: i64, to: i64, limit: usize, who: For) -> Result<store::EventList, AgendaError> {
        let mut list = self.call(self.call_wait, who, move |store| store.events(from, to, limit)).await?.map_err(failure)?;
        list.total = list.total.max(list.events.len());
        list.events.truncate(limit);
        Ok(list)
    }

    /// ↵'s call: when a read as you type holds the thread, wait for it to give the thread back,
    /// then go; when anything else holds it, the calendar is busy, at once.
    ///
    /// **Whose the slot is comes from the one compare-and-swap that found it taken**
    /// (`Worker::try_submit`), never from a count read beside it: a count and then a submit left a
    /// moment in which a read as you type could take the slot after ↵ had looked — and ↵ was told
    /// the calendar is busy. And ↵ is woken only once the slot is free (`Worker::freed`, told after
    /// the slot is given back): a read's own count, dropped inside its call, woke ↵ a moment before.
    async fn submit_after_peeks<T: Send + 'static>(
        &self,
        call: impl FnOnce(&dyn store::EventStore) -> T + Send + 'static,
    ) -> Result<tokio::sync::oneshot::Receiver<T>, AgendaError> {
        let mut call = call;
        let deadline = tokio::time::Instant::now() + self.call_wait;
        loop {
            let freed = self.worker.freed();
            tokio::pin!(freed);
            // Before the try, so a slot given back between the try and the wait is not missed.
            freed.as_mut().enable();
            match self.worker.try_submit(worker::Holder::Call, call) {
                Ok(answer) => return Ok(answer),
                Err(worker::Refused::Held { by: worker::Holder::Peek, call: back }) => call = back,
                Err(_) => return Err(AgendaError::Busy),
            }
            self.waiting.fetch_add(1, Ordering::SeqCst);
            let waited = tokio::time::timeout_at(deadline, freed).await;
            self.waiting.fetch_sub(1, Ordering::SeqCst);
            if waited.is_err() {
                return Err(AgendaError::Busy);
            }
        }
    }
}

/// Events one day's answer asks the store for: past [`EVENTS_CAP`], so the ones the user declined
/// in it do not leave the list short, and short of what EventKit's answer buffer holds.
const DAY_READ: usize = EVENTS_CAP * 4;

/// Events "next meeting" asks for, in the week it looks across.
const NEXT_READ: usize = 500;

/// The key a row's stamp is checked with: made once per run of Dibs, so a stamp is good only for
/// a row this run drew.
static STAMP_KEY: std::sync::LazyLock<std::collections::hash_map::RandomState> =
    std::sync::LazyLock::new(std::collections::hash_map::RandomState::new);

/// A row's stamp: `as_of`, and a check over it, the row's text and the clock settings the text was
/// read with — any of which, different at ↵, would read the text differently.
fn stamp(query: &str, as_of: &str, env: &Env) -> PreviewStamp {
    use std::hash::BuildHasher;
    let check = STAMP_KEY.hash_one((query, as_of, env.hour12(), env.locale.as_deref(), env.now.time_zone().iana_name()));
    PreviewStamp { as_of: as_of.to_owned(), check: format!("{check:016x}") }
}

/// Whether a reminder's moment is behind ↵'s clock: its instant, or its whole day.
fn passed(due: Option<&Due>, env: &Env) -> bool {
    match due {
        Some(Due::At(at)) => at.timestamp() <= env.now.timestamp(),
        Some(Due::On(date)) => *date < env.now.date(),
        None => false,
    }
}

/// Whether the user is going: not cancelled, and not declined where they are an attendee (bug hunt
/// 030, mini #7). "Next meeting" naming one they said no to is a wrong answer said with confidence.
fn going(event: &CalendarEvent) -> bool {
    event.status == EventStatus::Going
}

fn entity_slot(entity: AgendaEntity) -> usize {
    match entity {
        AgendaEntity::Events => 0,
        AgendaEntity::Reminders => 1,
    }
}

/// A store's refusal, in the service's terms: a revoked access stays a typed answer.
fn failure(error: StoreError) -> AgendaError {
    match error {
        StoreError::NotAllowed => AgendaError::NotAllowed,
        other => AgendaError::Store(other.to_string()),
    }
}

/// How many recent reminders ⌘Z can still find.
const KEPT_UNDOS: usize = 8;

/// The longest event title or location drawn, in characters.
const MAX_SHOWN_CHARS: usize = 200;

fn entity_of(intent: &Intent) -> AgendaEntity {
    if intent.writes() {
        AgendaEntity::Reminders
    } else {
        AgendaEntity::Events
    }
}

/// Why macOS has not given what a ↵ needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Access {
    /// The user said no, or took it away.
    Denied,
    /// A profile or Screen Time forbids it.
    Restricted,
    /// Calendars are write-only — Dibs may add events and not read them — and the user did not
    /// give full access when asked. "May not use Calendars" was the wrong sentence for it.
    WriteOnly,
}

fn needs_access(query: String, entity: AgendaEntity, why: Access) -> AgendaAnswer {
    let what = match entity {
        AgendaEntity::Events => "Calendars",
        AgendaEntity::Reminders => "Reminders",
    };
    let message = match why {
        Access::Restricted => format!("{what} access is restricted on this Mac — a profile or Screen Time decides it, not Dibs."),
        Access::WriteOnly => format!(
            "Dibs may add to {what} but not read them. Choose Full Access for Dibs in System Settings › Privacy & Security › {what}."
        ),
        Access::Denied => format!("Dibs may not use {what}. Turn it on in System Settings › Privacy & Security › {what}."),
    };
    let restricted = why == Access::Restricted;
    AgendaAnswer::NeedsAccess { query, entity, denied: !restricted, restricted, message }
}

fn day_title(day: Day) -> &'static str {
    match day {
        Day::Today => "Today's agenda",
        Day::Tomorrow => "Tomorrow's agenda",
    }
}

fn day_word(day: Day) -> &'static str {
    match day {
        Day::Today => "Today",
        Day::Tomorrow => "Tomorrow",
    }
}

/// `5:00 PM` or `17:00`, on the user's clock.
fn moment(at: &jiff::Zoned, env: &Env) -> String {
    crate::answers::time::clock_text(at, env.hour12())
}

/// `Today, 5:00 PM`, `Thu 29 Oct, 9:00 AM`.
///
/// **Never "Tomorrow"**: just after midnight, "tomorrow" in the field is the day after the one the
/// user is still awake in, and a row that echoed the word back would not show the reading it took
/// (bug hunt 030, mini #16). The date says which day it is.
fn on_day(at: &jiff::Zoned, env: &Env) -> String {
    let day = if at.date() == env.now.date() { "Today".to_owned() } else { crate::answers::time::date_text(at.date()) };
    format!("{day}, {}", moment(at, env))
}

/// `In 20 minutes · 10:20 AM` for something within the next few hours, else [`on_day`].
fn relative(at: &jiff::Zoned, env: &Env) -> String {
    let minutes = (at.timestamp().as_second() - env.now.timestamp().as_second()) / 60;
    match minutes {
        0 => format!("Now · {}", moment(at, env)),
        1 => format!("In 1 minute · {}", moment(at, env)),
        2..=59 => format!("In {minutes} minutes · {}", moment(at, env)),
        60..=359 if minutes % 60 == 0 => format!("In {} hour{} · {}", minutes / 60, if minutes == 60 { "" } else { "s" }, moment(at, env)),
        _ => on_day(at, env),
    }
}

/// The resolved moment of a reminder, as its row says it.
fn due_text(due: Option<&Due>, env: &Env) -> String {
    match due {
        None => "No date".to_owned(),
        Some(Due::On(date)) if *date == env.now.date() => "Today".to_owned(),
        // The date, not "Tomorrow" — see `on_day`.
        Some(Due::On(date)) => crate::answers::time::date_text(*date),
        Some(Due::At(at)) => {
            // Within three hours it reads relative to now, the way `in 20 minutes` was typed; later
            // than that, as its day and time, the way `at 5` was.
            let minutes = (at.timestamp().as_second() - env.now.timestamp().as_second()) / 60;
            if minutes <= 180 {
                relative(at, env)
            } else {
                on_day(at, env)
            }
        }
    }
}

fn zoned(seconds: i64, env: &Env) -> Option<jiff::Zoned> {
    jiff::Timestamp::from_second(seconds).ok().map(|t| t.to_zoned(env.now.time_zone().clone()))
}

/// One event as its row draws it.
fn row(event: &CalendarEvent, env: &Env, now: i64) -> AgendaEventRow {
    let time = if event.all_day {
        "All day".to_owned()
    } else {
        match (zoned(event.start, env), zoned(event.end, env)) {
            (Some(start), Some(end)) if start.date() == end.date() => format!("{} – {}", moment(&start, env), moment(&end, env)),
            (Some(start), Some(end)) => format!("{} – {}", on_day(&start, env), on_day(&end, env)),
            _ => String::new(),
        }
    };
    AgendaEventRow {
        title: shown(&event.title).unwrap_or_else(|| "(No title)".to_owned()),
        time,
        calendar: shown(&event.calendar).unwrap_or_default(),
        location: event.location.as_deref().and_then(shown),
        now: !event.all_day && event.start <= now && event.end > now,
    }
}

/// Text from the store, safe to draw: no control characters, cut to [`MAX_SHOWN_CHARS`].
fn shown(text: &str) -> Option<String> {
    let clean: String = text.chars().filter(|c| !c.is_control()).collect();
    let clean = clean.trim();
    if clean.is_empty() {
        return None;
    }
    if clean.chars().count() <= MAX_SHOWN_CHARS {
        return Some(clean.to_owned());
    }
    let mut cut: String = clean.chars().take(MAX_SHOWN_CHARS - 1).collect();
    cut.push('…');
    Some(cut)
}

/// A due moment as the store takes it: the day in the Mac's calendar, and the instant on it.
fn parts(due: &Due) -> DueParts {
    match due {
        Due::On(date) => DueParts { year: date.year(), month: date.month(), day: date.day(), at: None },
        Due::At(at) => DueParts { year: at.year(), month: at.month(), day: at.day(), at: Some(at.timestamp().as_second()) },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agenda::fake::FakeEventStore;
    use crate::agenda::store::CalendarEvent;
    use crate::answers::tests::{env, env_at};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    /// Counts the moves around a prompt.
    #[derive(Default)]
    struct CountingHost {
        before: AtomicUsize,
        after: AtomicUsize,
    }

    impl PromptHost for CountingHost {
        fn before_prompt(&self) {
            self.before.fetch_add(1, Ordering::SeqCst);
        }
        fn after_prompt(&self) {
            self.after.fetch_add(1, Ordering::SeqCst);
        }
    }

    struct Harness {
        agenda: Agenda,
        fake: FakeEventStore,
        host: Arc<CountingHost>,
        on: Arc<AtomicBool>,
    }

    fn harness(fake: FakeEventStore) -> Harness {
        let worker = Worker::start(Box::new(fake.clone())).unwrap();
        let host = Arc::new(CountingHost::default());
        let on = Arc::new(AtomicBool::new(true));
        let flag = on.clone();
        let agenda = Agenda::new(worker, Arc::new(move || flag.load(Ordering::SeqCst)), host.clone())
            .with_waits(Duration::from_millis(200), Duration::from_millis(200));
        Harness { agenda, fake, host, on }
    }

    /// Seconds since the epoch for a local time on the test's day, in Dubai.
    fn at(stamp: &str) -> i64 {
        let z: jiff::Zoned = format!("{stamp}[Asia/Dubai]").parse().unwrap();
        z.timestamp().as_second()
    }

    fn event(title: &str, start: &str, end: &str) -> CalendarEvent {
        CalendarEvent {
            title: title.into(),
            start: at(start),
            end: at(end),
            all_day: false,
            calendar: "Work".into(),
            location: None,
            status: crate::agenda::store::EventStatus::Going,
        }
    }

    #[test]
    fn the_row_shows_the_moment_it_resolved_to_and_reads_nothing() {
        let h = harness(FakeEventStore::granted());
        let env = env();
        let row = h.agenda.preview("remind me at 5 to call Sam", &env).unwrap();
        assert_eq!(row.kind, AgendaKind::Remind);
        assert_eq!(row.title, "Remind me: call Sam");
        assert_eq!(row.when, "Today, 5:00 PM");
        assert!(row.writes);
        let soon = h.agenda.preview("remind me in 20 minutes to stretch", &env).unwrap();
        assert_eq!(soon.when, "In 20 minutes · 10:20 AM");
        let tomorrow = h.agenda.preview("tomorrow", &env).unwrap();
        assert_eq!((tomorrow.title.as_str(), tomorrow.when.as_str()), ("Tomorrow's agenda", "Wed 28 Oct"));
        let next = h.agenda.preview("next meeting", &env).unwrap();
        assert_eq!(next.kind, AgendaKind::Next);
        assert_eq!(h.fake.calls(), 0, "drawing a row touched EventKit");
        assert!(h.agenda.preview("meeting notes", &env).is_none());
    }

    #[tokio::test]
    async fn the_first_return_asks_macos_once_and_then_reads() {
        let fake = FakeEventStore::unasked();
        fake.add_event(event("Standup", "2026-10-27T11:00:00", "2026-10-27T11:15:00"));
        let h = harness(fake);
        let answer = h.agenda.run("agenda", &env()).await.unwrap();
        let AgendaAnswer::Day { events, title, .. } = answer else { panic!("{answer:?}") };
        assert_eq!(title, "Today, Tue 27 Oct");
        assert_eq!(events.iter().map(|e| e.title.as_str()).collect::<Vec<_>>(), ["Standup"]);
        assert_eq!(events[0].time, "11:00 AM – 11:15 AM");
        assert_eq!(h.fake.prompts(), 1);
        assert_eq!((h.host.before.load(Ordering::SeqCst), h.host.after.load(Ordering::SeqCst)), (1, 1));
        // Asked once: the second ↵ reads without a question.
        h.agenda.run("agenda", &env()).await.unwrap();
        assert_eq!(h.fake.prompts(), 1);
        assert_eq!(h.host.before.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_no_is_said_with_the_way_to_change_it_and_never_asked_again_behind_the_users_back() {
        let fake = FakeEventStore::unasked();
        fake.answer_prompt(AgendaEntity::Events, false);
        let h = harness(fake);
        let answer = h.agenda.run("next meeting", &env()).await.unwrap();
        let AgendaAnswer::NeedsAccess { denied, entity, message, .. } = answer else { panic!("{answer:?}") };
        assert!(denied);
        assert_eq!(entity, AgendaEntity::Events);
        assert!(message.contains("System Settings"), "{message}");
        h.agenda.run("next meeting", &env()).await.unwrap();
        assert_eq!(h.fake.prompts(), 1, "a denial was asked again");
    }

    #[tokio::test]
    async fn access_taken_away_mid_session_is_said_and_not_a_crash() {
        let fake = FakeEventStore::granted();
        let h = harness(fake.clone());
        h.agenda.run("agenda", &env()).await.unwrap();
        fake.revoke(AgendaEntity::Events);
        let answer = h.agenda.run("agenda", &env()).await.unwrap();
        assert!(matches!(answer, AgendaAnswer::NeedsAccess { denied: true, .. }), "{answer:?}");
    }

    #[tokio::test]
    async fn the_reminder_written_is_the_one_the_text_says_read_again_at_the_moment_of_return() {
        let h = harness(FakeEventStore::granted());
        let answer = h.agenda.run("remind me at 5 to call Sam", &env()).await.unwrap();
        let AgendaAnswer::Added { title, when, undo_seconds, .. } = answer else { panic!("{answer:?}") };
        assert_eq!((title.as_str(), when.as_str(), undo_seconds), ("call Sam", "Today, 5:00 PM", 30));
        let written = h.fake.reminders();
        assert_eq!(written.len(), 1);
        assert_eq!(written[0].1.title, "call Sam");
        let due = written[0].1.due.unwrap();
        let five: jiff::Zoned = "2026-10-27T17:00:00[Asia/Dubai]".parse().unwrap();
        assert_eq!((due.year, due.month, due.day, due.at), (2026, 10, 27, Some(five.timestamp().as_second())));
        // A date-only one is due on the day, with no time.
        h.agenda.run("remind me tomorrow to water the plants", &env()).await.unwrap();
        assert_eq!(h.fake.reminders()[1].1.due.unwrap().at, None);
    }

    #[tokio::test]
    async fn return_on_text_that_is_no_longer_a_calendar_query_writes_nothing() {
        let h = harness(FakeEventStore::granted());
        assert_eq!(h.agenda.run("remind me at 5", &env()).await, Err(AgendaError::NotACalendarQuery));
        assert_eq!(h.agenda.run("meeting notes", &env()).await, Err(AgendaError::NotACalendarQuery));
        assert!(h.fake.reminders().is_empty());
        assert_eq!(h.fake.calls(), 0);
    }

    #[tokio::test]
    async fn undo_takes_a_new_reminder_back_within_thirty_seconds_and_not_after() {
        let h = harness(FakeEventStore::granted());
        let now = env();
        let AgendaAnswer::Added { undo_token, .. } = h.agenda.run("remind me to call Sam", &now).await.unwrap() else { panic!() };
        let later = env_at("2026-10-27T10:00:29[Asia/Dubai]");
        h.agenda.undo(&undo_token, &later).await.unwrap();
        assert!(h.fake.reminders().is_empty());
        assert_eq!(h.agenda.undo(&undo_token, &later).await, Err(AgendaError::NothingToUndo), "undone twice");

        let AgendaAnswer::Added { undo_token, .. } = h.agenda.run("remind me to call Sam", &now).await.unwrap() else { panic!() };
        let too_late = env_at("2026-10-27T10:00:31[Asia/Dubai]");
        assert_eq!(h.agenda.undo(&undo_token, &too_late).await, Err(AgendaError::UndoExpired));
        assert_eq!(h.fake.reminders().len(), 1, "an undo past the window removed the reminder");
    }

    #[tokio::test]
    async fn reading_as_you_type_never_asks_and_never_writes() {
        let fake = FakeEventStore::unasked();
        let h = harness(fake.clone());
        assert_eq!(h.agenda.peek("agenda", &env()).await, None, "a read as you type before access was granted");
        assert_eq!(h.fake.prompts(), 0, "typing asked macOS");
        fake.set_access(AgendaEntity::Events, AgendaAccess::FullAccess);
        fake.set_access(AgendaEntity::Reminders, AgendaAccess::FullAccess);
        assert!(matches!(h.agenda.peek("agenda", &env()).await, Some(AgendaAnswer::Day { .. })));
        assert_eq!(h.agenda.peek("remind me to call Sam", &env()).await, None);
        assert!(h.fake.reminders().is_empty(), "typing wrote a reminder");
    }

    #[tokio::test]
    async fn the_next_meeting_is_the_next_timed_event_and_what_is_on_now_is_said_too() {
        let fake = FakeEventStore::granted();
        fake.add_event(event("Planning", "2026-10-27T09:30:00", "2026-10-27T10:30:00"));
        fake.add_event(CalendarEvent { all_day: true, ..event("Holiday", "2026-10-27T00:00:00", "2026-10-28T00:00:00") });
        fake.add_event(event("1:1 with Sam", "2026-10-27T14:00:00", "2026-10-27T14:30:00"));
        fake.add_event(event("Lunch", "2026-10-27T12:00:00", "2026-10-27T13:00:00"));
        let h = harness(fake);
        let answer = h.agenda.run("next meeting", &env()).await.unwrap();
        let AgendaAnswer::Next { current, next, when, .. } = answer else { panic!("{answer:?}") };
        assert_eq!(current.iter().map(|e| e.title.as_str()).collect::<Vec<_>>(), ["Planning"]);
        assert_eq!(next.unwrap().title, "Lunch", "an all-day event is not a meeting, and order is by start");
        assert_eq!(when.as_deref(), Some("In 2 hours · 12:00 PM"));
    }

    #[tokio::test]
    async fn a_day_with_more_events_than_the_cap_lists_the_cap_and_counts_the_rest() {
        let fake = FakeEventStore::granted();
        for i in 0..EVENTS_CAP + 25 {
            fake.add_event(event(&format!("E{i:03}"), "2026-10-27T11:00:00", "2026-10-27T11:30:00"));
        }
        let h = harness(fake);
        let AgendaAnswer::Day { events, more, .. } = h.agenda.run("agenda", &env()).await.unwrap() else { panic!() };
        assert_eq!(events.len(), EVENTS_CAP);
        assert_eq!(more, 25);
    }

    #[tokio::test]
    async fn with_the_feature_off_nothing_is_drawn_read_or_written() {
        let h = harness(FakeEventStore::granted());
        h.on.store(false, Ordering::SeqCst);
        assert!(h.agenda.preview("agenda", &env()).is_none());
        assert_eq!(h.agenda.run("remind me to call Sam", &env()).await, Err(AgendaError::Disabled));
        assert_eq!(h.agenda.peek("agenda", &env()).await, None);
        assert_eq!(h.fake.calls(), 0);
    }

    #[tokio::test]
    async fn eventkits_own_words_reach_the_row() {
        let fake = FakeEventStore::granted();
        let h = harness(fake.clone());
        h.agenda.run("agenda", &env()).await.unwrap();
        fake.fail_next("The operation couldn’t be completed. (EKErrorDomain error 29.)");
        let err = h.agenda.run("remind me to call Sam", &env()).await.unwrap_err();
        assert_eq!(err, AgendaError::Store("The operation couldn’t be completed. (EKErrorDomain error 29.)".into()));
    }

    #[tokio::test]
    async fn a_prompt_that_throws_still_puts_the_panel_back() {
        // Call 1 is the status check, call 2 the request: an exception across the bridge there
        // skipped the step back, and the panel stayed lowered for the rest of the session.
        let fake = FakeEventStore::unasked();
        fake.panic_at_call(2);
        let h = harness(fake);
        assert!(matches!(h.agenda.run("agenda", &env()).await, Err(AgendaError::Store(_))));
        assert_eq!(
            (h.host.before.load(Ordering::SeqCst), h.host.after.load(Ordering::SeqCst)),
            (1, 1),
            "a throw in the request left the panel stepped aside"
        );
    }

    #[tokio::test]
    async fn access_granted_later_in_system_settings_is_read_without_a_relaunch() {
        let fake = FakeEventStore::granted();
        fake.set_access(AgendaEntity::Events, AgendaAccess::Denied);
        fake.add_event(event("Standup", "2026-10-27T11:00:00", "2026-10-27T11:15:00"));
        fake.stale_until_reset();
        let h = harness(fake.clone());
        assert!(matches!(h.agenda.run("agenda", &env()).await.unwrap(), AgendaAnswer::NeedsAccess { denied: true, .. }));
        // The user turns it on in System Settings, and comes back.
        fake.set_access(AgendaEntity::Events, AgendaAccess::FullAccess);
        let answer = h.agenda.run("agenda", &env()).await.unwrap();
        let AgendaAnswer::Day { events, .. } = answer else { panic!("{answer:?}") };
        assert_eq!(
            events.iter().map(|e| e.title.as_str()).collect::<Vec<_>>(),
            ["Standup"],
            "a grant made in System Settings read as \"Nothing on.\" until Dibs was relaunched"
        );
        assert_eq!(fake.prompts(), 0);
    }

    #[tokio::test]
    async fn the_next_meeting_and_the_agenda_leave_out_what_was_declined_or_cancelled() {
        use crate::agenda::store::EventStatus;
        let fake = FakeEventStore::granted();
        fake.add_event(CalendarEvent { status: EventStatus::Declined, ..event("Declined review", "2026-10-27T09:45:00", "2026-10-27T10:30:00") });
        fake.add_event(CalendarEvent { status: EventStatus::Declined, ..event("Declined standup", "2026-10-27T11:00:00", "2026-10-27T11:30:00") });
        fake.add_event(CalendarEvent { status: EventStatus::Cancelled, ..event("Cancelled sync", "2026-10-27T11:30:00", "2026-10-27T12:00:00") });
        fake.add_event(event("Lunch", "2026-10-27T12:00:00", "2026-10-27T13:00:00"));
        let h = harness(fake);
        let answer = h.agenda.run("next meeting", &env()).await.unwrap();
        let AgendaAnswer::Next { current, next, .. } = answer else { panic!("{answer:?}") };
        assert!(current.is_empty(), "a declined meeting was said to be on now: {current:?}");
        assert_eq!(next.map(|e| e.title), Some("Lunch".to_owned()), "the next meeting was one the user is not going to");
        let AgendaAnswer::Day { events, .. } = h.agenda.run("agenda", &env()).await.unwrap() else { panic!() };
        assert_eq!(events.iter().map(|e| e.title.as_str()).collect::<Vec<_>>(), ["Lunch"]);
    }

    #[tokio::test]
    async fn a_failed_undo_can_be_tried_again() {
        let fake = FakeEventStore::granted();
        let h = harness(fake.clone());
        let AgendaAnswer::Added { undo_token, .. } = h.agenda.run("remind me to call Sam", &env()).await.unwrap() else { panic!() };
        fake.fail_next("The operation couldn’t be completed.");
        assert!(h.agenda.undo(&undo_token, &env()).await.is_err());
        assert_eq!(h.agenda.undo(&undo_token, &env()).await, Ok(()), "a failed ⌘Z could not be tried again");
        assert!(fake.reminders().is_empty());
        assert_eq!(h.agenda.undo(&undo_token, &env()).await, Err(AgendaError::NothingToUndo), "undone twice");
    }

    #[tokio::test]
    async fn return_waits_for_a_read_as_you_type_rather_than_saying_the_calendar_is_busy() {
        let fake = FakeEventStore::granted();
        fake.add_event(event("Standup", "2026-10-27T11:00:00", "2026-10-27T11:15:00"));
        // The read as you type's events call (call 2, after its status check) hangs.
        fake.shut_at_call(2);
        let h = harness(fake.clone());
        let agenda = Arc::new(h.agenda);
        let peeking = agenda.clone();
        let peek = tokio::spawn(async move { peeking.peek("agenda", &env()).await });
        // A deadline, not a count of yields: under the whole suite's load (the container release gate,
        // 2026-12-07) a count ran out in milliseconds, before the thread or task it waits for was scheduled.
        let give_up_at = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while std::time::Instant::now() < give_up_at {
            if fake.calls() >= 2 {
                break;
            }
            tokio::task::yield_now().await;
        }
        assert_eq!(agenda.worker().outstanding(), 1, "the read as you type was not holding the thread");
        let running = agenda.clone();
        let run = tokio::spawn(async move { running.run("agenda", &env()).await });
        // A deadline, not a count of yields: under the whole suite's load (the container release gate,
        // 2026-12-07) a count ran out in milliseconds, before the thread or task it waits for was scheduled.
        let give_up_at = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while std::time::Instant::now() < give_up_at {
            if run.is_finished() || agenda.waiting_for_a_read() == 1 {
                break;
            }
            tokio::task::yield_now().await;
        }
        fake.open();
        let answer = run.await.unwrap();
        assert!(matches!(answer, Ok(AgendaAnswer::Day { .. })), "↵ was told the calendar is busy answering a read nobody asked for: {answer:?}");
        let _ = peek.await;
    }

    #[tokio::test]
    async fn a_read_as_you_type_says_it_ended_only_once_the_eventkit_thread_is_free() {
        // A waiting ↵ is told the moment a read as you type ends, and takes the thread then. Told
        // from inside the read's own call — before the worker gave its one slot back — a ↵ woken at
        // once found the slot still taken and was told the calendar is busy: the answer #14 removed.
        // So the waker here reads the slot as it is woken, on whatever thread wakes it.
        struct Probe {
            agenda: Arc<Agenda>,
            seen: Mutex<Option<usize>>,
        }
        impl std::task::Wake for Probe {
            fn wake(self: Arc<Self>) {
                self.wake_by_ref();
            }
            fn wake_by_ref(self: &Arc<Self>) {
                let outstanding = self.agenda.worker().outstanding();
                self.seen.lock().unwrap().get_or_insert(outstanding);
            }
        }
        let fake = FakeEventStore::granted();
        fake.add_event(event("Standup", "2026-10-27T11:00:00", "2026-10-27T11:15:00"));
        // The read's events call (call 2, after its status check) holds the thread until opened.
        fake.shut_at_call(2);
        // Waits of seconds, not the harness's 200 ms: this is a claim about order, and the read is
        // held open until the test lets it go. Under the whole suite's load the 200 ms ran out
        // before `open()`, the read timed out, and the test failed on timing it does not test
        // (the first container release gate, 2026-12-07; it passed alone every time).
        let agenda = harness(fake.clone()).agenda.with_waits(Duration::from_secs(10), Duration::from_secs(10));
        let agenda = Arc::new(agenda);
        let peeking = agenda.clone();
        let peek = tokio::spawn(async move { peeking.peek("agenda", &env()).await });
        // A deadline, not a count of yields: under the whole suite's load (the container release gate,
        // 2026-12-07) a count ran out in milliseconds, before the thread or task it waits for was scheduled.
        let give_up_at = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while std::time::Instant::now() < give_up_at {
            if fake.calls() >= 2 {
                break;
            }
            tokio::task::yield_now().await;
        }
        assert_eq!(agenda.worker().outstanding(), 1, "the read as you type was not holding the thread");
        let probe = Arc::new(Probe { agenda: agenda.clone(), seen: Mutex::new(None) });
        let waker = std::task::Waker::from(probe.clone());
        let ended = agenda.worker().freed();
        let mut ended = std::pin::pin!(ended);
        let mut cx = std::task::Context::from_waker(&waker);
        assert!(std::future::Future::poll(ended.as_mut(), &mut cx).is_pending(), "told before the read ended");
        fake.open();
        assert!(peek.await.unwrap().is_some(), "the read as you type did not answer");
        assert_eq!(*probe.seen.lock().unwrap(), Some(0), "a waiting ↵ was told the read ended while it still held the EventKit thread");
    }

    /// The moment EventKit is handed for a reminder, as an instant: the instant itself now, where
    /// it was the wall clock's parts, which EventKit read as the earlier of the two in a repeated
    /// hour.
    fn handed(due: &crate::agenda::store::DueParts, _zone: &jiff::tz::TimeZone) -> i64 {
        due.at.expect("a timed reminder is handed its instant")
    }

    #[tokio::test]
    async fn a_reminder_in_twenty_minutes_as_the_clocks_go_back_is_due_twenty_minutes_from_now() {
        // London's clocks went back at 02:00 BST on 25 October 2026. 01:50 BST + 20 minutes is
        // 01:10 GMT; handed to EventKit as the wall clock's 01:10 it is the first 01:10, BST — forty
        // minutes in the past.
        let london = env_at("2026-10-25T01:50:00+01:00[Europe/London]");
        let h = harness(FakeEventStore::granted());
        h.agenda.run("remind me in 20 minutes to stretch", &london).await.unwrap();
        let due = h.fake.reminders()[0].1.due.unwrap();
        assert_eq!(handed(&due, london.now.time_zone()) - london.now.timestamp().as_second(), 20 * 60);
    }

    #[tokio::test]
    async fn in_twenty_minutes_is_twenty_minutes_to_the_second() {
        // The wall clock's hour and minute dropped the seconds: at 10:00:30 the alarm was set for
        // 10:20:00, thirty seconds early. The instant keeps them.
        let half_past = env_at("2026-10-27T10:00:30[Asia/Dubai]");
        let h = harness(FakeEventStore::granted());
        h.agenda.run("remind me in 20 minutes to stretch", &half_past).await.unwrap();
        let due = h.fake.reminders()[0].1.due.unwrap();
        assert_eq!(due.at, Some(half_past.now.timestamp().as_second() + 20 * 60));
    }

    #[test]
    fn tomorrow_just_after_midnight_says_which_day_it_is() {
        // At 00:30 on Wednesday, "tomorrow" is Thursday — the row says the date, so a user who
        // meant the day they are still awake in sees it before ↵.
        let h = harness(FakeEventStore::granted());
        let late = env_at("2026-10-28T00:30:00[Asia/Dubai]");
        assert_eq!(h.agenda.preview("remind me tomorrow at 9 to call Sam", &late).unwrap().when, "Thu 29 Oct, 9:00 AM");
        assert_eq!(h.agenda.preview("remind me tomorrow to call Sam", &late).unwrap().when, "Thu 29 Oct");
    }

    #[tokio::test]
    async fn write_only_calendars_and_a_declined_upgrade_say_full_access_is_what_is_missing() {
        let fake = FakeEventStore::unasked();
        fake.set_access(AgendaEntity::Events, AgendaAccess::WriteOnly);
        fake.answer_prompt(AgendaEntity::Events, false);
        let h = harness(fake);
        let answer = h.agenda.run("agenda", &env()).await.unwrap();
        let AgendaAnswer::NeedsAccess { message, .. } = answer else { panic!("{answer:?}") };
        assert!(message.contains("Full Access"), "{message}");
    }

    #[tokio::test]
    async fn return_acts_on_the_day_the_row_said_when_midnight_falls_between() {
        // 23:59:59 on Tuesday: "remind me tomorrow at 9" is Wednesday 9:00 AM, and its row says so.
        // ↵ two seconds later, re-reading the text, made it Thursday's.
        let before = env_at("2026-10-27T23:59:59[Asia/Dubai]");
        let after = env_at("2026-10-28T00:00:01[Asia/Dubai]");
        let h = harness(FakeEventStore::granted());
        let row = h.agenda.preview("remind me tomorrow at 9 to call Sam", &before).unwrap();
        assert_eq!(row.when, "Wed 28 Oct, 9:00 AM");
        h.agenda.run_previewed(&row.query, &row.stamp, &after).await.unwrap();
        let due = h.fake.reminders()[0].1.due.unwrap();
        assert_eq!((due.year, due.month, due.day), (2026, 10, 28), "↵ added it for a day the row never said");
        // A read the same: "tomorrow" at 23:59:59 is Wednesday's agenda, whenever ↵ lands.
        let row = h.agenda.preview("tomorrow", &before).unwrap();
        assert_eq!(row.when, "Wed 28 Oct");
        let AgendaAnswer::Day { title, .. } = h.agenda.run_previewed(&row.query, &row.stamp, &after).await.unwrap() else { panic!() };
        assert!(title.ends_with("Wed 28 Oct"), "{title}");
    }

    #[tokio::test]
    async fn a_moment_the_row_said_that_passed_before_return_is_said_and_nothing_is_added() {
        // At 20:59:59 "at 9" is tonight's nine. At 21:00:01 the text alone reads tomorrow's 9 AM —
        // which no row said.
        let before = env_at("2026-10-27T20:59:59[Asia/Dubai]");
        let after = env_at("2026-10-27T21:00:01[Asia/Dubai]");
        let h = harness(FakeEventStore::granted());
        let row = h.agenda.preview("remind me at 9 to call Sam", &before).unwrap();
        let said = h.agenda.run_previewed(&row.query, &row.stamp, &after).await;
        assert!(matches!(said, Err(AgendaError::MomentPassed { .. })), "{said:?}");
        assert!(h.fake.reminders().is_empty(), "↵ added a reminder for a moment its row never said");
        assert!(said.unwrap_err().to_string().contains("9:00 PM"), "the sentence names what the row said");
    }

    #[tokio::test]
    async fn return_with_a_row_drawn_for_other_text_is_told_so_and_asks_nothing() {
        let h = harness(FakeEventStore::granted());
        let row = h.agenda.preview("remind me at 5 to call Sam", &env()).unwrap();
        assert_eq!(h.agenda.run_previewed("remind me at 6 to call Sam", &row.stamp, &env()).await, Err(AgendaError::RowChanged));
        let forged = PreviewStamp { as_of: row.stamp.as_of.clone(), check: "0".into() };
        assert_eq!(h.agenda.run_previewed(&row.query, &forged, &env()).await, Err(AgendaError::RowChanged));
        assert_eq!(h.fake.calls(), 0, "a row for other text read or wrote the calendar");
        assert!(h.fake.reminders().is_empty());
    }

    #[tokio::test]
    async fn the_permissions_pane_reads_both_without_asking() {
        let h = harness(FakeEventStore::unasked());
        assert_eq!(h.agenda.access().await.unwrap(), (AgendaAccess::NotDetermined, AgendaAccess::NotDetermined));
        assert_eq!(h.fake.prompts(), 0);
    }
}
