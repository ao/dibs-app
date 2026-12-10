//! Dates: `days until christmas`, `friday in 2 weeks`, `today + 30 days`, `90 days from
//! 2026-11-01`, `3 days before easter`.
//!
//! The arithmetic calc refused for want of a clock (its module docs, "Date arithmetic"). The
//! clock is [`Env::now`], so every test says what day it is.
//!
//! ## Forms, each a whole-query match
//!
//! - **A count:** `[how many] days|weeks until|till|to|before <day>`, and `days since <day>`.
//! - **A weekday, weeks out:** `<weekday> in N weeks` — the `<weekday>` of the calendar week
//!   (Monday to Sunday) that is N weeks from this one. Asked on a Tuesday, `friday in 2 weeks`
//!   is the Friday after next-but-one's Tuesday, eleven days past this Friday; the row prints the
//!   date, because "in two weeks" is a phrase people disagree about.
//! - **A shift:** `<day> + N <unit>`, `<day> - N <unit>`, `N <unit> from|after|before <day>`.
//!
//! A `<day>` is `today`, `tomorrow`, `yesterday`, a weekday (the next one), a holiday (the next
//! one; the last one after `since`), or a date: `25 dec`, `dec 25th`, `25 december 2026`,
//! `2026-12-25`. A date on its own is not a question — `25 dec` is far more often a search for
//! the thing that happens then — and neither is a holiday on its own.
//!
//! ## Holidays
//!
//! Fixed dates, the Western Easter computus (Gauss / the anonymous Gregorian algorithm) and its
//! moveable feasts, and the nth-weekday ones. Thanksgiving and Mother's Day follow where the Mac
//! is. Lunar holidays — Diwali, Eid, Chinese New Year, Hanukkah — are absent rather than
//! approximated: each needs an astronomical or community calendar, and a date that is a day out
//! is a wrong answer, which is worse than the missing one.

use super::{Answer, AnswerKind, Env};
use jiff::civil::{Date, Weekday};
use jiff::Span;

/// How a holiday's date is found in a given year.
#[derive(Debug, Clone, Copy)]
enum Rule {
    Fixed(i8, i8),
    /// Days from Western Easter Sunday.
    Easter(i32),
    /// The nth weekday of a month, 1-based.
    Nth(i8, i8, Weekday),
    /// The last weekday of a month.
    Last(i8, Weekday),
}

/// `(names, how the row says it, the rule, the regions it applies in)`. Names are lowercase with
/// apostrophes removed (`new years eve`); an empty region list is the default for its names.
type Holiday = (&'static [&'static str], &'static str, Rule, &'static [&'static str]);

static HOLIDAYS: &[Holiday] = &[
    (&["christmas", "christmas day", "xmas"], "Christmas", Rule::Fixed(12, 25), &[]),
    (&["christmas eve", "xmas eve"], "Christmas Eve", Rule::Fixed(12, 24), &[]),
    (&["boxing day"], "Boxing Day", Rule::Fixed(12, 26), &[]),
    (&["new year", "new years", "new years day", "new year day"], "New Year's Day", Rule::Fixed(1, 1), &[]),
    (&["new years eve", "new year eve", "nye"], "New Year's Eve", Rule::Fixed(12, 31), &[]),
    (&["halloween"], "Halloween", Rule::Fixed(10, 31), &[]),
    (&["valentines", "valentines day", "valentine day"], "Valentine's Day", Rule::Fixed(2, 14), &[]),
    (&["st patricks day", "st. patricks day", "saint patricks day", "st paddys day"], "St Patrick's Day", Rule::Fixed(3, 17), &[]),
    (&["easter", "easter sunday"], "Easter", Rule::Easter(0), &[]),
    (&["good friday"], "Good Friday", Rule::Easter(-2), &[]),
    (&["easter monday"], "Easter Monday", Rule::Easter(1), &[]),
    (&["palm sunday"], "Palm Sunday", Rule::Easter(-7), &[]),
    (&["ash wednesday"], "Ash Wednesday", Rule::Easter(-46), &[]),
    (&["pentecost", "whitsun"], "Pentecost", Rule::Easter(49), &[]),
    (&["thanksgiving"], "Thanksgiving (Canada)", Rule::Nth(10, 2, Weekday::Monday), &["CA"]),
    (&["thanksgiving"], "Thanksgiving", Rule::Nth(11, 4, Weekday::Thursday), &[]),
    (&["mothers day"], "Mothering Sunday", Rule::Easter(-21), &["GB", "IE"]),
    (
        &["mothers day"],
        "Mother's Day (21 March)",
        Rule::Fixed(3, 21),
        &["AE", "SA", "EG", "JO", "LB", "SY", "IQ", "KW", "QA", "BH", "OM", "YE", "PS", "SD"],
    ),
    (&["mothers day"], "Mother's Day (10 May)", Rule::Fixed(5, 10), &["MX"]),
    (&["mothers day"], "Mother's Day", Rule::Nth(5, 2, Weekday::Sunday), &[]),
    (&["fathers day"], "Father's Day", Rule::Nth(6, 3, Weekday::Sunday), &[]),
    (&["independence day", "july 4th", "4th of july", "fourth of july"], "Independence Day", Rule::Fixed(7, 4), &[]),
    // Labour Day is 1 May in most of the world; the US and Canada keep the first Monday of
    // September, the UK an early-May bank holiday, New Zealand the fourth Monday of October.
    (&["labor day", "labour day"], "Labor Day", Rule::Nth(9, 1, Weekday::Monday), &["US", "CA"]),
    (&["labor day", "labour day"], "Early May bank holiday", Rule::Nth(5, 1, Weekday::Monday), &["GB"]),
    (&["labor day", "labour day"], "Labour Day (New Zealand)", Rule::Nth(10, 4, Weekday::Monday), &["NZ"]),
    (&["labor day", "labour day"], "Labour Day (1 May)", Rule::Fixed(5, 1), &[]),
    (&["memorial day"], "Memorial Day", Rule::Last(5, Weekday::Monday), &[]),
    (&["canada day"], "Canada Day", Rule::Fixed(7, 1), &[]),
    (&["bastille day"], "Bastille Day", Rule::Fixed(7, 14), &[]),
    (&["bonfire night", "guy fawkes night", "guy fawkes"], "Bonfire Night", Rule::Fixed(11, 5), &[]),
    (&["remembrance day", "veterans day", "armistice day"], "Remembrance Day", Rule::Fixed(11, 11), &[]),
];

const WEEKDAYS: &[(&str, Weekday)] = &[
    ("monday", Weekday::Monday),
    ("tuesday", Weekday::Tuesday),
    ("wednesday", Weekday::Wednesday),
    ("thursday", Weekday::Thursday),
    ("friday", Weekday::Friday),
    ("saturday", Weekday::Saturday),
    ("sunday", Weekday::Sunday),
    ("mon", Weekday::Monday),
    ("tue", Weekday::Tuesday),
    ("tues", Weekday::Tuesday),
    ("wed", Weekday::Wednesday),
    ("thu", Weekday::Thursday),
    ("thur", Weekday::Thursday),
    ("thurs", Weekday::Thursday),
    ("fri", Weekday::Friday),
    ("sat", Weekday::Saturday),
    ("sun", Weekday::Sunday),
];

const MONTHS: &[(&str, i8)] = &[
    ("january", 1),
    ("february", 2),
    ("march", 3),
    ("april", 4),
    ("may", 5),
    ("june", 6),
    ("july", 7),
    ("august", 8),
    ("september", 9),
    ("october", 10),
    ("november", 11),
    ("december", 12),
    ("jan", 1),
    ("feb", 2),
    ("mar", 3),
    ("apr", 4),
    ("jun", 6),
    ("jul", 7),
    ("aug", 8),
    ("sep", 9),
    ("sept", 9),
    ("oct", 10),
    ("nov", 11),
    ("dec", 12),
];

/// Which way a day with no year is found: the next one, or the last one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Toward {
    Future,
    Past,
}

/// A day the grammar understood, and what to call it.
struct Day {
    date: Date,
    /// `Christmas`, `Friday`, `today`, or empty for a date that names itself.
    name: String,
}

/// The answer, or `None`.
pub fn answer(query: &str, env: &Env) -> Option<Answer> {
    let q = super::normalise(query).replace(['\'', '’'], "");
    if q.len() > super::MAX_QUERY_BYTES {
        return None;
    }
    count(&q, env).or_else(|| weekday_in_weeks(&q, env)).or_else(|| shift(&q, env))
}

/// `days until christmas`, `how many weeks till easter`, `days since 2026-01-01`.
fn count(q: &str, env: &Env) -> Option<Answer> {
    let q = q.strip_prefix("how many ").unwrap_or(q);
    let (unit, rest) = q
        .strip_prefix("days ")
        .map(|rest| ("days", rest))
        .or_else(|| q.strip_prefix("weeks ").map(|rest| ("weeks", rest)))?;
    let (toward, target) = ["until ", "till ", "til ", "to ", "before "]
        .iter()
        .find_map(|word| rest.strip_prefix(word).map(|t| (Toward::Future, t)))
        .or_else(|| rest.strip_prefix("since ").map(|t| (Toward::Past, t)))?;
    let today = env.now.date();
    let day = day(target, env, toward)?;
    let days = today.until(day.date).ok()?.get_days();
    let span = days.unsigned_abs();
    let (text, paste) = match (unit, days) {
        (_, 0) => ("Today".to_owned(), "0".to_owned()),
        ("weeks", _) => {
            let weeks = weeks_and_days(span);
            (if days < 0 { format!("{weeks} ago") } else { weeks.clone() }, weeks)
        }
        (_, _) => {
            let n = plural(span, "day");
            let text = match (toward, days < 0) {
                (Toward::Future, true) => format!("{n} ago"),
                (Toward::Past, false) => format!("in {n}"),
                _ => n,
            };
            (text, span.to_string())
        }
    };
    let word = if toward == Toward::Past { "since" } else { "until" };
    let label = if day.name.is_empty() { long_date(day.date, env) } else { day.name.clone() };
    let mut subtitle = vec![long_date(day.date, env)];
    if !day.name.is_empty() {
        subtitle.insert(0, day.name.clone());
    }
    if unit == "days" && span >= 14 {
        subtitle.push(weeks_and_days(span));
    }
    Some(Answer::ready(
        AnswerKind::Date,
        format!("{} {word} {label}", if unit == "days" { "Days" } else { "Weeks" }),
        text,
        paste,
        subtitle.join(" · "),
    ))
}

/// `friday in 2 weeks`: that weekday in the calendar week N weeks from this one.
fn weekday_in_weeks(q: &str, env: &Env) -> Option<Answer> {
    let (weekday_word, rest) = q.split_once(" in ")?;
    let weekday = WEEKDAYS.iter().find(|(name, _)| *name == weekday_word)?.1;
    let weeks: i32 = number(rest.strip_suffix(" weeks").or_else(|| rest.strip_suffix(" week"))?)?;
    let today = env.now.date();
    let later = today.checked_add(Span::new().weeks(weeks)).ok()?;
    let monday = later
        .checked_sub(Span::new().days(i32::from(later.weekday().to_monday_zero_offset())))
        .ok()?;
    let date = monday
        .checked_add(Span::new().days(i32::from(weekday.to_monday_zero_offset())))
        .ok()?;
    let away = today.until(date).ok()?.get_days();
    let text = long_date(date, env);
    Some(Answer::ready(
        AnswerKind::Date,
        format!("{} in {}", title(weekday_word), plural(weeks.unsigned_abs(), "week")),
        text.clone(),
        text,
        format!("{date} · in {}", plural(away.unsigned_abs(), "day")),
    ))
}

/// `today + 30 days`, `2026-11-01 - 2 weeks`, `90 days from today`, `3 days before christmas`.
fn shift(q: &str, env: &Env) -> Option<Answer> {
    let (base, sign, amount) = if let Some((amount, base, sign)) = [(" from ", 1), (" after ", 1), (" before ", -1)]
        .iter()
        .find_map(|(word, sign)| q.split_once(word).map(|(a, b)| (a, b, *sign)))
    {
        (base, sign, amount)
    } else {
        let (base, sign, amount) = [(" + ", 1), (" plus ", 1), (" - ", -1), (" − ", -1), (" minus ", -1)]
            .iter()
            .find_map(|(op, sign)| q.split_once(op).map(|(a, b)| (a, *sign, b)))?;
        (base, sign, amount)
    };
    let (n, unit) = amount.split_once(' ')?;
    let n: i32 = number(n)?;
    let span = match unit {
        "day" | "days" => Span::new().days(n),
        "week" | "weeks" => Span::new().weeks(n),
        "fortnight" | "fortnights" => Span::new().weeks(n.checked_mul(2)?),
        "month" | "months" => Span::new().months(n),
        "year" | "years" => Span::new().years(n),
        _ => return None,
    };
    let base_word = base.trim();
    let start = match base_word {
        "now" => Day { date: env.now.date(), name: "today".to_owned() },
        _ => day(base_word, env, Toward::Future)?,
    };
    let date = if sign > 0 { start.date.checked_add(span) } else { start.date.checked_sub(span) }.ok()?;
    let text = long_date(date, env);
    let from = if start.name.is_empty() { long_date(start.date, env) } else { start.name.clone() };
    let mut subtitle = Vec::new();
    // Jan 31 + 1 month has no Feb 31: say where it landed rather than let it look like a slip —
    // first, where truncation cannot take it.
    if matches!(unit, "month" | "months" | "year" | "years") && date.day() != start.date.day() {
        subtitle.push(format!("{} has no day {}, so the last day", super::time::month_short(date.month()), start.date.day()));
    }
    subtitle.push(date.to_string());
    subtitle.push(format!("{} {} {from}", plural(n.unsigned_abs(), unit_singular(unit)), if sign > 0 { "after" } else { "before" }));
    Some(Answer::ready(
        AnswerKind::Date,
        format!("{} {} {} {}", title(&from), if sign > 0 { "+" } else { "−" }, n, unit),
        text.clone(),
        text,
        subtitle.join(" · "),
    ))
}

/// What `text` names as a day.
fn day(text: &str, env: &Env, toward: Toward) -> Option<Day> {
    let today = env.now.date();
    let named = |date: Date, name: &str| Some(Day { date, name: name.to_owned() });
    match text {
        "today" => return named(today, "today"),
        "tomorrow" => return named(today.tomorrow().ok()?, "tomorrow"),
        "yesterday" => return named(today.yesterday().ok()?, "yesterday"),
        _ => {}
    }
    let weekday_word = text.strip_prefix("next ").unwrap_or(text);
    if let Some(&(name, weekday)) = WEEKDAYS.iter().find(|(name, _)| *name == weekday_word) {
        let date = match toward {
            Toward::Future => today.nth_weekday(1, weekday).ok()?,
            Toward::Past => today.nth_weekday(-1, weekday).ok()?,
        };
        return named(date, &title(full_weekday(name)));
    }
    if let Some((name, rule)) = holiday(text, env) {
        let year = today.year();
        let this_year = on(rule, year)?;
        let date = match toward {
            Toward::Future if this_year < today => on(rule, year.checked_add(1)?)?,
            Toward::Past if this_year > today => on(rule, year.checked_sub(1)?)?,
            _ => this_year,
        };
        return named(date, name);
    }
    let (month, day_of_month, year) = absolute(text)?;
    let date = match year {
        Some(year) => Date::new(year, month, day_of_month).ok()?,
        // The next (or last) year that has the day — eight covers 29 February.
        None => (0..=8).find_map(|k: i16| {
            let year = match toward {
                Toward::Future => today.year().checked_add(k)?,
                Toward::Past => today.year().checked_sub(k)?,
            };
            Date::new(year, month, day_of_month).ok().filter(|date| match toward {
                Toward::Future => *date >= today,
                Toward::Past => *date <= today,
            })
        })?,
    };
    Some(Day { date, name: String::new() })
}

/// The holiday `text` names, read for where the Mac is.
fn holiday(text: &str, env: &Env) -> Option<(&'static str, Rule)> {
    let rows: Vec<&Holiday> = HOLIDAYS.iter().filter(|row| row.0.contains(&text)).collect();
    let row = rows
        .iter()
        .find(|row| env.region().is_some_and(|r| row.3.contains(&r)))
        .or_else(|| rows.iter().find(|row| row.3.is_empty()))?;
    Some((row.1, row.2))
}

/// When `rule` falls in `year`.
fn on(rule: Rule, year: i16) -> Option<Date> {
    match rule {
        Rule::Fixed(month, day) => Date::new(year, month, day).ok(),
        Rule::Easter(offset) => easter(year)?.checked_add(Span::new().days(offset)).ok(),
        Rule::Nth(month, nth, weekday) => Date::new(year, month, 1).ok()?.nth_weekday_of_month(nth, weekday).ok(),
        Rule::Last(month, weekday) => Date::new(year, month, 1).ok()?.nth_weekday_of_month(-1, weekday).ok(),
    }
}

/// Western Easter Sunday: the anonymous Gregorian algorithm (Meeus, *Astronomical Algorithms*).
pub(crate) fn easter(year: i16) -> Option<Date> {
    let y = i32::from(year);
    let (a, b, c) = (y % 19, y / 100, y % 100);
    let (d, e) = (b / 4, b % 4);
    let f = (b + 8) / 25;
    let g = (b - f + 1) / 3;
    let h = (19 * a + b - d - g + 15) % 30;
    let (i, k) = (c / 4, c % 4);
    let l = (32 + 2 * e + 2 * i - h - k) % 7;
    let m = (a + 11 * h + 22 * l) / 451;
    let month = (h + l - 7 * m + 114) / 31;
    let day = (h + l - 7 * m + 114) % 31 + 1;
    Date::new(year, i8::try_from(month).ok()?, i8::try_from(day).ok()?).ok()
}

/// `25 dec`, `25th december 2026`, `dec 25`, `december 25th, 2026`, `2026-12-25`, as
/// `(month, day, year)`. Without a year the caller picks the next or the last one that has the
/// day, so it is not checked here beyond the month's longest.
fn absolute(text: &str) -> Option<(i8, i8, Option<i16>)> {
    let dashed: Vec<&str> = text.split('-').collect();
    if let [y, m, d] = dashed[..] {
        if y.len() != 4 || m.len() != 2 || d.len() != 2 {
            return None;
        }
        let date = Date::new(y.parse().ok()?, m.parse().ok()?, d.parse().ok()?).ok()?;
        return Some((date.month(), date.day(), Some(date.year())));
    }
    let words: Vec<&str> = text.split([' ', ',']).filter(|w| !w.is_empty()).collect();
    let (month, day, year) = match words[..] {
        [a, b] => {
            let (month, day) = month_and_day(a, b)?;
            (month, day, None)
        }
        [a, b, year] => {
            let (month, day) = month_and_day(a, b)?;
            if year.len() != 4 || !year.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            (month, day, Some(year.parse().ok()?))
        }
        _ => return None,
    };
    // Checked against a leap year, so `29 feb` exists and `31 feb` does not.
    Date::new(2000, month, day).ok()?;
    Some((month, day, year))
}

/// `25 dec` or `dec 25`.
fn month_and_day(a: &str, b: &str) -> Option<(i8, i8)> {
    match (ordinal(a), month(b), month(a), ordinal(b)) {
        (Some(day), Some(month), _, _) | (_, _, Some(month), Some(day)) => Some((month, day)),
        _ => None,
    }
}

/// `25`, `25th`, `1st`, `2nd`, `3rd`.
fn ordinal(word: &str) -> Option<i8> {
    let digits = ["st", "nd", "rd", "th"].iter().find_map(|s| word.strip_suffix(s)).unwrap_or(word);
    if digits.is_empty() || digits.len() > 2 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok().filter(|d| (1..=31).contains(d))
}

fn month(word: &str) -> Option<i8> {
    MONTHS.iter().find(|(name, _)| *name == word).map(|&(_, m)| m)
}

/// A count of 1 to 9999 written in digits. Word numbers are not read: `friday in two weeks` is
/// one keystroke from `friday in 2 weeks`, and `one` is a word too common to give a meaning to.
fn number(text: &str) -> Option<i32> {
    if text.is_empty() || text.len() > 4 || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok().filter(|n| *n > 0)
}

/// `Thu, Nov 26, 2026` for a US locale, `Thu 26 Nov 2026` otherwise.
fn long_date(date: Date, env: &Env) -> String {
    use super::time::{month_short, weekday_short};
    let (weekday, month) = (weekday_short(date.weekday()), month_short(date.month()));
    if env.locale.as_deref() == Some("US") {
        format!("{weekday}, {month} {}, {}", date.day(), date.year())
    } else {
        format!("{weekday} {} {month} {}", date.day(), date.year())
    }
}

fn weeks_and_days(days: u32) -> String {
    match (days / 7, days % 7) {
        (0, d) => plural(d, "day"),
        (w, 0) => plural(w, "week"),
        (w, d) => format!("{}, {}", plural(w, "week"), plural(d, "day")),
    }
}

fn plural(n: u32, unit: &str) -> String {
    if n == 1 {
        format!("1 {unit}")
    } else {
        format!("{n} {unit}s")
    }
}

fn unit_singular(unit: &str) -> &str {
    unit.strip_suffix('s').unwrap_or(unit)
}

fn full_weekday(name: &str) -> &'static str {
    WEEKDAYS
        .iter()
        .find(|(n, _)| *n == name)
        .and_then(|&(_, day)| WEEKDAYS.iter().find(|&&(_, d)| d == day))
        .map_or("", |(n, _)| n)
}

fn title(word: &str) -> String {
    let mut chars = word.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::answers::tests::{env, env_at};

    /// `(query, the row's answer)`, on Tuesday 27 October 2026 with an `en-US` locale.
    pub(crate) static ALWAYS: &[(&str, &str)] = &[
        ("days until christmas", "59 days"),
        ("Days until Christmas", "59 days"),
        ("how many days until christmas?", "59 days"),
        ("days till xmas", "59 days"),
        ("days to christmas", "59 days"),
        ("days until christmas eve", "58 days"),
        ("days until new year", "66 days"),
        ("days until new year's eve", "65 days"),
        ("days until halloween", "4 days"),
        ("days until easter", "152 days"),
        ("days until good friday", "150 days"),
        ("days until thanksgiving", "30 days"),
        ("days until friday", "3 days"),
        ("days until tuesday", "7 days"),
        ("days until dec 25", "59 days"),
        ("days until 25 december", "59 days"),
        ("days until december 25th", "59 days"),
        ("days until 2026-12-25", "59 days"),
        ("days until 1 jan 2027", "66 days"),
        ("days until today", "Today"),
        ("days since 2026-01-01", "299 days"),
        ("days since christmas", "306 days"),
        ("weeks until christmas", "8 weeks, 3 days"),
        ("friday in 2 weeks", "Fri, Nov 13, 2026"),
        ("monday in 1 week", "Mon, Nov 2, 2026"),
        ("today + 30 days", "Thu, Nov 26, 2026"),
        ("today plus 2 weeks", "Tue, Nov 10, 2026"),
        ("tomorrow + 1 week", "Wed, Nov 4, 2026"),
        ("today - 3 days", "Sat, Oct 24, 2026"),
        ("today + 3 months", "Wed, Jan 27, 2027"),
        ("today + 1 year", "Wed, Oct 27, 2027"),
        ("now + 1 fortnight", "Tue, Nov 10, 2026"),
        ("30 days from today", "Thu, Nov 26, 2026"),
        ("90 days from 2026-11-01", "Sat, Jan 30, 2027"),
        ("2 weeks from friday", "Fri, Nov 13, 2026"),
        ("3 days before christmas", "Tue, Dec 22, 2026"),
        ("2 weeks after easter", "Sun, Apr 11, 2027"),
        ("5 years from now", "Mon, Oct 27, 2031"),
        ("days until feb 29", "490 days"),
    ];

    static NEVER: &[&str] = &[
        "days until",
        "days until the meeting",
        "days until my birthday",
        "days until diwali",
        "days until eid",
        "days until 31 feb",
        "days until dec 32",
        "days until 2026-13-01",
        "days until 2026-1-1",
        "days since",
        "days since the last incident",
        "weeks until",
        "how many days",
        "christmas",
        "christmas list",
        "christmas party 2026",
        "days of our lives",
        "500 days of summer",
        "28 days later",
        "today",
        "tomorrow",
        "todays date",
        "friday",
        "next friday",
        "friday in",
        "friday in 2",
        "friday in two weeks",
        "friday in 0 weeks",
        "meeting friday in 2 weeks",
        "lunch on friday in 2 weeks with sam",
        "today + 30",
        "today + days",
        "today plus",
        "today + 30 days later",
        "today + 99999 years",
        "today + 9999 years",
        "30 days",
        "30 days from",
        "30 days from now on",
        "2 weeks notice",
        "90 day plan",
        "3 days before",
        "2026-12-25",
        "dec 25",
        "25 dec 2026",
        "easter eggs",
        "new year resolutions",
        "black friday deals",
        "days until black friday",
        "10 days from the meeting",
    ];

    #[test]
    fn every_string_in_the_positive_corpus_answers_exactly() {
        let env = env();
        for (query, expected) in ALWAYS {
            let answer = answer(query, &env).unwrap_or_else(|| panic!("{query:?} produced no row"));
            assert_eq!(&answer.text, expected, "{query:?} ({})", answer.subtitle);
        }
    }

    #[test]
    fn no_string_in_the_negative_corpus_answers() {
        let env = env();
        for query in NEVER {
            assert_eq!(answer(query, &env), None, "{query:?} was answered");
        }
    }

    #[test]
    fn the_demo_query_names_the_day_it_counted_to() {
        let answer = answer("days until christmas", &env()).unwrap();
        assert_eq!(answer.value_to_paste, "59");
        assert_eq!(answer.expression, "Days until Christmas");
        assert_eq!(answer.subtitle, "Christmas · Fri, Dec 25, 2026 · 8 weeks, 3 days");
    }

    #[test]
    fn a_holiday_that_has_passed_this_year_is_next_year_s_and_today_s_is_today() {
        let boxing = env_at("2026-12-26T09:00:00[Asia/Dubai]");
        assert_eq!(answer("days until christmas", &boxing).unwrap().text, "364 days");
        let christmas = env_at("2026-12-25T09:00:00[Asia/Dubai]");
        assert_eq!(answer("days until christmas", &christmas).unwrap().text, "Today");
    }

    #[test]
    fn easter_follows_the_computus() {
        // Published dates of Western Easter, including both ends of its range (22 March and
        // 25 April) and the century rules (1900, 2000).
        for (year, month, day) in [
            (1818, 3, 22),
            (1900, 4, 15),
            (1943, 4, 25),
            (2000, 4, 23),
            (2019, 4, 21),
            (2024, 3, 31),
            (2025, 4, 20),
            (2026, 4, 5),
            (2027, 3, 28),
            (2038, 4, 25),
        ] {
            assert_eq!(easter(year), Date::new(year, month, day).ok(), "{year}");
        }
    }

    #[test]
    fn thanksgiving_and_mothers_day_follow_where_the_mac_is() {
        let toronto = env_at("2026-09-01T09:00:00[America/Toronto]");
        let answer = answer("days until thanksgiving", &toronto).unwrap();
        assert!(answer.subtitle.contains("Oct 12, 2026") || answer.subtitle.contains("12 Oct 2026"), "{}", answer.subtitle);
        let london = env_at("2026-01-10T09:00:00[Europe/London]");
        let mothering = super::answer("days until mothers day", &london).unwrap();
        assert!(mothering.subtitle.starts_with("Mothering Sunday"), "{}", mothering.subtitle);
    }

    #[test]
    fn labour_day_and_mothers_day_are_the_ones_where_the_mac_is() {
        // Labour Day is 1 May in most of the world and the first Monday of September in the US
        // and Canada; Mother's Day is 21 March across the Arab world (the re-check, 2026-10-27).
        let dubai = env();
        let may = answer("days until labour day", &dubai).unwrap();
        assert_eq!(may.text, "186 days");
        assert!(may.subtitle.contains("May 1, 2027"), "{}", may.subtitle);
        let us = env_at("2026-10-27T10:00:00[America/New_York]");
        let september = answer("days until labor day", &us).unwrap();
        assert!(september.subtitle.contains("Sep 6, 2027"), "{}", september.subtitle);
        let uk = env_at("2026-10-27T10:00:00[Europe/London]");
        assert!(answer("days until labour day", &uk).unwrap().subtitle.starts_with("Early May bank holiday"));
        let mothers = answer("days until mothers day", &dubai).unwrap();
        assert_eq!(mothers.text, "145 days");
        assert!(mothers.subtitle.contains("Mar 21, 2027"), "{}", mothers.subtitle);
        assert!(answer("days until mothers day", &us).unwrap().subtitle.contains("May 9, 2027"));
    }

    #[test]
    fn a_month_that_has_no_such_day_says_where_it_landed() {
        let jan31 = env_at("2027-01-31T09:00:00[Asia/Dubai]");
        let answer = answer("today + 1 month", &jan31).unwrap();
        assert_eq!(answer.text, "Sun, Feb 28, 2027");
        assert!(answer.subtitle.starts_with("Feb has no day 31"), "{}", answer.subtitle);
    }

    #[test]
    fn a_locale_outside_the_us_writes_the_day_first() {
        let mut uk = env();
        uk.locale = Some("GB".to_owned());
        assert_eq!(answer("today + 30 days", &uk).unwrap().text, "Thu 26 Nov 2026");
    }

    #[test]
    fn the_corpora_are_large_enough_and_disjoint() {
        assert!(ALWAYS.len() >= 35 && NEVER.len() >= 45, "{} / {}", ALWAYS.len(), NEVER.len());
        for (query, _) in ALWAYS {
            assert!(!NEVER.contains(query), "{query:?} is in both");
        }
    }
}
