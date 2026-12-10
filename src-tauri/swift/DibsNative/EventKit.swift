// Calendar and Reminders: EventKit, for the field's `agenda` (`src-tauri/src/agenda/`).
//
// Why Swift and not `objc2-event-kit`: EventKit's two calls that matter most are a completion
// handler (the permission request) and an `if #available(macOS 14.0, *)` choice between the full-
// access request and macOS 13's older one. Here they are three lines; in Rust they are a `block2`
// closure, a hand-rolled availability check and a new crate in `Cargo.toml`, which no stream may
// add on its own. The bridge already exists (`Probe.swift`) and keeps the same three rules:
//
// 1. Every API newer than macOS 13 is behind `if #available`. EventKit itself is in macOS 13, so
//    nothing here is weak-linked; the full-access calls are the only macOS 14 ones.
// 2. **Every function here blocks**, and is called from one thread only: the Rust side's EventKit
//    worker (`agenda/worker.rs`). The permission request waits on a semaphore for the user's
//    answer — fine there, a deadlock on the main thread, which is why nothing calls it there.
// 3. The C boundary carries bytes the caller owns: a buffer and its capacity in, the length of the
//    JSON written out. **Nothing is ever called twice to learn a length** — a second call to add a
//    reminder would add a second reminder — so an events list that will not fit is cut until it
//    does and says so (`"truncated": true`), and a short answer that does not fit is an error.

import EventKit
import Foundation

/// The one store. Made on first use, on the worker thread, and kept: an `EKEventStore` loads the
/// calendar database when it is made, and making one per call is what Apple's docs say not to do.
nonisolated(unsafe) private let store = EKEventStore()

/// The calendar a reminder's parts are counted on: Gregorian, in the Mac's zone — the calendar the
/// Rust side worked them out on (`jiff`, ISO; `agenda::store::DueParts`). Never `Calendar.current`,
/// which is whatever calendar the Mac is set to: the Buddhist one by default in Thailand, where
/// `2026` is 1483 in the Gregorian count and an alarm read on it would be five centuries gone.
private func gregorian() -> Calendar {
    var calendar = Calendar(identifier: .gregorian)
    calendar.timeZone = TimeZone.current
    return calendar
}

private func entityType(_ entity: Int32) -> EKEntityType {
    entity == 1 ? .reminder : .event
}

/// `bytes` into `buffer` when they fit; their length either way (as `snprintf` does).
private func write(_ bytes: [UInt8], _ buffer: UnsafeMutablePointer<UInt8>?, _ capacity: Int) -> Int {
    if let buffer, capacity >= bytes.count {
        bytes.withUnsafeBufferPointer { source in
            if let base = source.baseAddress {
                buffer.update(from: base, count: bytes.count)
            }
        }
    }
    return bytes.count
}

private func json(_ object: [String: Any]) -> [UInt8] {
    let data = (try? JSONSerialization.data(withJSONObject: object, options: [])) ?? Data(#"{"error":"could not encode"}"#.utf8)
    return Array(data)
}

private func text(_ pointer: UnsafePointer<UInt8>?, _ length: Int) -> String {
    guard let pointer, length > 0 else { return "" }
    return String(decoding: UnsafeBufferPointer(start: pointer, count: length), as: UTF8.self)
}

/// The authorization status's raw value: 0 not determined, 1 restricted, 2 denied, 3 full access
/// (macOS 13's "authorized" is the same value), 4 write-only (calendars, macOS 14+). Never asks.
@_cdecl("dibs_eventkit_access")
public func dibsEventKitAccess(_ entity: Int32) -> Int32 {
    Int32(EKEventStore.authorizationStatus(for: entityType(entity)).rawValue)
}

/// Ask the user — macOS's own prompt — and wait for the answer: `{"granted":true}`, or
/// `{"granted":false,"error":"…"}`. Full access on macOS 14+, the single older grant on macOS 13.
@_cdecl("dibs_eventkit_request")
public func dibsEventKitRequest(_ entity: Int32, _ buffer: UnsafeMutablePointer<UInt8>?, _ capacity: Int) -> Int {
    let done = DispatchSemaphore(value: 0)
    var granted = false
    var failure: String?
    let finish: (Bool, Error?) -> Void = { ok, error in
        granted = ok
        failure = error?.localizedDescription
        done.signal()
    }
    if #available(macOS 14.0, *) {
        if entityType(entity) == .reminder {
            store.requestFullAccessToReminders(completion: finish)
        } else {
            store.requestFullAccessToEvents(completion: finish)
        }
    } else {
        store.requestAccess(to: entityType(entity), completion: finish)
    }
    done.wait()
    // A store made before the grant does not see the calendars it was just given until it is
    // told to look again.
    if granted {
        store.reset()
    }
    var answer: [String: Any] = ["granted": granted]
    if let failure {
        answer["error"] = failure
    }
    return write(json(answer), buffer, capacity)
}

/// Look again at what macOS allows. A store made before a grant does not see the calendars it was
/// given — granted in System Settings while Dibs runs, say — until it is told to; the Rust side
/// calls this when the status it reads has changed since it last read it (`agenda::Agenda`).
@_cdecl("dibs_eventkit_reset")
public func dibsEventKitReset() {
    store.reset()
}

/// Whether the user is going to `event`: `cancelled` when the organiser cancelled it, `declined`
/// when the user is an attendee and said no, `going` otherwise. Rust leaves out the first two.
private func status(_ event: EKEvent) -> String {
    if event.status == .canceled {
        return "cancelled"
    }
    if let me = event.attendees?.first(where: { $0.isCurrentUser }), me.participantStatus == .declined {
        return "declined"
    }
    return "going"
}

/// Events overlapping `[from, to)` (seconds since 1970), earliest first, at most `limit`, and how
/// many there were:
/// `{"events":[{"title","start","end","allDay","calendar","location","status"}…],"truncated":false,"total":N}`.
@_cdecl("dibs_eventkit_events")
public func dibsEventKitEvents(_ from: Double, _ to: Double, _ limit: Int, _ buffer: UnsafeMutablePointer<UInt8>?, _ capacity: Int) -> Int {
    let predicate = store.predicateForEvents(
        withStart: Date(timeIntervalSince1970: from),
        end: Date(timeIntervalSince1970: to),
        calendars: nil
    )
    // `startDate` and `endDate` are implicitly unwrapped: an event without one — a malformed
    // subscription, a store mid-sync — would trap reading it, and a trap here takes Dibs with it
    // (nothing catches it across the bridge). So each is read as an optional, and an event without
    // both is left out.
    let found: [(event: EKEvent, start: Date, end: Date)] = store.events(matching: predicate)
        .compactMap { event in
            guard let start = event.startDate as Date?, let end = event.endDate as Date? else { return nil }
            return (event, start, end)
        }
        .sorted { $0.start < $1.start }
    var rows: [[String: Any]] = found.prefix(max(0, limit)).map { item in
        [
            "title": item.event.title ?? "",
            "start": item.start.timeIntervalSince1970,
            "end": item.end.timeIntervalSince1970,
            "allDay": item.event.isAllDay,
            "calendar": item.event.calendar?.title ?? "",
            "location": item.event.location ?? NSNull(),
            "status": status(item.event),
        ]
    }
    var truncated = found.count > rows.count
    var bytes = json(["events": rows, "truncated": truncated, "total": found.count])
    // Cut, never call again: halve the list until the answer fits the caller's buffer.
    while bytes.count > capacity && !rows.isEmpty {
        rows.removeLast(max(1, rows.count / 2))
        truncated = true
        bytes = json(["events": rows, "truncated": truncated, "total": found.count])
    }
    return write(bytes, buffer, capacity)
}

/// Add a reminder to the default list: `{"id":"…"}`, or `{"error":"…","code":"…"}`. `year` is 0 for
/// one with no due date; `timed` is 0 for an all-day one, which is due on `year`-`month`-`day`.
/// A timed one is due at the instant `at` (seconds since 1970) — its day and time read off it in
/// the Mac's zone, and its alarm set at it, because a due time without one is a reminder that never
/// reminds. **The instant, never a wall clock's hour and minute**: in the hour the clocks go back
/// those name two moments, and the alarm went to the first, up to an hour early.
@_cdecl("dibs_eventkit_add_reminder")
public func dibsEventKitAddReminder(
    _ title: UnsafePointer<UInt8>?, _ titleLength: Int,
    _ year: Int32, _ month: Int32, _ day: Int32, _ timed: Int32, _ at: Double,
    _ buffer: UnsafeMutablePointer<UInt8>?, _ capacity: Int
) -> Int {
    guard let list = store.defaultCalendarForNewReminders() else {
        return write(json(["error": "Reminders has no default list.", "code": "noDefaultList"]), buffer, capacity)
    }
    let reminder = EKReminder(eventStore: store)
    reminder.title = text(title, titleLength)
    reminder.calendar = list
    let calendar = gregorian()
    if timed != 0 && at.isFinite {
        let moment = Date(timeIntervalSince1970: at)
        // Said, not left to the reader: components with no calendar are read on the user's own.
        var due = calendar.dateComponents([.year, .month, .day, .hour, .minute], from: moment)
        due.calendar = calendar
        due.timeZone = calendar.timeZone
        reminder.dueDateComponents = due
        reminder.addAlarm(EKAlarm(absoluteDate: moment))
    } else if year > 0 {
        var due = DateComponents()
        due.calendar = calendar
        due.year = Int(year)
        due.month = Int(month)
        due.day = Int(day)
        reminder.dueDateComponents = due
    }
    do {
        try store.save(reminder, commit: true)
        return write(json(["id": reminder.calendarItemIdentifier]), buffer, capacity)
    } catch {
        return write(json(["error": error.localizedDescription, "code": "failed"]), buffer, capacity)
    }
}

/// Remove the reminder `id`: `{"removed":true}`, `{"removed":false}` when it was already gone, or
/// `{"error":"…"}`.
@_cdecl("dibs_eventkit_remove_reminder")
public func dibsEventKitRemoveReminder(_ id: UnsafePointer<UInt8>?, _ idLength: Int, _ buffer: UnsafeMutablePointer<UInt8>?, _ capacity: Int) -> Int {
    guard let reminder = store.calendarItem(withIdentifier: text(id, idLength)) as? EKReminder else {
        return write(json(["removed": false]), buffer, capacity)
    }
    do {
        try store.remove(reminder, commit: true)
        return write(json(["removed": true]), buffer, capacity)
    } catch {
        return write(json(["error": error.localizedDescription]), buffer, capacity)
    }
}
