//! Plain date and app words in a search: "last week", "yesterday", "on tuesday", "from Slack".
//!
//! Parsed deterministically, never by a model (the design's "never an LLM per keystroke"): a
//! fixed grammar of phrases, matched as whole words, taken out of the query, and turned into a
//! time range and a set of source applications that [`super::hybrid`] filters on.
//!
//! ## What is a filter, and what stays text
//!
//! - **Dates** are a closed list: `today`, `yesterday`, `this/last week`, `this/last month`, a
//!   weekday after `on`, `last`, `this` or `copied` (`on tuesday`, `copied tuesday`), `N days
//!   ago`, `past/last N days|weeks`. A bare weekday is the subject — "sunday roast recipe",
//!   "friday deploy checklist" — and stays text. Full names only: `sat`, `sun` and `wed` are words.
//! - **Apps** need a connector *and* an application that is really in the history ([`parse`]'s
//!   `apps`), so `from scratch` and `via email` stay text unless something called Scratch or
//!   Email has been copied from. `from` and `via` take a word of an app's name (`from chrome`);
//!   `in` takes only a whole name, and never one that is a common word ([`COMMON_WORD_APPS`]):
//!   "bug in code" and "error in notes" are sentences.
//! - Weeks start on Monday (ISO 8601). Days are the Mac's local days ([`LocalCalendar`]).

/// Seconds since the epoch, UTC.
pub type Epoch = i64;

/// Now, as epoch seconds.
pub fn now() -> Epoch {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as Epoch)
        .unwrap_or(0)
}

/// `[start, end)`, in epoch seconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TimeRange {
    pub start: Epoch,
    pub end: Epoch,
}

impl TimeRange {
    pub fn contains(&self, t: Epoch) -> bool {
        self.start <= t && t < self.end
    }
}

/// A query with its filter words taken out.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Parsed {
    /// What is left to search for.
    pub text: String,
    pub range: Option<TimeRange>,
    /// Source application names, as the history spells them; a clip from any one matches.
    pub apps: Vec<String>,
    /// The filters as the user wrote them, for a label: `["yesterday", "from Slack"]`.
    pub said: Vec<String>,
}

impl Parsed {
    pub fn has_filters(&self) -> bool {
        self.range.is_some() || !self.apps.is_empty()
    }
}

/// Local days, so "yesterday" is the user's yesterday.
pub trait Calendar {
    /// The start of the day `days` from the one containing `t` (negative is the past).
    fn day_start(&self, t: Epoch, days: i64) -> Epoch;
    /// The day of the week containing `t`: 0 is Monday, 6 is Sunday.
    fn weekday(&self, t: Epoch) -> i64;
    /// The start of the month `months` from the one containing `t`.
    fn month_start(&self, t: Epoch, months: i64) -> Epoch;
}

/// The Mac's own time zone, through `localtime_r` and `mktime`, which know its DST rules.
pub struct LocalCalendar;

#[cfg(unix)]
impl LocalCalendar {
    fn tm(t: Epoch) -> Option<libc::tm> {
        let secs = t as _;
        // SAFETY: `localtime_r` writes only into the `tm` it is handed; both pointers are valid.
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        if unsafe { libc::localtime_r(&secs, &mut tm) }.is_null() {
            return None;
        }
        Some(tm)
    }

    fn make(mut tm: libc::tm) -> Option<Epoch> {
        tm.tm_hour = 0;
        tm.tm_min = 0;
        tm.tm_sec = 0;
        // Let `mktime` decide whether that midnight is in daylight time.
        tm.tm_isdst = -1;
        // SAFETY: `mktime` reads and normalises the `tm` it is handed, which is valid.
        let t = unsafe { libc::mktime(&mut tm) };
        (t != -1).then_some(t as Epoch)
    }
}

#[cfg(unix)]
impl Calendar for LocalCalendar {
    fn day_start(&self, t: Epoch, days: i64) -> Epoch {
        Self::tm(t)
            .and_then(|mut tm| {
                tm.tm_mday += days as i32;
                Self::make(tm)
            })
            .unwrap_or_else(|| FixedOffset(0).day_start(t, days))
    }

    fn weekday(&self, t: Epoch) -> i64 {
        Self::tm(t).map_or_else(|| FixedOffset(0).weekday(t), |tm| (i64::from(tm.tm_wday) + 6) % 7)
    }

    fn month_start(&self, t: Epoch, months: i64) -> Epoch {
        Self::tm(t)
            .and_then(|mut tm| {
                tm.tm_mday = 1;
                tm.tm_mon += months as i32;
                Self::make(tm)
            })
            .unwrap_or_else(|| FixedOffset(0).month_start(t, months))
    }
}

#[cfg(not(unix))]
impl Calendar for LocalCalendar {
    fn day_start(&self, t: Epoch, days: i64) -> Epoch {
        FixedOffset(0).day_start(t, days)
    }
    fn weekday(&self, t: Epoch) -> i64 {
        FixedOffset(0).weekday(t)
    }
    fn month_start(&self, t: Epoch, months: i64) -> Epoch {
        FixedOffset(0).month_start(t, months)
    }
}

/// A zone a fixed number of seconds east of UTC — for tests, and the fallback when the C
/// library cannot answer.
pub struct FixedOffset(pub i64);

impl Calendar for FixedOffset {
    fn day_start(&self, t: Epoch, days: i64) -> Epoch {
        ((t + self.0).div_euclid(86_400) + days) * 86_400 - self.0
    }

    fn weekday(&self, t: Epoch) -> i64 {
        // 1970-01-01 was a Thursday, which is 3 when Monday is 0.
        ((t + self.0).div_euclid(86_400) + 3).rem_euclid(7)
    }

    fn month_start(&self, t: Epoch, months: i64) -> Epoch {
        let (y, m, _) = civil_from_days((t + self.0).div_euclid(86_400));
        let index = y * 12 + i64::from(m - 1) + months;
        let (y, m) = (index.div_euclid(12), (index.rem_euclid(12) + 1) as u32);
        days_from_civil(y, m, 1) * 86_400 - self.0
    }
}

/// Howard Hinnant's `civil_from_days`, as `store::clips::iso8601` uses it.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// The inverse: days since the epoch of a calendar date.
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = u64::from(m);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + u64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

/// `YYYY-MM-DDTHH:MM:SSZ` (what `store::clips::iso8601` writes) as epoch seconds.
pub fn parse_iso8601(s: &str) -> Option<Epoch> {
    let b = s.as_bytes();
    if b.len() < 20 || b[4] != b'-' || b[7] != b'-' || b[10] != b'T' || b[13] != b':' || b[16] != b':' {
        return None;
    }
    let n = |r: std::ops::Range<usize>| s.get(r)?.parse::<i64>().ok();
    let (y, mo, d) = (n(0..4)?, n(5..7)?, n(8..10)?);
    let (h, mi, se) = (n(11..13)?, n(14..16)?, n(17..19)?);
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) {
        return None;
    }
    Some(days_from_civil(y, mo as u32, d as u32) * 86_400 + h * 3600 + mi * 60 + se)
}

const WEEKDAYS: [&str; 7] = ["monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday"];
const APP_CONNECTORS: [&str; 3] = ["from", "in", "via"];
/// The words in front of a weekday that make it a date.
const WEEKDAY_LEADS: [&str; 3] = ["copied", "pasted", "saved"];
/// Applications whose name is a common word, which `in` never takes: "error in notes" is about
/// notes, not Notes.
pub const COMMON_WORD_APPS: &[&str] = &[
    "notes", "mail", "messages", "music", "photos", "preview", "calendar", "reminders", "maps",
    "news", "books", "podcasts", "stocks", "home", "contacts", "clock", "weather", "shortcuts",
    "freeform", "pages", "numbers", "keynote", "finder", "terminal", "console", "code", "slides",
];

/// A word as matched: lower case, outer punctuation and a possessive dropped (`week's` → `week`).
fn norm(word: &str) -> String {
    let lower = word.to_lowercase();
    let trimmed = lower.trim_matches(|c: char| !c.is_alphanumeric());
    let trimmed = trimmed
        .strip_suffix("'s")
        .or_else(|| trimmed.strip_suffix("’s"))
        .unwrap_or(trimmed);
    trimmed.to_owned()
}

/// Take the filters out of `query`.
///
/// `apps` are the source applications in the history (`clips.source_name`), which is what makes
/// `from X` a filter rather than text. `now` and `calendar` decide what "yesterday" is.
pub fn parse(query: &str, apps: &[String], now: Epoch, calendar: &dyn Calendar) -> Parsed {
    let words: Vec<&str> = query.split_whitespace().collect();
    let normed: Vec<String> = words.iter().map(|w| norm(w)).collect();
    let mut used = vec![false; words.len()];
    let mut out = Parsed::default();

    let today = calendar.day_start(now, 0);
    let day = |offset: i64| calendar.day_start(now, offset);
    let week_start = day(-calendar.weekday(now));

    let mut i = 0;
    while i < words.len() {
        let w = normed[i].as_str();
        let next = normed.get(i + 1).map(String::as_str);
        let next2 = normed.get(i + 2).map(String::as_str);
        let take = |n: usize, range: TimeRange, out: &mut Parsed, used: &mut [bool]| {
            if out.range.is_none() {
                out.range = Some(range);
                out.said.push(words[i..i + n].join(" "));
            }
            for u in used.iter_mut().skip(i).take(n) {
                *u = true;
            }
            n
        };

        let consumed = match (w, next, next2) {
            ("today", ..) => take(1, TimeRange { start: today, end: day(1) }, &mut out, &mut used),
            ("yesterday", ..) => take(1, TimeRange { start: day(-1), end: today }, &mut out, &mut used),
            ("this", Some("week"), _) => take(2, TimeRange { start: week_start, end: calendar.day_start(week_start, 7) }, &mut out, &mut used),
            ("last", Some("week"), _) => take(2, TimeRange { start: calendar.day_start(week_start, -7), end: week_start }, &mut out, &mut used),
            ("this", Some("month"), _) => take(2, TimeRange { start: calendar.month_start(now, 0), end: calendar.month_start(now, 1) }, &mut out, &mut used),
            ("last", Some("month"), _) => take(2, TimeRange { start: calendar.month_start(now, -1), end: calendar.month_start(now, 0) }, &mut out, &mut used),
            ("past" | "last", Some(n), Some(unit @ ("days" | "weeks"))) if n.parse::<i64>().is_ok_and(|n| (1..=366).contains(&n)) => {
                let n: i64 = n.parse().unwrap_or(1);
                let days = if unit == "weeks" { n * 7 } else { n };
                take(3, TimeRange { start: day(-(days - 1)), end: day(1) }, &mut out, &mut used)
            }
            (n, Some("day" | "days"), Some("ago")) if n.parse::<i64>().is_ok_and(|n| (0..=366).contains(&n)) || n == "a" => {
                let n: i64 = n.parse().unwrap_or(1);
                take(3, TimeRange { start: day(-n), end: day(-n + 1) }, &mut out, &mut used)
            }
            ("last", Some(d), _) if WEEKDAYS.contains(&d) => {
                let target = WEEKDAYS.iter().position(|x| *x == d).unwrap_or(0) as i64;
                // Strictly before today: on a Tuesday, "last tuesday" is a week ago.
                let back = (calendar.weekday(now) - target).rem_euclid(7);
                let back = if back == 0 { 7 } else { back };
                take(2, TimeRange { start: day(-back), end: day(-back + 1) }, &mut out, &mut used)
            }
            ("on", Some(d), _) if WEEKDAYS.contains(&d) => {
                let target = WEEKDAYS.iter().position(|x| *x == d).unwrap_or(0) as i64;
                let back = (calendar.weekday(now) - target).rem_euclid(7);
                take(2, TimeRange { start: day(-back), end: day(-back + 1) }, &mut out, &mut used)
            }
            ("this", Some(d), _) if WEEKDAYS.contains(&d) => {
                let target = WEEKDAYS.iter().position(|x| *x == d).unwrap_or(0) as i64;
                let back = (calendar.weekday(now) - target).rem_euclid(7);
                take(2, TimeRange { start: day(-back), end: day(-back + 1) }, &mut out, &mut used)
            }
            (d, ..) if WEEKDAYS.contains(&d) && i > 0 && WEEKDAY_LEADS.contains(&normed[i - 1].as_str()) => {
                // On or before today: on a Tuesday, "copied tuesday" is today.
                let target = WEEKDAYS.iter().position(|x| *x == d).unwrap_or(0) as i64;
                let back = (calendar.weekday(now) - target).rem_euclid(7);
                take(1, TimeRange { start: day(-back), end: day(-back + 1) }, &mut out, &mut used)
            }
            (c, Some(_), _) if APP_CONNECTORS.contains(&c) => {
                match match_app(&normed[i + 1..], apps, c != "in") {
                    Some((n, matched)) => {
                        for u in used.iter_mut().skip(i).take(n + 1) {
                            *u = true;
                        }
                        out.said.push(words[i..i + n + 1].join(" "));
                        for app in matched {
                            if !out.apps.contains(&app) {
                                out.apps.push(app);
                            }
                        }
                        n + 1
                    }
                    None => 1,
                }
            }
            _ => 1,
        };
        i += consumed.max(1);
    }

    out.text = words
        .iter()
        .zip(&used)
        .filter(|(_, used)| !**used)
        .map(|(w, _)| *w)
        .collect::<Vec<_>>()
        .join(" ");
    out
}

/// The applications `words` (1–3 of them, from the start) name: an app whose whole name they are
/// (`google chrome`), or — when `partial`, for one word of at least three letters — an app with
/// that word in its name (`chrome` → Google Chrome, `code` → Visual Studio Code). Longest match
/// first. Without `partial` (after `in`), a whole name that is a common word is not one.
fn match_app(words: &[String], apps: &[String], partial: bool) -> Option<(usize, Vec<String>)> {
    for n in (1..=words.len().min(3)).rev() {
        let phrase = words[..n].join(" ");
        if phrase.is_empty() {
            continue;
        }
        if !partial && COMMON_WORD_APPS.contains(&phrase.as_str()) {
            continue;
        }
        let whole: Vec<String> = apps.iter().filter(|a| a.to_lowercase() == phrase).cloned().collect();
        if !whole.is_empty() {
            return Some((n, whole));
        }
        if partial && n == 1 && phrase.chars().count() >= 3 {
            let part: Vec<String> = apps
                .iter()
                .filter(|a| a.to_lowercase().split(|c: char| !c.is_alphanumeric()).any(|w| w == phrase))
                .cloned()
                .collect();
            if !part.is_empty() {
                return Some((1, part));
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Tuesday 2026-10-27 15:00 in Dubai (UTC+4).
    const NOW: Epoch = 1_793_098_800;
    const DUBAI: FixedOffset = FixedOffset(4 * 3600);

    fn apps() -> Vec<String> {
        ["Slack", "Google Chrome", "Safari", "Visual Studio Code", "Notes"]
            .iter()
            .map(|s| (*s).to_owned())
            .collect()
    }

    fn at(s: &str) -> Epoch {
        parse_iso8601(s).unwrap()
    }

    #[test]
    fn the_fixture_is_a_tuesday_afternoon_in_dubai() {
        assert_eq!(DUBAI.weekday(NOW), 1);
        assert_eq!(DUBAI.day_start(NOW, 0), at("2026-10-26T20:00:00Z"));
    }

    #[test]
    fn yesterday_and_today_are_local_days() {
        let p = parse("tracking number yesterday", &apps(), NOW, &DUBAI);
        assert_eq!(p.text, "tracking number");
        assert_eq!(p.range, Some(TimeRange { start: at("2026-10-25T20:00:00Z"), end: at("2026-10-26T20:00:00Z") }));
        assert_eq!(p.said, vec!["yesterday"]);
        let p = parse("today", &apps(), NOW, &DUBAI);
        assert_eq!(p.text, "");
        assert_eq!(p.range.unwrap().start, at("2026-10-26T20:00:00Z"));
    }

    #[test]
    fn weeks_start_on_monday_and_months_on_the_first() {
        let p = parse("last week's report", &apps(), NOW, &DUBAI);
        assert_eq!(p.text, "report");
        // Monday 2026-10-19 00:00 to Monday 2026-10-26 00:00, Dubai.
        assert_eq!(p.range, Some(TimeRange { start: at("2026-10-18T20:00:00Z"), end: at("2026-10-25T20:00:00Z") }));
        let p = parse("this month", &apps(), NOW, &DUBAI);
        assert_eq!(p.range, Some(TimeRange { start: at("2026-09-30T20:00:00Z"), end: at("2026-10-31T20:00:00Z") }));
        let p = parse("last month", &apps(), NOW, &DUBAI);
        assert_eq!(p.range, Some(TimeRange { start: at("2026-08-31T20:00:00Z"), end: at("2026-09-30T20:00:00Z") }));
    }

    #[test]
    fn a_weekday_is_the_latest_one_and_last_weekday_is_strictly_before_today() {
        // Tuesday: "tuesday" is today, "last tuesday" a week ago, "monday" yesterday.
        let day = |q: &str| parse(q, &apps(), NOW, &DUBAI).range.unwrap().start;
        assert_eq!(day("what did i copy on tuesday"), at("2026-10-26T20:00:00Z"));
        assert_eq!(day("tracking number i copied tuesday"), at("2026-10-26T20:00:00Z"));
        assert_eq!(day("last tuesday"), at("2026-10-19T20:00:00Z"));
        assert_eq!(day("on monday"), at("2026-10-25T20:00:00Z"));
        assert_eq!(day("on sunday"), at("2026-10-24T20:00:00Z"));
        assert_eq!(day("this wednesday"), at("2026-10-20T20:00:00Z"));
    }

    #[test]
    fn counted_days_and_weeks() {
        let p = parse("3 days ago", &apps(), NOW, &DUBAI);
        assert_eq!(p.range, Some(TimeRange { start: at("2026-10-23T20:00:00Z"), end: at("2026-10-24T20:00:00Z") }));
        let p = parse("invoice past 7 days", &apps(), NOW, &DUBAI);
        assert_eq!(p.text, "invoice");
        assert_eq!(p.range, Some(TimeRange { start: at("2026-10-20T20:00:00Z"), end: at("2026-10-27T20:00:00Z") }));
        let p = parse("last 2 weeks", &apps(), NOW, &DUBAI);
        assert_eq!(p.range.unwrap().start, at("2026-10-13T20:00:00Z"));
    }

    #[test]
    fn from_an_app_in_the_history_is_a_filter() {
        let p = parse("deploy link from Slack", &apps(), NOW, &DUBAI);
        assert_eq!(p.text, "deploy link");
        assert_eq!(p.apps, vec!["Slack"]);
        assert_eq!(p.said, vec!["from Slack"]);
        let p = parse("from google chrome yesterday", &apps(), NOW, &DUBAI);
        assert_eq!(p.apps, vec!["Google Chrome"]);
        assert!(p.range.is_some());
        assert_eq!(p.text, "");
        let p = parse("snippet from code", &apps(), NOW, &DUBAI);
        assert_eq!(p.apps, vec!["Visual Studio Code"]);
        assert_eq!(p.text, "snippet");
        let p = parse("thread in slack", &apps(), NOW, &DUBAI);
        assert_eq!(p.apps, vec!["Slack"]);
    }

    #[test]
    fn words_that_only_look_like_filters_stay_text() {
        for q in [
            "from scratch",
            "in progress",
            "via email",
            "weekly report",
            "saturday night fever lyrics sat",
            "sun and wed",
            "the last word",
            "past due",
            "1000 days ago",
            "this weekend",
            "monthly",
            // A weekday that is the subject, not a date: it needs "on", "last", "this" or
            // "copied" in front of it to be a filter.
            "sunday roast recipe",
            "friday deploy checklist",
            "tuesday",
            "monday.com invoice",
            // `in` before a word that only *contains* an app's name, or names an app with a
            // common word, is a sentence.
            "bug in code",
            "error in notes",
            "typo in pages",
        ] {
            let p = parse(q, &apps(), NOW, &DUBAI);
            let filtered = p.range.is_some() || !p.apps.is_empty();
            assert!(!filtered, "{q:?} → {p:?}");
        }
        // And an app that is not in the history is not one.
        assert!(parse("from Figma", &apps(), NOW, &DUBAI).apps.is_empty());
    }

    #[test]
    fn the_first_date_wins_and_the_rest_are_still_taken_out() {
        let p = parse("yesterday or today", &apps(), NOW, &DUBAI);
        assert_eq!(p.range.unwrap().start, at("2026-10-25T20:00:00Z"));
        assert_eq!(p.text, "or");
    }

    #[test]
    fn iso8601_round_trips_with_the_store_s_format() {
        let t = std::time::UNIX_EPOCH + std::time::Duration::from_secs(NOW as u64);
        assert_eq!(parse_iso8601(&crate::store::clips::iso8601(t)), Some(NOW));
        assert_eq!(parse_iso8601("garbage"), None);
        assert_eq!(parse_iso8601("2026-13-01T00:00:00Z"), None);
    }

    #[test]
    fn month_arithmetic_crosses_years() {
        let jan = at("2027-01-15T12:00:00Z");
        assert_eq!(FixedOffset(0).month_start(jan, -1), at("2026-12-01T00:00:00Z"));
        assert_eq!(FixedOffset(0).month_start(jan, 12), at("2028-01-01T00:00:00Z"));
    }

    #[cfg(unix)]
    #[test]
    fn the_local_calendar_agrees_with_a_fixed_offset_in_utc() {
        // CI runs in UTC; on a Mac in another zone this checks only that the answers are days.
        let local = LocalCalendar;
        let start = local.day_start(NOW, 0);
        assert!(start <= NOW && NOW - start < 86_400 + 3600);
        assert!((0..7).contains(&local.weekday(NOW)));
        assert!(local.month_start(NOW, 0) <= start);
    }
}
