//! The subset of Moment.js's `format` that daily-note names are written in.
//!
//! Obsidian names a daily note by formatting today's date with a Moment pattern from
//! `daily-notes.json` — `YYYY-MM-DD` by default, `YYYY/MM/YYYY-MM-DD` or `dddd, MMMM Do YYYY`
//! in the wild. Dibs has to arrive at **the same file name Obsidian would**, or "append to
//! today's note" creates a second daily note beside the real one, which the user then has to
//! find and merge by hand. So this is strict in one direction on purpose:
//!
//! - Every token it knows is formatted exactly as Moment's English locale formats it.
//! - **Any letter it does not know is an error**, never a literal. Moment itself passes an
//!   unknown letter through, but Dibs cannot tell "a literal Moment would pass through" from
//!   "a token this subset lacks" (`k`, `S`, `x`, `LL`, the locale weeks `w`/`gggg`), and a
//!   guess that is wrong names the wrong file. Brackets (`[Daily] YYYY`) are how a pattern
//!   says literal text, and they are honoured.
//!
//! Locale weeks (`w`, `ww`, `gg`, `gggg`, `e`) are refused rather than computed: they depend
//! on the locale's first day of the week, which Obsidian reads from its own language setting
//! and Dibs cannot see. The ISO forms (`W`, `WW`, `GGGG`, `E`) are not locale-dependent and
//! are supported.

use std::fmt::Write as _;

/// A wall-clock moment, already in the user's time zone.
///
/// A plain value rather than a `SystemTime` so every case in the tests is a fixed date, and
/// so the one call that reads the zone (`now`) is the only impure line in the module.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalTime {
    pub year: i32,
    /// 1–12.
    pub month: u8,
    /// 1–31.
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
}

/// Why a pattern could not be used.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MomentError {
    #[error("the daily note format uses “{token}”, which Dibs cannot read yet")]
    Unsupported { token: String },
    #[error("the daily note format has an unclosed “[”")]
    UnclosedBracket,
    #[error("the daily note format is empty")]
    Empty,
}

impl LocalTime {
    /// Now, in the Mac's time zone.
    pub fn now() -> Self {
        Self::from_unix(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0),
        )
    }

    /// A Unix time in the local zone — `localtime_r`, the same call `actions::save` names
    /// files with, so the two never disagree about what day it is.
    #[cfg(unix)]
    pub fn from_unix(secs: i64) -> Self {
        let t = secs as libc::time_t;
        // SAFETY: `localtime_r` writes only into the `tm` it is handed, and both pointers are
        // valid for the call.
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        if unsafe { libc::localtime_r(&t, &mut tm) }.is_null() {
            return Self::from_unix_utc(secs);
        }
        Self {
            year: tm.tm_year + 1900,
            month: (tm.tm_mon + 1) as u8,
            day: tm.tm_mday as u8,
            hour: tm.tm_hour as u8,
            minute: tm.tm_min as u8,
            second: tm.tm_sec as u8,
        }
    }

    #[cfg(not(unix))]
    pub fn from_unix(secs: i64) -> Self {
        Self::from_unix_utc(secs)
    }

    /// UTC, for when the zone cannot be read. Howard Hinnant's `civil_from_days`.
    pub fn from_unix_utc(secs: i64) -> Self {
        let days = secs.div_euclid(86_400);
        let rem = secs.rem_euclid(86_400);
        let z = days + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z - era * 146_097;
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let y = yoe + era * 400;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let d = doy - (153 * mp + 2) / 5 + 1;
        let m = if mp < 10 { mp + 3 } else { mp - 9 };
        Self {
            year: (y + i64::from(m <= 2)) as i32,
            month: m as u8,
            day: d as u8,
            hour: (rem / 3600) as u8,
            minute: (rem % 3600 / 60) as u8,
            second: (rem % 60) as u8,
        }
    }

    pub fn ymd(year: i32, month: u8, day: u8) -> Self {
        Self { year, month, day, hour: 0, minute: 0, second: 0 }
    }

    pub fn with_time(mut self, hour: u8, minute: u8, second: u8) -> Self {
        self.hour = hour;
        self.minute = minute;
        self.second = second;
        self
    }

    /// The same wall time `days` days later (or earlier, when negative).
    pub fn plus_days(self, days: i64) -> Self {
        let n = days_from_civil(self.year, self.month, self.day) + days;
        let d = Self::from_unix_utc(n * 86_400);
        Self { hour: self.hour, minute: self.minute, second: self.second, ..d }
    }

    /// 0 = Sunday … 6 = Saturday, as `tm_wday` and Moment's `d`.
    pub fn weekday(&self) -> u8 {
        // 1970-01-01 was a Thursday (4).
        (days_from_civil(self.year, self.month, self.day) + 4).rem_euclid(7) as u8
    }

    /// 1-based day of the year.
    pub fn day_of_year(&self) -> u16 {
        (days_from_civil(self.year, self.month, self.day) - days_from_civil(self.year, 1, 1) + 1)
            as u16
    }

    /// The ISO 8601 week and the year it belongs to.
    pub fn iso_week(&self) -> (i32, u8) {
        let iso_weekday = i32::from((self.weekday() + 6) % 7 + 1); // Mon = 1 … Sun = 7
        let week = (i32::from(self.day_of_year()) - iso_weekday + 10) / 7;
        if week < 1 {
            (self.year - 1, iso_weeks_in(self.year - 1))
        } else if week > i32::from(iso_weeks_in(self.year)) {
            (self.year + 1, 1)
        } else {
            (self.year, week as u8)
        }
    }
}

fn days_from_civil(y: i32, m: u8, d: u8) -> i64 {
    let y = i64::from(y) - i64::from(m <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = i64::from(m);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn iso_weeks_in(year: i32) -> u8 {
    let p = |y: i32| (y + y.div_euclid(4) - y.div_euclid(100) + y.div_euclid(400)).rem_euclid(7);
    if p(year) == 4 || p(year - 1) == 3 {
        53
    } else {
        52
    }
}

const MONTHS: [&str; 12] = [
    "January", "February", "March", "April", "May", "June", "July", "August", "September",
    "October", "November", "December",
];
const WEEKDAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];

/// The tokens this subset formats, longest first so the scan is greedy the way Moment's is.
///
/// Every token starts with one of the letters in it; a letter that is the start of none of
/// them is refused (`MomentError::Unsupported`).
const TOKENS: &[&str] = &[
    "YYYY", "YY", "MMMM", "MMM", "MM", "Mo", "M", "DDDD", "DDDo", "DDD", "DD", "Do", "D", "dddd",
    "ddd", "dd", "do", "d", "E", "WW", "Wo", "W", "GGGG", "GG", "Qo", "Q", "HH", "H", "hh", "h",
    "mm", "m", "ss", "s", "A", "a",
];

/// One piece of a pattern: text to keep as it is, or a token to format.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Piece {
    Literal(String),
    Token(&'static str),
}

/// A pattern split into its pieces, or what in it cannot be read.
fn pieces(fmt: &str) -> Result<Vec<Piece>, MomentError> {
    if fmt.trim().is_empty() {
        return Err(MomentError::Empty);
    }
    let mut out = Vec::new();
    let mut literal = String::new();
    let chars: Vec<char> = fmt.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '[' {
            let close = chars[i + 1..]
                .iter()
                .position(|&ch| ch == ']')
                .ok_or(MomentError::UnclosedBracket)?;
            literal.extend(&chars[i + 1..i + 1 + close]);
            i += close + 2;
            continue;
        }
        if !c.is_ascii_alphabetic() {
            literal.push(c);
            i += 1;
            continue;
        }
        let rest: String = chars[i..].iter().take(4).collect();
        let Some(token) = TOKENS.iter().find(|tok| rest.starts_with(**tok)) else {
            // The whole run of letters, so the message names what the user wrote.
            let run: String = chars[i..].iter().take_while(|ch| **ch == c).collect();
            return Err(MomentError::Unsupported { token: run });
        };
        if !literal.is_empty() {
            out.push(Piece::Literal(std::mem::take(&mut literal)));
        }
        out.push(Piece::Token(token));
        i += token.chars().count();
    }
    if !literal.is_empty() {
        out.push(Piece::Literal(literal));
    }
    Ok(out)
}

/// Format `t` with the pattern `fmt`, or say which part of it cannot be read.
pub fn format(fmt: &str, t: &LocalTime) -> Result<String, MomentError> {
    let mut out = String::with_capacity(fmt.len() + 8);
    for piece in pieces(fmt)? {
        match piece {
            Piece::Literal(text) => out.push_str(&text),
            Piece::Token(token) => render(token, t, &mut out),
        }
    }
    Ok(out)
}

/// The tokens whose text depends on Obsidian's language: names, ordinals, AM/PM. Every other
/// token is digits, which every language Obsidian ships writes the same way.
const WORDED: &[&str] = &["MMMM", "MMM", "Mo", "DDDo", "Do", "dddd", "ddd", "dd", "do", "Wo", "Qo", "A", "a"];

/// Whether a pattern's output depends on Obsidian's language, so Dibs's English reading of
/// it may name a different file than Obsidian does.
pub fn locale_dependent(fmt: &str) -> bool {
    pieces(fmt).is_ok_and(|ps| ps.iter().any(|p| matches!(p, Piece::Token(t) if WORDED.contains(t))))
}

/// A regular expression matching any name the pattern could produce, in any language: digits
/// where it writes digits, a word where it writes a name, its literal text as it is. Anchored
/// at both ends.
pub fn pattern(fmt: &str) -> Result<regex::Regex, MomentError> {
    let mut re = String::from("^");
    for piece in pieces(fmt)? {
        match piece {
            Piece::Literal(text) => re.push_str(&regex::escape(&text)),
            Piece::Token(token) => re.push_str(match token {
                "YYYY" | "GGGG" => r"\d{4}",
                "YY" | "GG" | "MM" | "DD" | "WW" | "HH" | "hh" | "mm" | "ss" => r"\d{2}",
                "DDDD" => r"\d{3}",
                "DDD" => r"\d{1,3}",
                "M" | "D" | "W" | "H" | "h" | "m" | "s" => r"\d{1,2}",
                "d" | "E" | "Q" => r"\d",
                // An ordinal is digits and whatever the language puts after them: 1st, 1., 1er.
                "Mo" | "DDDo" | "Do" | "do" | "Wo" | "Qo" => r"\d{1,3}[^\s/]{0,4}",
                // A name: one word, in any script, maybe abbreviated with a dot.
                _ => r"[\p{L}\p{M}][\p{L}\p{M}'’\-]*\.?",
            }),
        }
    }
    re.push('$');
    // Every piece above is a valid fragment, so this cannot fail; a refusal reads as a format
    // error rather than a panic all the same.
    regex::Regex::new(&re).map_err(|_| MomentError::Unsupported { token: fmt.to_owned() })
}

/// Whether `fmt` can be used at all — `format` against a fixed date.
pub fn validate(fmt: &str) -> Result<(), MomentError> {
    format(fmt, &LocalTime::ymd(2026, 1, 1)).map(|_| ())
}

fn ordinal(n: u32) -> String {
    let suffix = match (n % 10, n % 100) {
        (_, 11..=13) => "th",
        (1, _) => "st",
        (2, _) => "nd",
        (3, _) => "rd",
        _ => "th",
    };
    format!("{n}{suffix}")
}

fn render(token: &str, t: &LocalTime, out: &mut String) {
    let hour12 = match t.hour % 12 {
        0 => 12,
        h => h,
    };
    let (iso_year, iso_week) = t.iso_week();
    let quarter = (t.month - 1) / 3 + 1;
    let month = MONTHS[usize::from(t.month - 1)];
    let weekday = WEEKDAYS[usize::from(t.weekday())];
    // `write!` into a `String` cannot fail.
    let _ = match token {
        "YYYY" => write!(out, "{:04}", t.year),
        "YY" => write!(out, "{:02}", t.year.rem_euclid(100)),
        "MMMM" => write!(out, "{month}"),
        "MMM" => write!(out, "{}", &month[..3]),
        "MM" => write!(out, "{:02}", t.month),
        "Mo" => write!(out, "{}", ordinal(u32::from(t.month))),
        "M" => write!(out, "{}", t.month),
        "DDDD" => write!(out, "{:03}", t.day_of_year()),
        "DDDo" => write!(out, "{}", ordinal(u32::from(t.day_of_year()))),
        "DDD" => write!(out, "{}", t.day_of_year()),
        "DD" => write!(out, "{:02}", t.day),
        "Do" => write!(out, "{}", ordinal(u32::from(t.day))),
        "D" => write!(out, "{}", t.day),
        "dddd" => write!(out, "{weekday}"),
        "ddd" => write!(out, "{}", &weekday[..3]),
        "dd" => write!(out, "{}", &weekday[..2]),
        "do" => write!(out, "{}", ordinal(u32::from(t.weekday()))),
        "d" => write!(out, "{}", t.weekday()),
        "E" => write!(out, "{}", (t.weekday() + 6) % 7 + 1),
        "WW" => write!(out, "{iso_week:02}"),
        "Wo" => write!(out, "{}", ordinal(u32::from(iso_week))),
        "W" => write!(out, "{iso_week}"),
        "GGGG" => write!(out, "{iso_year:04}"),
        "GG" => write!(out, "{:02}", iso_year.rem_euclid(100)),
        "Qo" => write!(out, "{}", ordinal(u32::from(quarter))),
        "Q" => write!(out, "{quarter}"),
        "HH" => write!(out, "{:02}", t.hour),
        "H" => write!(out, "{}", t.hour),
        "hh" => write!(out, "{hour12:02}"),
        "h" => write!(out, "{hour12}"),
        "mm" => write!(out, "{:02}", t.minute),
        "m" => write!(out, "{}", t.minute),
        "ss" => write!(out, "{:02}", t.second),
        "s" => write!(out, "{}", t.second),
        "A" => write!(out, "{}", if t.hour < 12 { "AM" } else { "PM" }),
        "a" => write!(out, "{}", if t.hour < 12 { "am" } else { "pm" }),
        _ => unreachable!("every entry in TOKENS has an arm"),
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fmt(pattern: &str, t: LocalTime) -> String {
        format(pattern, &t).unwrap_or_else(|e| panic!("{pattern}: {e}"))
    }

    #[test]
    fn obsidians_default_daily_name_is_the_iso_date() {
        assert_eq!(fmt("YYYY-MM-DD", LocalTime::ymd(2026, 10, 27)), "2026-10-27");
        assert_eq!(fmt("YYYY-MM-DD", LocalTime::ymd(2026, 1, 5)), "2026-01-05");
    }

    #[test]
    fn a_pattern_can_name_folders() {
        assert_eq!(
            fmt("YYYY/MM-MMMM/YYYY-MM-DD", LocalTime::ymd(2026, 3, 9)),
            "2026/03-March/2026-03-09"
        );
    }

    #[test]
    fn names_and_ordinals_are_moments_english() {
        // 2026-10-27 is a Tuesday.
        let t = LocalTime::ymd(2026, 10, 27);
        assert_eq!(fmt("dddd, MMMM Do YYYY", t), "Tuesday, October 27th 2026");
        assert_eq!(fmt("ddd D MMM YY", t), "Tue 27 Oct 26");
        assert_eq!(fmt("dd", t), "Tu");
        for (day, want) in [(1, "1st"), (2, "2nd"), (3, "3rd"), (4, "4th"), (11, "11th"), (12, "12th"), (13, "13th"), (21, "21st"), (22, "22nd"), (23, "23rd"), (31, "31st")] {
            assert_eq!(fmt("Do", LocalTime::ymd(2026, 1, day)), want);
        }
    }

    #[test]
    fn brackets_are_literal_text_and_unclosed_is_refused() {
        assert_eq!(fmt("[Daily] YYYY-MM-DD", LocalTime::ymd(2026, 10, 27)), "Daily 2026-10-27");
        assert_eq!(fmt("[W]W", LocalTime::ymd(2026, 10, 27)), "W44");
        assert_eq!(format("[Daily YYYY", &LocalTime::ymd(2026, 1, 1)), Err(MomentError::UnclosedBracket));
    }

    #[test]
    fn an_unknown_letter_is_refused_and_named_never_passed_through() {
        // `LL` is a localized format, `k` the 1–24 hour, `x` a timestamp, `ww` a locale week:
        // Moment formats all of them, and a pass-through here would name the wrong file.
        for (pattern, token) in [("LL", "LL"), ("kk:mm", "kk"), ("x", "x"), ("gggg-[W]ww", "gggg"), ("YYYY-ww", "ww"), ("T", "T")] {
            assert_eq!(
                format(pattern, &LocalTime::ymd(2026, 1, 1)),
                Err(MomentError::Unsupported { token: token.to_owned() }),
                "{pattern}"
            );
        }
        assert_eq!(validate(""), Err(MomentError::Empty));
    }

    #[test]
    fn only_names_ordinals_and_am_pm_depend_on_the_language() {
        for f in ["YYYY-MM-DD", "YYYY/MM/YYYY-MM-DD", "GGGG-[W]WW", "DD.MM.YYYY HH:mm"] {
            assert!(!locale_dependent(f), "{f}");
        }
        for f in ["dddd, MMMM Do YYYY", "YYYY-MM-DD ddd", "D MMM YYYY", "h:mm A"] {
            assert!(locale_dependent(f), "{f}");
        }
    }

    #[test]
    fn a_pattern_matches_what_the_format_writes_in_any_language_and_nothing_else() {
        let iso = pattern("YYYY-MM-DD").unwrap();
        assert!(iso.is_match("2026-10-27"));
        assert!(!iso.is_match("2026 plan"));
        assert!(!iso.is_match("2026-10-27 standup"));
        let german = pattern("dddd, D. MMMM YYYY").unwrap();
        assert!(german.is_match("Dienstag, 20. Oktober 2026"));
        assert!(german.is_match(&fmt("dddd, D. MMMM YYYY", LocalTime::ymd(2026, 10, 27))));
        assert!(!german.is_match("2026 plan"));
        let nested = pattern("YYYY/MM/[Day] Do").unwrap();
        assert!(nested.is_match("2026/10/Day 27th"));
        assert!(nested.is_match("2026/10/Day 27."));
    }

    #[test]
    fn iso_weeks_cross_year_boundaries_as_iso_8601_says() {
        // 2027-01-01 is a Friday, so it is week 53 of 2026.
        assert_eq!(LocalTime::ymd(2027, 1, 1).iso_week(), (2026, 53));
        // 2024-12-30 is a Monday in week 1 of 2025.
        assert_eq!(LocalTime::ymd(2024, 12, 30).iso_week(), (2025, 1));
        assert_eq!(LocalTime::ymd(2026, 10, 27).iso_week(), (2026, 44));
        assert_eq!(fmt("GGGG-[W]WW", LocalTime::ymd(2027, 1, 1)), "2026-W53");
    }

    #[test]
    fn time_tokens() {
        let t = LocalTime::ymd(2026, 10, 27).with_time(0, 5, 9);
        assert_eq!(fmt("HH:mm:ss", t), "00:05:09");
        assert_eq!(fmt("h:mm A", t), "12:05 AM");
        assert_eq!(fmt("hh:mm a", t.with_time(15, 30, 0)), "03:30 pm");
    }

    #[test]
    fn weekday_day_of_year_and_day_arithmetic() {
        assert_eq!(LocalTime::ymd(1970, 1, 1).weekday(), 4);
        assert_eq!(LocalTime::ymd(2026, 10, 27).weekday(), 2);
        assert_eq!(LocalTime::ymd(2024, 12, 31).day_of_year(), 366);
        assert_eq!(LocalTime::ymd(2026, 3, 1).plus_days(-1), LocalTime::ymd(2026, 2, 28));
        assert_eq!(LocalTime::ymd(2026, 12, 31).plus_days(1), LocalTime::ymd(2027, 1, 1));
        assert_eq!(LocalTime::from_unix_utc(1_793_059_200), LocalTime::ymd(2026, 10, 27));
    }
}
