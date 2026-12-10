//! The calendar and the reminders, behind a trait — EventKit on a Mac
//! (`platform/macos/native/eventkit.rs`), [`super::fake::FakeEventStore`] everywhere else.
//!
//! Every call is **blocking**, and that is deliberate: they run on the one EventKit thread
//! ([`super::worker::Worker`]), never on a Tokio worker and never on the main thread. A call that
//! asks the user something ([`EventStore::request_access`]) blocks until they answer.
//!
//! The shapes are EventKit's, cut to what the field draws: an event's title, start, end, whether it
//! is all day, its calendar and its location; a reminder's title and when it is due.

use serde::Serialize;
use ts_rs::TS;

/// What kind of thing is asked for. EventKit authorises each separately.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub enum AgendaEntity {
    Events,
    Reminders,
}

/// What macOS has said about Dibs and one entity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub enum AgendaAccess {
    /// Never asked. The first explicit ↵ asks.
    NotDetermined,
    /// A profile or parental control forbids it; nothing the user does in Dibs changes it.
    Restricted,
    /// The user said no, or took it away in System Settings.
    Denied,
    /// macOS 14+ "full access", or macOS 13's "authorized".
    FullAccess,
    /// macOS 14+ calendars, write-only: Dibs could add events but not read them.
    WriteOnly,
}

impl AgendaAccess {
    /// Whether reading is allowed now.
    pub fn reads(self) -> bool {
        self == AgendaAccess::FullAccess
    }
}

/// One event, as the store gave it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalendarEvent {
    pub title: String,
    /// Seconds since the Unix epoch.
    pub start: i64,
    pub end: i64,
    pub all_day: bool,
    pub calendar: String,
    pub location: Option<String>,
    /// Whether the user is going: EventKit's `status` and, where they are an attendee, their own
    /// `participantStatus`.
    pub status: EventStatus,
}

/// What the calendar says about the user and one event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EventStatus {
    /// On, and not declined — confirmed, tentative, or an event with no attendees at all.
    #[default]
    Going,
    /// The user is an attendee and said no.
    Declined,
    /// The organiser cancelled it.
    Cancelled,
}

/// One read's events: earliest first, at most the `limit` asked for, and how many the store found.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct EventList {
    pub events: Vec<CalendarEvent>,
    /// Every event the store found in the range, the ones past `limit` included — what "…and N
    /// more" counts. The real store cuts its answer to `limit` (`EventKit.swift`), so the length
    /// of `events` can never say this.
    pub total: usize,
}

/// When a new reminder is due: a day in the Mac's zone — on the Gregorian calendar, which is
/// `jiff`'s, and which the Swift side reads it on too (never the user's own calendar,
/// `tests/architecture.rs`) — and, for a timed one, **the instant**.
///
/// The instant, not the wall clock's hour and minute: in the hour the clocks go back, a wall-clock
/// 01:10 is two moments, and EventKit read it as the first — so "in 20 minutes" at 01:50 BST was
/// due forty minutes in the past (bug hunt 030, mini #12).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DueParts {
    pub year: i16,
    pub month: i8,
    pub day: i8,
    /// Seconds since the Unix epoch, for a reminder at a moment; `None` is an all-day reminder.
    pub at: Option<i64>,
}

/// A reminder to add.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewReminder {
    pub title: String,
    pub due: Option<DueParts>,
}

/// Why a call did not do what it was asked.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum StoreError {
    /// Access is not granted — or was, and has been taken away since it was checked.
    #[error("macOS has not given Dibs access to this.")]
    NotAllowed,
    /// There is no list to add a reminder to.
    #[error("Reminders has no default list to add to.")]
    NoDefaultList,
    /// EventKit said something else; its words.
    #[error("{0}")]
    Failed(String),
}

/// The calendar and the reminders.
pub trait EventStore: Send {
    /// What macOS says now. Never asks the user.
    fn access(&self, entity: AgendaEntity) -> AgendaAccess;
    /// Ask the user — macOS's own prompt, once — and block until they answer. `true` for yes.
    /// macOS 14+ asks for full access; macOS 13 for the older, single grant.
    fn request_access(&self, entity: AgendaEntity) -> Result<bool, StoreError>;
    /// Events overlapping `[from, to)`, earliest first, at most `limit` (a store may send more, and
    /// the caller cuts them), and how many there were. Every event in the range, with its
    /// [`EventStatus`]: the caller leaves out what the user is not going to.
    fn events(&self, from: i64, to: i64, limit: usize) -> Result<EventList, StoreError>;
    /// Add a reminder to the default list; its identifier.
    fn add_reminder(&self, reminder: &NewReminder) -> Result<String, StoreError>;
    /// Remove the reminder `id`. `false` when it was already gone.
    fn remove_reminder(&self, id: &str) -> Result<bool, StoreError>;
    /// Look again at what macOS allows: a store made before a grant does not see the calendars it
    /// was given until it is told to (`EKEventStore.reset`).
    fn reset(&self) {}
}
