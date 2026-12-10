//! Local time, for the system prompt and for tools that speak in the user's days.
//!
//! "What did I copy on Tuesday?" is a question about the user's Tuesday, and the history stores
//! UTC. So a tool turns a local date into the UTC instant its midnight began, and shows each
//! clip's time back in local terms — with the offset that applied *then*, not now, because a clip
//! from before the clocks changed was copied an hour away from what today's offset says.
//!
//! Through `libc`'s `localtime_r` and `mktime` rather than a time-zone crate: they read the same
//! zone database macOS does, with no dependency to add, and they are the two calls every
//! language's standard library makes underneath. [`Clock`] is the seam, so tests run on a fixed
//! clock at a fixed offset whatever machine they are on.

/// A moment on the user's wall clock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalTime {
    pub year: i32,
    /// 1–12.
    pub month: u32,
    /// 1–31.
    pub day: u32,
    /// 0 is Sunday, as `tm_wday` counts.
    pub weekday: u32,
    pub hour: u32,
    pub minute: u32,
    /// East of UTC, in seconds: +3600 for BST, −18000 for EST.
    pub offset_seconds: i32,
}

const WEEKDAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
const MONTHS: [&str; 12] = [
    "January", "February", "March", "April", "May", "June", "July", "August", "September", "October",
    "November", "December",
];

impl LocalTime {
    pub fn weekday_name(&self) -> &'static str {
        WEEKDAYS[(self.weekday % 7) as usize]
    }

    pub fn month_name(&self) -> &'static str {
        MONTHS[((self.month.clamp(1, 12)) - 1) as usize]
    }

    /// `2026-10-27`.
    pub fn date(&self) -> String {
        format!("{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }

    /// `14:05`.
    pub fn clock(&self) -> String {
        format!("{:02}:{:02}", self.hour, self.minute)
    }

    /// `UTC+01:00`, `UTC-05:00`, `UTC+05:30`.
    pub fn offset(&self) -> String {
        let sign = if self.offset_seconds < 0 { '-' } else { '+' };
        let minutes = self.offset_seconds.unsigned_abs() / 60;
        format!("UTC{sign}{:02}:{:02}", minutes / 60, minutes % 60)
    }

    /// `Tue 2026-10-21 14:03`, what a tool result shows the model for a clip.
    pub fn stamp(&self) -> String {
        format!("{} {} {}", &self.weekday_name()[..3], self.date(), self.clock())
    }

    /// `Tue 21 Oct`, what a card shows a person.
    pub fn short(&self) -> String {
        format!("{} {} {}", &self.weekday_name()[..3], self.day, &self.month_name()[..3])
    }
}

/// Where "now" and the local zone come from.
pub trait Clock: Send + Sync {
    /// Seconds since the Unix epoch.
    fn now(&self) -> i64;
    /// `epoch` on the user's wall clock.
    fn local(&self, epoch: i64) -> LocalTime;
    /// The instant local midnight began on this date, or `None` for a date that is not one.
    fn local_midnight(&self, year: i32, month: u32, day: u32) -> Option<i64>;
}

/// The machine's own clock and zone.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> i64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
            .unwrap_or(0)
    }

    fn local(&self, epoch: i64) -> LocalTime {
        // `time_t` is 64 bits on every target Dibs builds for.
        let t: libc::time_t = epoch;
        // SAFETY: `tm` is a plain C struct that zeroed memory initialises validly, and
        // `localtime_r` writes only into it. `t` outlives the call. The `_r` form is the
        // thread-safe one: it shares no static buffer.
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        let filled = unsafe { !libc::localtime_r(&t, &mut tm).is_null() };
        if !filled {
            return at_offset(epoch, 0);
        }
        LocalTime {
            year: tm.tm_year + 1900,
            month: u32::try_from(tm.tm_mon + 1).unwrap_or(1),
            day: u32::try_from(tm.tm_mday).unwrap_or(1),
            weekday: u32::try_from(tm.tm_wday).unwrap_or(0),
            hour: u32::try_from(tm.tm_hour).unwrap_or(0),
            minute: u32::try_from(tm.tm_min).unwrap_or(0),
            offset_seconds: i32::try_from(tm.tm_gmtoff).unwrap_or(0),
        }
    }

    fn local_midnight(&self, year: i32, month: u32, day: u32) -> Option<i64> {
        if !(1..=12).contains(&month) || !(1..=days_in_month(year, month)).contains(&day) {
            return None;
        }
        // SAFETY: as above; `mktime` reads and normalises `tm`, which we own. `tm_isdst = -1`
        // asks it to work out whether summer time applied on that date.
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        tm.tm_year = year - 1900;
        tm.tm_mon = i32::try_from(month).ok()? - 1;
        tm.tm_mday = i32::try_from(day).ok()?;
        tm.tm_isdst = -1;
        let t: i64 = unsafe { libc::mktime(&mut tm) };
        (t != -1).then_some(t)
    }
}

/// A clock stopped at `now`, in a zone `offset_seconds` east of UTC with no summer time.
#[derive(Debug, Clone, Copy)]
pub struct FixedClock {
    pub now: i64,
    pub offset_seconds: i32,
}

impl Clock for FixedClock {
    fn now(&self) -> i64 {
        self.now
    }

    fn local(&self, epoch: i64) -> LocalTime {
        at_offset(epoch, self.offset_seconds)
    }

    fn local_midnight(&self, year: i32, month: u32, day: u32) -> Option<i64> {
        if !(1..=12).contains(&month) || !(1..=days_in_month(year, month)).contains(&day) {
            return None;
        }
        Some(days_from_civil(year, month, day) * 86_400 - i64::from(self.offset_seconds))
    }
}

/// `epoch` at a fixed offset, by the calendar arithmetic below.
pub fn at_offset(epoch: i64, offset_seconds: i32) -> LocalTime {
    let local = epoch + i64::from(offset_seconds);
    let days = local.div_euclid(86_400);
    let secs = local.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    LocalTime {
        year,
        month,
        day,
        // 1970-01-01 was a Thursday.
        weekday: u32::try_from((days + 4).rem_euclid(7)).unwrap_or(0),
        hour: u32::try_from(secs / 3600).unwrap_or(0),
        minute: u32::try_from((secs % 3600) / 60).unwrap_or(0),
        offset_seconds,
    }
}

/// Days since 1970-01-01 of a proleptic Gregorian date (Howard Hinnant's algorithm).
pub fn days_from_civil(year: i32, month: u32, day: u32) -> i64 {
    let y = i64::from(year) - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = i64::from(month);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The date `days` after 1970-01-01.
pub fn civil_from_days(days: i64) -> (i32, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (
        i32::try_from(year).unwrap_or(1970),
        u32::try_from(month).unwrap_or(1),
        u32::try_from(day).unwrap_or(1),
    )
}

fn days_in_month(year: i32, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 => 29,
        _ => 28,
    }
}

/// Seconds since the epoch of an ISO 8601 UTC timestamp as the store writes them —
/// `2026-10-21T13:03:05.123Z` — or `None` for anything else.
pub fn parse_utc(stamp: &str) -> Option<i64> {
    let stamp = stamp.trim();
    let date = stamp.get(0..10)?;
    let (year, month, day) = parse_date(date)?;
    let mut epoch = days_from_civil(year, month, day) * 86_400;
    if let Some(time) = stamp.get(11..19) {
        let mut parts = time.split(':').map(|p| p.parse::<i64>().ok());
        let (h, m, s) = (parts.next()??, parts.next()??, parts.next()??);
        epoch += h * 3600 + m * 60 + s;
    }
    Some(epoch)
}

/// `(year, month, day)` of `YYYY-MM-DD`, checked.
pub fn parse_date(date: &str) -> Option<(i32, u32, u32)> {
    let mut parts = date.trim().splitn(3, '-');
    let year: i32 = parts.next()?.parse().ok()?;
    let month: u32 = parts.next()?.parse().ok()?;
    let day: u32 = parts.next()?.get(0..2)?.parse().ok()?;
    ((1..=12).contains(&month) && (1..=days_in_month(year, month)).contains(&day)).then_some((year, month, day))
}

/// `epoch` as the store writes a timestamp: `2026-10-21T13:03:05.000Z`, so it compares as text
/// against the store's own.
pub fn utc_stamp(epoch: i64) -> String {
    let t = at_offset(epoch, 0);
    let secs = epoch.rem_euclid(60);
    format!("{}T{:02}:{:02}:{:02}.000Z", t.date(), t.hour, t.minute, secs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_calendar_arithmetic_round_trips_across_leap_years_and_the_epoch() {
        for (y, m, d) in [(1970, 1, 1), (2000, 2, 29), (2024, 12, 31), (2026, 10, 27), (1969, 12, 31)] {
            assert_eq!(civil_from_days(days_from_civil(y, m, d)), (y, m, d));
        }
        // 2026-10-27 is a Tuesday.
        let tuesday = at_offset(days_from_civil(2026, 10, 27) * 86_400, 0);
        assert_eq!(tuesday.weekday_name(), "Tuesday");
    }

    #[test]
    fn a_stored_timestamp_reads_back_as_the_instant_it_names() {
        let epoch = parse_utc("2026-10-21T13:03:05.123Z").unwrap();
        assert_eq!(utc_stamp(epoch), "2026-10-21T13:03:05.000Z");
        assert_eq!(parse_utc("yesterday"), None);
        assert_eq!(parse_date("2026-02-30"), None);
    }

    #[test]
    fn a_fixed_clock_puts_local_midnight_at_its_offset() {
        let dubai = FixedClock { now: 0, offset_seconds: 4 * 3600 };
        let midnight = dubai.local_midnight(2026, 10, 21).unwrap();
        assert_eq!(utc_stamp(midnight), "2026-10-20T20:00:00.000Z");
        let local = dubai.local(midnight);
        assert_eq!((local.date(), local.clock(), local.offset()), ("2026-10-21".into(), "00:00".into(), "UTC+04:00".into()));
        let new_york = FixedClock { now: 0, offset_seconds: -5 * 3600 };
        assert_eq!(new_york.local(0).offset(), "UTC-05:00");
    }

    #[test]
    fn the_system_clock_agrees_with_itself_about_midnight() {
        // Whatever zone the machine is in: the local midnight of today's local date is a moment
        // whose local time is 00:00 on that date.
        let clock = SystemClock;
        let today = clock.local(clock.now());
        let midnight = clock.local_midnight(today.year, today.month, today.day).unwrap();
        let back = clock.local(midnight);
        assert_eq!((back.date(), back.clock()), (today.date(), "00:00".to_owned()));
    }
}
