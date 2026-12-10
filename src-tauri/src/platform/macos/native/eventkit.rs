//! EventKit, through the Swift bridge (`swift/DibsNative/EventKit.swift`): the macOS
//! [`EventStore`] behind the field's calendar (`agenda/`).
//!
//! Thin, like the rest of `native/`: each method is one call across the C boundary and the parse
//! of the JSON that came back. The decisions — when to ask, what to read, what a denial says — are
//! `agenda`'s, against a fake that refuses what this refuses.
//!
//! **Called from one thread only**, the agenda's EventKit worker: every call here blocks, and
//! [`EventStore::request_access`] blocks until the user answers macOS's prompt.
//!
//! **One call per operation, never two.** The Swift side writes JSON into a buffer this side owns
//! and returns the length. A second call to learn a longer length would, for `add_reminder`, add a
//! second reminder; so the buffer is big enough for any answer but an events list, and the Swift
//! cuts an events list until it fits ([`ANSWER_CAP`]).

use serde::Deserialize;

use crate::agenda::store::{AgendaAccess, AgendaEntity, CalendarEvent, DueParts, EventList, EventStatus, EventStore, NewReminder, StoreError};

extern "C" {
    fn dibs_eventkit_access(entity: i32) -> i32;
    fn dibs_eventkit_request(entity: i32, buffer: *mut u8, capacity: isize) -> isize;
    fn dibs_eventkit_reset();
    fn dibs_eventkit_events(from: f64, to: f64, limit: isize, buffer: *mut u8, capacity: isize) -> isize;
    #[allow(clippy::too_many_arguments)]
    fn dibs_eventkit_add_reminder(
        title: *const u8,
        title_length: isize,
        year: i32,
        month: i32,
        day: i32,
        timed: i32,
        at: f64,
        buffer: *mut u8,
        capacity: isize,
    ) -> isize;
    fn dibs_eventkit_remove_reminder(id: *const u8, id_length: isize, buffer: *mut u8, capacity: isize) -> isize;
}

/// The buffer every call writes into. An events list is cut to fit it (and says so); every other
/// answer is under a kilobyte.
pub const ANSWER_CAP: usize = 1024 * 1024;

/// EventKit, on this Mac.
#[derive(Debug, Default)]
pub struct MacEventStore;

fn code(entity: AgendaEntity) -> i32 {
    match entity {
        AgendaEntity::Events => 0,
        AgendaEntity::Reminders => 1,
    }
}

/// `EKAuthorizationStatus`'s raw value, read. A value newer than this file is "not determined":
/// the next ↵ asks, and macOS answers from what it knows.
pub fn access_from_raw(raw: i32) -> AgendaAccess {
    match raw {
        1 => AgendaAccess::Restricted,
        2 => AgendaAccess::Denied,
        3 => AgendaAccess::FullAccess,
        4 => AgendaAccess::WriteOnly,
        _ => AgendaAccess::NotDetermined,
    }
}

/// Call `f` with a fresh buffer and return the JSON it wrote — or an error when the answer did not
/// fit, which the Swift side never lets an events list do.
fn answer(f: impl FnOnce(*mut u8, isize) -> isize) -> Result<Vec<u8>, StoreError> {
    let mut buffer = vec![0u8; ANSWER_CAP];
    let written = f(buffer.as_mut_ptr(), buffer.len() as isize);
    let written = usize::try_from(written).map_err(|_| StoreError::Failed(format!("EventKit returned an impossible length ({written})")))?;
    if written > buffer.len() {
        return Err(StoreError::Failed(format!("EventKit's answer was {written} bytes, more than Dibs reads")));
    }
    buffer.truncate(written);
    Ok(buffer)
}

#[derive(Debug, Deserialize, PartialEq)]
struct Granted {
    granted: bool,
    #[serde(default)]
    error: Option<String>,
}

#[derive(Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct WireEvent {
    title: String,
    start: f64,
    end: f64,
    all_day: bool,
    calendar: String,
    #[serde(default)]
    location: Option<String>,
    /// `going`, `declined` or `cancelled` (`EventKit.swift`). Absent from an older bridge: going.
    #[serde(default)]
    status: Option<String>,
}

#[derive(Debug, Deserialize, PartialEq)]
struct Events {
    events: Vec<WireEvent>,
    #[serde(default)]
    truncated: bool,
    /// Every event EventKit found in the range, the ones not sent included.
    #[serde(default)]
    total: Option<usize>,
}

fn status_from_wire(status: Option<&str>) -> EventStatus {
    match status {
        Some("declined") => EventStatus::Declined,
        Some("cancelled") => EventStatus::Cancelled,
        _ => EventStatus::Going,
    }
}

#[derive(Debug, Deserialize, PartialEq)]
struct Added {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    code: Option<String>,
}

#[derive(Debug, Deserialize, PartialEq)]
struct Removed {
    #[serde(default)]
    removed: bool,
    #[serde(default)]
    error: Option<String>,
}

fn parse<'a, T: Deserialize<'a>>(json: &'a [u8]) -> Result<T, StoreError> {
    serde_json::from_slice(json).map_err(|e| StoreError::Failed(format!("EventKit's answer did not parse: {e}")))
}

pub(crate) fn parse_granted(json: &[u8]) -> Result<bool, StoreError> {
    let granted: Granted = parse(json)?;
    match (granted.granted, granted.error) {
        (true, _) => Ok(true),
        // macOS's "no" carries no error; an error is EventKit failing to ask at all.
        (false, None) => Ok(false),
        (false, Some(e)) => Err(StoreError::Failed(e)),
    }
}

pub(crate) fn parse_events(json: &[u8]) -> Result<EventList, StoreError> {
    let wire: Events = parse(json)?;
    let sent = wire.events.len();
    // The total EventKit counted; without one (an answer cut to fit, from an older bridge), at
    // least what came, and one more when it says it was cut.
    let total = wire.total.unwrap_or(sent + usize::from(wire.truncated)).max(sent);
    let events = wire
        .events
        .into_iter()
        .filter(|e| e.start.is_finite() && e.end.is_finite())
        .map(|e| CalendarEvent {
            status: status_from_wire(e.status.as_deref()),
            title: e.title,
            start: e.start.floor() as i64,
            end: e.end.ceil() as i64,
            all_day: e.all_day,
            calendar: e.calendar,
            location: e.location.filter(|l| !l.trim().is_empty()),
        })
        .collect();
    Ok(EventList { events, total })
}

pub(crate) fn parse_added(json: &[u8]) -> Result<String, StoreError> {
    let added: Added = parse(json)?;
    match (added.id, added.error, added.code.as_deref()) {
        (Some(id), None, _) if !id.is_empty() => Ok(id),
        (_, _, Some("noDefaultList")) => Err(StoreError::NoDefaultList),
        (_, Some(e), _) => Err(StoreError::Failed(e)),
        _ => Err(StoreError::Failed("EventKit added the reminder and gave no identifier".into())),
    }
}

pub(crate) fn parse_removed(json: &[u8]) -> Result<bool, StoreError> {
    let removed: Removed = parse(json)?;
    match removed.error {
        Some(e) => Err(StoreError::Failed(e)),
        None => Ok(removed.removed),
    }
}

impl EventStore for MacEventStore {
    fn access(&self, entity: AgendaEntity) -> AgendaAccess {
        // SAFETY: plain integers in and out.
        access_from_raw(unsafe { dibs_eventkit_access(code(entity)) })
    }

    fn request_access(&self, entity: AgendaEntity) -> Result<bool, StoreError> {
        // SAFETY: the buffer is valid for `capacity` writable bytes for the whole call, and the
        // Swift side writes at most `capacity` of them (`EventKit.swift`'s rule 3).
        let json = answer(|buffer, capacity| unsafe { dibs_eventkit_request(code(entity), buffer, capacity) })?;
        parse_granted(&json)
    }

    fn events(&self, from: i64, to: i64, limit: usize) -> Result<EventList, StoreError> {
        if self.access(AgendaEntity::Events) != AgendaAccess::FullAccess {
            // EventKit answers a store it has not authorised with an empty list, which would read
            // as "nothing on today" — the wrong sentence for "Dibs may not look".
            return Err(StoreError::NotAllowed);
        }
        let limit = isize::try_from(limit).unwrap_or(isize::MAX);
        // SAFETY: as in `request_access`.
        let json = answer(|buffer, capacity| unsafe { dibs_eventkit_events(from as f64, to as f64, limit, buffer, capacity) })?;
        parse_events(&json)
    }

    fn add_reminder(&self, reminder: &NewReminder) -> Result<String, StoreError> {
        if !matches!(self.access(AgendaEntity::Reminders), AgendaAccess::FullAccess | AgendaAccess::WriteOnly) {
            return Err(StoreError::NotAllowed);
        }
        let (year, month, day, timed, at) = match reminder.due {
            None => (0, 0, 0, 0, 0.0),
            // The instant, for a timed one: the Swift side reads its day and time off it in the
            // Mac's zone, and sets the alarm at it — never at a wall clock's reading of it.
            Some(DueParts { year, month, day, at }) => {
                (i32::from(year), i32::from(month), i32::from(day), i32::from(at.is_some()), at.unwrap_or(0) as f64)
            }
        };
        let title = reminder.title.as_bytes();
        // SAFETY: `title` is valid for `title.len()` bytes for the call, and only read; the buffer
        // as in `request_access`.
        let json = answer(|buffer, capacity| unsafe {
            dibs_eventkit_add_reminder(title.as_ptr(), title.len() as isize, year, month, day, timed, at, buffer, capacity)
        })?;
        parse_added(&json)
    }

    fn reset(&self) {
        // SAFETY: no arguments; blocks on the EventKit thread, which is the only caller.
        unsafe { dibs_eventkit_reset() }
    }

    fn remove_reminder(&self, id: &str) -> Result<bool, StoreError> {
        let id = id.as_bytes();
        // SAFETY: as in `add_reminder`.
        let json = answer(|buffer, capacity| unsafe { dibs_eventkit_remove_reminder(id.as_ptr(), id.len() as isize, buffer, capacity) })?;
        parse_removed(&json)
    }
}

/// Where the panel goes while macOS asks. See [`PanelPromptHost`].
pub const BELOW_SYSTEM_PROMPTS: isize = 0;

/// How many are aside now — read by every show (`panel.rs`), on the main thread, without the lock
/// the host holds while it waits on that thread (`agenda::aside::StepAside`).
pub(crate) static ASIDE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// The level a show puts the panel at now: below other processes' dialogs while one may be up.
pub(crate) fn level_for_show() -> isize {
    crate::agenda::aside::level_for_show(&ASIDE, super::super::panel::PANEL_LEVEL as isize, BELOW_SYSTEM_PROMPTS)
}

/// Gets the panel out from in front of another process's dialog, and puts it back: macOS's
/// permission prompt for Calendars or Reminders (`agenda::Agenda::run`), and a shortcut's own
/// "Choose from Menu" or "Ask for Input" for the length of a run (`shortcuts::Shortcuts`).
///
/// The panel sits at `NSPopUpMenuWindowLevel` (101, `panel.rs`), above ordinary windows *and*
/// system dialogs — a shortcut's dialog was measured at layer 8 (`ShortcutsViewService`,
/// 2026-10-28) — so a dialog of someone else's opens **behind** it: the occlusion Sol shipped
/// (ospfranco/sol#67: the reporter saw a frozen app and force-quit it). `request_accessibility`
/// hides every panel for this; that would empty the field here, and the answer or output the
/// user asked for would have nowhere to land. So the panel is lowered to an ordinary window's
/// level for as long as the dialog may be up, stays where it is with the field as it was, and is
/// raised again after.
///
/// The rule — every step aside lowers, the last back raises, a show in between stays below — is
/// `agenda::aside::StepAside`'s, tested there over a panel that is only a number. Each half runs
/// off the main thread and hops to it for the AppKit call, waiting for it, so a prompt or a run is
/// never started before the panel has moved.
pub struct PanelPromptHost(crate::agenda::aside::StepAside<AppKitLevel>);

impl Default for PanelPromptHost {
    fn default() -> Self {
        Self(crate::agenda::aside::StepAside::new(
            AppKitLevel,
            &ASIDE,
            super::super::panel::PANEL_LEVEL as isize,
            BELOW_SYSTEM_PROMPTS,
        ))
    }
}

impl crate::agenda::PromptHost for PanelPromptHost {
    fn before_prompt(&self) {
        self.0.before_prompt();
    }

    fn after_prompt(&self) {
        self.0.after_prompt();
    }
}

/// The panel's level, set on the main thread. The panel is found by the window number its last
/// show recorded (`panel.rs`), whatever its level and whether or not it is on screen — the window
/// a step aside lowered is found again at 0, and one hidden since is set too, so its next show
/// starts from the right level.
pub struct AppKitLevel;

impl crate::agenda::aside::PanelLevel for AppKitLevel {
    fn set(&self, level: isize) {
        use objc2_app_kit::NSApplication;
        use objc2_foundation::MainThreadMarker;
        let (tx, rx) = std::sync::mpsc::channel();
        super::super::windows::dispatch_to_main(move || {
            if let Some(mtm) = MainThreadMarker::new() {
                let app = NSApplication::sharedApplication(mtm);
                // By identity (`save_dialog::panel_window`): never the visible window at 101, which
                // could be an alert of Dibs's, or the save dialog itself.
                if let Some(panel) = super::super::save_dialog::panel_window(&app) {
                    panel.setLevel(level);
                }
            }
            let _ = tx.send(());
        });
        let _ = rx.recv();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_status_the_swift_side_can_give_reads_as_what_it_means() {
        assert_eq!(access_from_raw(0), AgendaAccess::NotDetermined);
        assert_eq!(access_from_raw(1), AgendaAccess::Restricted);
        assert_eq!(access_from_raw(2), AgendaAccess::Denied);
        assert_eq!(access_from_raw(3), AgendaAccess::FullAccess);
        assert_eq!(access_from_raw(4), AgendaAccess::WriteOnly);
        // A status newer than this file asks again rather than reading as granted.
        assert_eq!(access_from_raw(99), AgendaAccess::NotDetermined);
    }

    #[test]
    fn the_answers_the_swift_side_writes_parse_as_it_spells_them() {
        assert_eq!(parse_granted(br#"{"granted":true}"#), Ok(true));
        assert_eq!(parse_granted(br#"{"granted":false}"#), Ok(false));
        assert!(parse_granted(br#"{"granted":false,"error":"no Info.plist key"}"#).is_err());
        let list = parse_events(
            br#"{"events":[{"title":"Standup","start":1793080800.0,"end":1793081700.5,"allDay":false,"calendar":"Work","location":null,"status":"going"},
                           {"title":"","start":1793080800,"end":1793167200,"allDay":true,"calendar":"Home","location":" ","status":"declined"},
                           {"title":"Off","start":1793080800,"end":1793167200,"allDay":false,"calendar":"Home","status":"cancelled"}],"truncated":true,"total":75}"#,
        )
        .unwrap();
        let events = &list.events;
        assert_eq!(events.len(), 3);
        assert_eq!(list.total, 75, "the count EventKit made, not the length of what fit");
        assert_eq!((events[0].start, events[0].end), (1_793_080_800, 1_793_081_701));
        assert_eq!(events[1].location, None, "a blank location is no location");
        assert_eq!(
            events.iter().map(|e| e.status).collect::<Vec<_>>(),
            [EventStatus::Going, EventStatus::Declined, EventStatus::Cancelled]
        );
        // An older bridge's answer: no status is going, and no total is at least what came.
        let old = parse_events(br#"{"events":[{"title":"A","start":1,"end":2,"allDay":false,"calendar":"C"}],"truncated":false}"#).unwrap();
        assert_eq!((old.events[0].status, old.total), (EventStatus::Going, 1));
        assert_eq!(parse_added(br#"{"id":"ABC-123"}"#), Ok("ABC-123".into()));
        assert_eq!(parse_added(br#"{"error":"Reminders has no default list.","code":"noDefaultList"}"#), Err(StoreError::NoDefaultList));
        // EventKit's words carry curly apostrophes, so this one is a `str`'s bytes, not a `b""`.
        assert_eq!(
            parse_added(r#"{"error":"The operation couldn’t be completed.","code":"failed"}"#.as_bytes()),
            Err(StoreError::Failed("The operation couldn’t be completed.".into()))
        );
        assert!(parse_added(br#"{"id":""}"#).is_err());
        assert_eq!(parse_removed(br#"{"removed":true}"#), Ok(true));
        assert_eq!(parse_removed(br#"{"removed":false}"#), Ok(false));
        assert!(parse_removed(br#"{"error":"x"}"#).is_err());
        assert!(parse_events(b"not json").is_err());
    }

    #[test]
    fn the_real_bridge_answers_with_a_status_and_asks_nothing() {
        // Runs the real Swift on a Mac. Reading the status never prompts, so this is safe in any
        // test run; it prints the line a support question would start from.
        let store = MacEventStore;
        let events = store.access(AgendaEntity::Events);
        let reminders = store.access(AgendaEntity::Reminders);
        println!("eventkit: events {events:?}, reminders {reminders:?} [{}]", std::env::consts::ARCH);
    }

    #[test]
    fn an_events_list_cut_to_fit_still_parses() {
        // The Swift halves the list until it fits; whatever it sends is a whole JSON document.
        let mut rows = Vec::new();
        for i in 0..2_000 {
            rows.push(format!(r#"{{"title":"E{i}","start":{i},"end":{},"allDay":false,"calendar":"C"}}"#, i + 1));
        }
        let json = format!(r#"{{"events":[{}],"truncated":true}}"#, rows.join(","));
        let list = parse_events(json.as_bytes()).unwrap();
        assert_eq!(list.events.len(), 2_000);
        assert!(list.total > 2_000, "an answer cut to fit says there was more");
    }
}
