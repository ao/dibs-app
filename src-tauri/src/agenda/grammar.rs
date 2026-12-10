//! What the field means when it asks the calendar something, or asks for a reminder.
//!
//! `next meeting`, `agenda`, `today's agenda`, `tomorrow`, `remind me at 5 to call Sam`,
//! `remind me in 20 minutes to stretch`. A grammar in the shape `actions/calc.rs` set and
//! `answers/` follows: whole-query patterns, `None` by default, and corpora of what must and must
//! never match ([`tests::ALWAYS`], [`tests::NEVER`]).
//!
//! ## A row that steals a search is worse than no row
//!
//! The rule calc's module docs give, with more at stake here: ↵ on this row *writes to the user's
//! Reminders*. So every phrase is matched whole, the verbs are fixed (`remind me`, not
//! `reminder` or `please remind me`), and the near misses stay searches — `meeting notes`,
//! `calendar app`, `agenda for the offsite`, `remind me` on its own, `remind me at 5` with
//! nothing to be reminded of, `tomorrow never dies`.
//!
//! ## Times, read the way the row shows them
//!
//! The clock is [`Env::now`] — the Mac's own zone — so every test says what time it is, and the
//! row always prints the moment it resolved to, so a reading the user did not mean is seen before
//! ↵ rather than after.
//!
//! - `in 20 minutes`, `in 2 hours`, `in an hour`, `in half an hour`, `in 20m` — from now, up to a
//!   week.
//! - `at 5:30pm`, `at 17:30`, `at noon`, `at midnight`. **A bare hour** (`at 8`) on a 12-hour
//!   clock is **the next time the clock reads it**, morning or evening: at 19:00, `at 8` is in an
//!   hour, not 8 AM tomorrow (bug hunt 030, mini #11) — and at 10:00, `at 9` is tonight. On a
//!   24-hour clock it is the hour as written, and with no day the next time that comes: `at 8`
//!   after eight is tomorrow's 08:00.
//! - `today` / `tomorrow`, with or without `at …`. With no time it is a reminder for the day, not
//!   for a moment in it. `today at 9am` when nine has passed is not a reminder — no row — rather
//!   than one that fires the moment it is made; `today at 9` then is tonight's, as above, and
//!   `today at midnight` is the midnight that ends today. `tomorrow at 5`, on a 12-hour clock with
//!   no half said, is the daytime reading — 7 to 11 in the morning, 12 to 6 in the afternoon —
//!   because a day named ahead is not "the next time the clock reads it".
//!
//! The title keeps the user's own case and spacing between words: `call Sam`, not `call sam`.

use jiff::civil::{Date, Time};
use jiff::{Span, Zoned};

use crate::answers::Env;

/// Queries longer than this are not questions — calc's bound, for calc's reason.
pub const MAX_QUERY_BYTES: usize = crate::actions::calc::MAX_QUERY_BYTES;

/// The longest reminder title, in characters.
pub const MAX_TITLE_CHARS: usize = 200;

/// How far ahead `in …` may reach.
pub const MAX_AHEAD_MINUTES: i64 = 7 * 24 * 60;

/// Which day an agenda is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Day {
    Today,
    Tomorrow,
}

/// When a reminder is due.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Due {
    /// At a moment, in the Mac's zone.
    At(Zoned),
    /// On a day, with no time — Reminders' all-day reminder.
    On(Date),
}

/// What the query asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Intent {
    /// The next thing in the calendar from now.
    NextEvent,
    /// One day's events.
    Agenda { day: Day, date: Date },
    /// A new reminder.
    Remind { title: String, due: Option<Due> },
}

impl Intent {
    /// Whether ↵ on it writes something. Only a reminder does.
    pub fn writes(&self) -> bool {
        matches!(self, Intent::Remind { .. })
    }
}

/// Read `query`, or `None` to leave the field alone.
pub fn parse(query: &str, env: &Env) -> Option<Intent> {
    if query.trim().len() > MAX_QUERY_BYTES {
        return None;
    }
    // Words as typed (the title keeps them) and as compared (lowered, curly apostrophes plain and
    // then gone, so `today’s`, `today's` and `todays` are one word).
    let typed: Vec<&str> = query.split_whitespace().collect();
    let mut words: Vec<String> = typed.iter().map(|w| w.to_lowercase().replace(['’', '\''], "")).collect();
    // A question mark or full stop at the very end is punctuation, not part of the last word.
    if let Some(last) = words.last_mut() {
        let trimmed = last.trim_end_matches(['?', '.', '!']).to_owned();
        if trimmed.is_empty() {
            words.pop();
        } else {
            *last = trimmed;
        }
    }
    let phrase = words.join(" ");
    if NEXT.contains(&phrase.as_str()) {
        return Some(Intent::NextEvent);
    }
    if TODAY.contains(&phrase.as_str()) {
        return Some(Intent::Agenda { day: Day::Today, date: env.now.date() });
    }
    if TOMORROW.contains(&phrase.as_str()) {
        return Some(Intent::Agenda { day: Day::Tomorrow, date: env.now.date().tomorrow().ok()? });
    }
    reminder(&typed, &words, env)
}

/// "next meeting", whole.
const NEXT: &[&str] = &[
    "next meeting",
    "my next meeting",
    "next event",
    "my next event",
    "next appointment",
    "my next appointment",
    "when is my next meeting",
    "whens my next meeting",
    "whats my next meeting",
    "what is my next meeting",
];

/// Today's agenda, whole.
const TODAY: &[&str] = &[
    "agenda",
    "my agenda",
    "todays agenda",
    "today agenda",
    "agenda today",
    "agenda for today",
    "my agenda today",
    "my agenda for today",
    "whats on today",
    "what is on today",
    "todays schedule",
    "my schedule today",
];

/// Tomorrow's agenda, whole — and `tomorrow` on its own, which a launcher sees rarely enough as a
/// search and which the plan names as the question.
const TOMORROW: &[&str] = &[
    "tomorrow",
    "tomorrows agenda",
    "agenda tomorrow",
    "agenda for tomorrow",
    "my agenda tomorrow",
    "my agenda for tomorrow",
    "whats on tomorrow",
    "what is on tomorrow",
    "tomorrows schedule",
    "my schedule tomorrow",
];

/// When a reminder is for, as written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum When {
    /// `in 20 minutes`.
    In(i64),
    /// `[today|tomorrow] [at 5pm]` — at least one of the two.
    At(Option<Day>, Option<Clock>),
}

/// A time of day as written: the hour as typed, and whether it said which half.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Clock {
    hour: i8,
    minute: i8,
    /// `Some(true)` for pm, `Some(false)` for am, `None` when it did not say.
    pm: Option<bool>,
}

/// `remind me …`: a time then `to` and the title, or `to` and the title then a time, or no time.
fn reminder(typed: &[&str], words: &[String], env: &Env) -> Option<Intent> {
    if words.len() < 4 || words[0] != "remind" || words[1] != "me" {
        return None;
    }
    let rest = &words[2..];
    let (when, title) = if rest[0] == "to" {
        // `to <title> [when]`: the longest time that ends the text is the time.
        let body = &rest[1..];
        let typed_body = &typed[3..];
        let split = (1..body.len()).find(|&at| when_exact(&body[at..]).is_some());
        match split {
            Some(at) => (when_exact(&body[at..]), &typed_body[..at]),
            None => (None, typed_body),
        }
    } else {
        // `<when> to <title>`.
        let to = rest.iter().position(|w| w == "to")?;
        let when = when_exact(&rest[..to])?;
        (Some(when), &typed[2 + to + 1..])
    };
    let title = title_of(title)?;
    let due = match when {
        None => None,
        Some(when) => Some(resolve(when, env)?),
    };
    Some(Intent::Remind { title, due })
}

/// The title as typed, words joined by one space — refused when it has nothing in it to read, or
/// is longer than [`MAX_TITLE_CHARS`].
fn title_of(words: &[&str]) -> Option<String> {
    let title = words.join(" ");
    let title = title.trim_end_matches(['.', '!']).trim();
    if !title.chars().any(char::is_alphanumeric) || title.chars().count() > MAX_TITLE_CHARS {
        return None;
    }
    Some(title.to_owned())
}

/// `words` as a whole time, or `None`.
fn when_exact(words: &[String]) -> Option<When> {
    let w: Vec<&str> = words.iter().map(String::as_str).collect();
    match w.as_slice() {
        ["in", rest @ ..] => duration(rest).map(When::In),
        [day] => Some(When::At(Some(day_word(day)?), None)),
        [day, "at", clock @ ..] => Some(When::At(Some(day_word(day)?), Some(clock_words(clock)?))),
        ["at", clock @ ..] => {
            // `at 5`, `at 5 pm`, and `at 9 tomorrow`.
            if let Some(clock) = clock_words(clock) {
                return Some(When::At(None, Some(clock)));
            }
            let (day, clock) = clock.split_last()?;
            Some(When::At(Some(day_word(day)?), Some(clock_words(clock)?)))
        }
        _ => None,
    }
}

fn day_word(word: &str) -> Option<Day> {
    match word {
        "today" => Some(Day::Today),
        "tomorrow" => Some(Day::Tomorrow),
        _ => None,
    }
}

/// `20 minutes`, `20 mins`, `20m`, `2 hours`, `an hour`, `half an hour` — in minutes, 1 to
/// [`MAX_AHEAD_MINUTES`].
fn duration(words: &[&str]) -> Option<i64> {
    let minutes = match words {
        ["an", "hour"] | ["a", "hour"] => 60,
        ["half", "an", "hour"] | ["a", "half", "hour"] => 30,
        [count, unit] => count_of(count)? * unit_minutes(unit)?,
        [joined] => {
            let digits = joined.find(|c: char| !c.is_ascii_digit())?;
            count_of(&joined[..digits])? * unit_minutes(&joined[digits..])?
        }
        _ => return None,
    };
    (1..=MAX_AHEAD_MINUTES).contains(&minutes).then_some(minutes)
}

/// A count of units: digits only, so `-5`, `twenty` and `1e3` are not counts.
fn count_of(text: &str) -> Option<i64> {
    if text.is_empty() || text.len() > 6 || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

fn unit_minutes(unit: &str) -> Option<i64> {
    match unit {
        "m" | "min" | "mins" | "minute" | "minutes" => Some(1),
        "h" | "hr" | "hrs" | "hour" | "hours" => Some(60),
        _ => None,
    }
}

/// `5`, `5pm`, `5 pm`, `5:30`, `5:30pm`, `17:30`, `noon`, `midnight`.
fn clock_words(words: &[&str]) -> Option<Clock> {
    let (text, half) = match words {
        [one] => (*one, None),
        [one, half] => (*one, Some(half_of(half)?)),
        _ => return None,
    };
    match (text, half) {
        ("noon", None) => return Some(Clock { hour: 12, minute: 0, pm: Some(true) }),
        ("midnight", None) => return Some(Clock { hour: 12, minute: 0, pm: Some(false) }),
        _ => {}
    }
    // A half written onto the number: `5pm`, `5:30am`, `5p.m.`.
    let (number, attached) = match text.find(|c: char| c.is_ascii_alphabetic()) {
        Some(at) => (&text[..at], Some(half_of(&text[at..])?)),
        None => (text, None),
    };
    if attached.is_some() && half.is_some() {
        return None;
    }
    let pm = attached.or(half);
    let (hour, minute) = match number.split_once(':') {
        Some((h, m)) if m.len() == 2 => (count_of(h)?, count_of(m)?),
        Some(_) => return None,
        None => (count_of(number)?, 0),
    };
    if minute > 59 {
        return None;
    }
    match pm {
        // With a half said, the hour is a 12-hour one.
        Some(_) if !(1..=12).contains(&hour) => None,
        None if hour > 23 => None,
        _ => Some(Clock { hour: hour as i8, minute: minute as i8, pm }),
    }
}

fn half_of(word: &str) -> Option<bool> {
    match word {
        "am" | "a.m." | "a.m" => Some(false),
        "pm" | "p.m." | "p.m" => Some(true),
        _ => None,
    }
}

/// The 24-hour hour a clock means, on this user's clock: with a half, as written; with none, on a
/// 24-hour clock as written, and on a 12-hour one the daytime reading (module docs) — the reading
/// for a named day ahead. With no day, or today, [`readings`] gives both halves instead.
fn hour_24(clock: Clock, twelve: bool) -> i8 {
    match (clock.pm, clock.hour) {
        (Some(false), 12) => 0,
        (Some(false), h) => h,
        (Some(true), 12) => 12,
        (Some(true), h) => h + 12,
        (None, h) if !twelve || h == 0 || h > 12 => h,
        (None, h) if (7..=11).contains(&h) => h,
        (None, 12) => 12,
        (None, h) => h + 12,
    }
}

/// Every 24-hour hour a clock can mean, on this user's clock: a bare 1–12 on a 12-hour clock is the
/// morning's and the evening's, and whichever comes next is meant; anything else, the one.
fn readings(clock: Clock, twelve: bool) -> Vec<i8> {
    match (clock.pm, clock.hour) {
        (None, h) if twelve && (1..=12).contains(&h) => vec![h % 12, h % 12 + 12],
        _ => vec![hour_24(clock, twelve)],
    }
}

/// When it is due, on the Mac's clock — or `None` when that moment has already passed today.
fn resolve(when: When, env: &Env) -> Option<Due> {
    let now = &env.now;
    match when {
        When::In(minutes) => now.checked_add(Span::new().minutes(minutes)).ok().map(Due::At),
        When::At(day, None) => {
            let date = match day? {
                Day::Today => now.date(),
                Day::Tomorrow => now.date().tomorrow().ok()?,
            };
            Some(Due::On(date))
        }
        When::At(day, Some(clock)) => {
            let twelve = env.hour12();
            let at = |date: Date, hour: i8| {
                let time = Time::new(hour, clock.minute, 0, 0).ok()?;
                date.to_datetime(time).to_zoned(now.time_zone().clone()).ok()
            };
            let today = now.date();
            let tomorrow = today.tomorrow().ok()?;
            // The first of `dates` × the clock's readings still ahead of now.
            let next = |dates: &[Date]| {
                dates
                    .iter()
                    .flat_map(|&date| readings(clock, twelve).into_iter().filter_map(move |hour| at(date, hour)))
                    .filter(|z| z > now)
                    .min()
            };
            match day {
                // Today at midnight is the midnight that ends today — the one that began it has
                // always passed.
                Some(Day::Today) if readings(clock, twelve) == [0] && clock.minute == 0 => at(tomorrow, 0).map(Due::At),
                Some(Day::Today) => next(&[today]).map(Due::At),
                Some(Day::Tomorrow) => at(tomorrow, hour_24(clock, twelve)).map(Due::At),
                // No day: the next time the clock reads it.
                None => next(&[today, tomorrow]).map(Due::At),
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::answers::tests::{env, env_at};
    use proptest::prelude::*;

    /// The intent in words, so a corpus entry reads as what the row would say.
    pub(crate) fn describe(intent: &Intent, env: &Env) -> String {
        let twelve = env.hour12();
        match intent {
            Intent::NextEvent => "next event".to_owned(),
            Intent::Agenda { day, date } => format!("agenda {:?} {}", day, crate::answers::time::date_text(*date)),
            Intent::Remind { title, due: None } => format!("remind “{title}”"),
            Intent::Remind { title, due: Some(Due::On(date)) } => {
                format!("remind “{title}” {}", crate::answers::time::date_text(*date))
            }
            Intent::Remind { title, due: Some(Due::At(at)) } => format!(
                "remind “{title}” {} {}",
                crate::answers::time::date_text(at.date()),
                crate::answers::time::clock_text(at, twelve)
            ),
        }
    }

    /// `(query, what it means)`, on Tuesday 27 October 2026 at 10:00 in Dubai, an `en-US` locale
    /// (a 12-hour clock).
    pub(crate) static ALWAYS: &[(&str, &str)] = &[
        // ── The next thing ──
        ("next meeting", "next event"),
        ("Next meeting", "next event"),
        ("next meeting?", "next event"),
        ("my next meeting", "next event"),
        ("next event", "next event"),
        ("next appointment", "next event"),
        ("when is my next meeting", "next event"),
        ("when's my next meeting?", "next event"),
        ("what's my next meeting", "next event"),
        // ── A day's agenda ──
        ("agenda", "agenda Today Tue 27 Oct"),
        ("Agenda", "agenda Today Tue 27 Oct"),
        ("my agenda", "agenda Today Tue 27 Oct"),
        ("today's agenda", "agenda Today Tue 27 Oct"),
        ("today’s agenda", "agenda Today Tue 27 Oct"),
        ("todays agenda", "agenda Today Tue 27 Oct"),
        ("agenda today", "agenda Today Tue 27 Oct"),
        ("agenda for today", "agenda Today Tue 27 Oct"),
        ("my agenda for today", "agenda Today Tue 27 Oct"),
        ("what's on today", "agenda Today Tue 27 Oct"),
        ("today's schedule", "agenda Today Tue 27 Oct"),
        ("tomorrow", "agenda Tomorrow Wed 28 Oct"),
        ("Tomorrow", "agenda Tomorrow Wed 28 Oct"),
        ("tomorrow's agenda", "agenda Tomorrow Wed 28 Oct"),
        ("agenda tomorrow", "agenda Tomorrow Wed 28 Oct"),
        ("agenda for tomorrow", "agenda Tomorrow Wed 28 Oct"),
        ("what's on tomorrow?", "agenda Tomorrow Wed 28 Oct"),
        ("tomorrow's schedule", "agenda Tomorrow Wed 28 Oct"),
        // ── Reminders, a time first ──
        ("remind me at 5 to call Sam", "remind “call Sam” Tue 27 Oct 5:00 PM"),
        ("Remind me at 5pm to call Sam", "remind “call Sam” Tue 27 Oct 5:00 PM"),
        ("remind me at 5 pm to call Sam", "remind “call Sam” Tue 27 Oct 5:00 PM"),
        ("remind me at 5:30 to call Sam", "remind “call Sam” Tue 27 Oct 5:30 PM"),
        ("remind me at 17:30 to call Sam", "remind “call Sam” Tue 27 Oct 5:30 PM"),
        // A bare hour is its next time on the clock: at 10:00, `9` is tonight's.
        ("remind me at 9 to call Sam", "remind “call Sam” Tue 27 Oct 9:00 PM"),
        ("remind me at 11am to call Sam", "remind “call Sam” Tue 27 Oct 11:00 AM"),
        ("remind me at 9am to call Sam", "remind “call Sam” Wed 28 Oct 9:00 AM"),
        ("remind me at noon to eat", "remind “eat” Tue 27 Oct 12:00 PM"),
        ("remind me at midnight to sleep", "remind “sleep” Wed 28 Oct 12:00 AM"),
        ("remind me in 20 minutes to stretch", "remind “stretch” Tue 27 Oct 10:20 AM"),
        ("remind me in 20 mins to stretch", "remind “stretch” Tue 27 Oct 10:20 AM"),
        ("remind me in 20m to stretch", "remind “stretch” Tue 27 Oct 10:20 AM"),
        ("remind me in 1 minute to breathe", "remind “breathe” Tue 27 Oct 10:01 AM"),
        ("remind me in 2 hours to leave", "remind “leave” Tue 27 Oct 12:00 PM"),
        ("remind me in an hour to leave", "remind “leave” Tue 27 Oct 11:00 AM"),
        ("remind me in half an hour to leave", "remind “leave” Tue 27 Oct 10:30 AM"),
        ("remind me in 16 hours to wake up", "remind “wake up” Wed 28 Oct 2:00 AM"),
        ("remind me tomorrow to call Sam", "remind “call Sam” Wed 28 Oct"),
        ("remind me today to call Sam", "remind “call Sam” Tue 27 Oct"),
        ("remind me tomorrow at 9 to call Sam", "remind “call Sam” Wed 28 Oct 9:00 AM"),
        ("remind me tomorrow at 5 to call Sam", "remind “call Sam” Wed 28 Oct 5:00 PM"),
        ("remind me today at 3pm to call Sam", "remind “call Sam” Tue 27 Oct 3:00 PM"),
        // At 10:00, nine this morning has passed, and tonight's is next.
        ("remind me today at 9 to call Sam", "remind “call Sam” Tue 27 Oct 9:00 PM"),
        ("remind me today at midnight to sleep", "remind “sleep” Wed 28 Oct 12:00 AM"),
        // ── Reminders, the title first ──
        ("remind me to call Sam", "remind “call Sam”"),
        ("remind me to call Sam at 5", "remind “call Sam” Tue 27 Oct 5:00 PM"),
        ("remind me to call Sam in 20 minutes", "remind “call Sam” Tue 27 Oct 10:20 AM"),
        ("remind me to call Sam tomorrow", "remind “call Sam” Wed 28 Oct"),
        ("remind me to call Sam tomorrow at 9", "remind “call Sam” Wed 28 Oct 9:00 AM"),
        ("remind me to call Sam at 9 tomorrow", "remind “call Sam” Wed 28 Oct 9:00 AM"),
        ("remind me to look at the report", "remind “look at the report”"),
        ("remind me to read chapter 5 at 5", "remind “read chapter 5” Tue 27 Oct 5:00 PM"),
        ("remind me to buy 2 tickets in 3 hours", "remind “buy 2 tickets” Tue 27 Oct 1:00 PM"),
        ("remind me to pick up the dry-cleaning (blue suit)", "remind “pick up the dry-cleaning (blue suit)”"),
        ("remind me to call   Sam  ", "remind “call Sam”"),
    ];

    pub(crate) static NEVER: &[&str] = &[
        // ── Named in the brief: they stay searches ──
        "meeting notes",
        "calendar app",
        "remind me",
        // ── Words that look like the grammar ──
        "meeting",
        "meetings",
        "next",
        "next week",
        "next meeting notes",
        "next meeting room",
        "notes from my next meeting",
        "calendar",
        "open calendar",
        "Calendar.app",
        "reminders",
        "remind",
        "remindme to call sam",
        "remind him to call sam",
        "please remind me to call sam",
        "reminder to call sam",
        "agenda item",
        "agenda items",
        "the agenda",
        "agenda.pdf",
        "agenda 2026",
        "meeting agenda",
        "team agenda",
        "agenda for the offsite",
        "agenda: q3 planning",
        "today",
        "todays date",
        "tomorrow never dies",
        "tomorrowland",
        "tomorrow at 5",
        "tomorrow morning",
        "next friday",
        "days until christmas",
        "what time is it",
        // ── A reminder with nothing to be reminded of, or no time that can be ──
        "remind me later",
        "remind me at",
        "remind me at 5",
        "remind me to",
        "remind me to   ",
        "remind me in 20 minutes",
        "remind me in",
        "remind me at 5 to",
        "remind me tomorrow",
        "remind me at 25 to call sam",
        "remind me at 5:75 to call sam",
        "remind me at 13pm to call sam",
        "remind me at 0am to call sam",
        "remind me in 0 minutes to call sam",
        "remind me in -5 minutes to call sam",
        "remind me in 99999 hours to call sam",
        "remind me in 200 hours to call sam",
        "remind me in twenty minutes to call sam",
        "remind me today at 9am to call sam",
        "remind me on friday to call sam",
        "remind me at 5 to ???",
        "remind me to ...",
    ];

    #[test]
    fn every_query_in_the_positive_corpus_means_exactly_what_it_says() {
        let env = env();
        for (query, expected) in ALWAYS {
            let intent = parse(query, &env).unwrap_or_else(|| panic!("{query:?} was not read"));
            assert_eq!(describe(&intent, &env), *expected, "{query:?}");
        }
    }

    #[test]
    fn no_query_in_the_negative_corpus_is_read() {
        let env = env();
        for query in NEVER {
            assert_eq!(parse(query, &env), None, "{query:?} was read as {:?}", parse(query, &env));
        }
    }

    #[test]
    fn the_corpora_are_large_enough_and_disjoint() {
        assert!(ALWAYS.len() >= 50 && NEVER.len() >= 50, "{} / {}", ALWAYS.len(), NEVER.len());
        for (query, _) in ALWAYS {
            assert!(!NEVER.contains(query), "{query:?} is in both");
        }
    }

    #[test]
    fn no_answer_grammar_already_claims_a_calendar_query() {
        // Two rows for one query would be two claims about what it means; the answer row is asked
        // first in the field, so a calendar phrase it answered would be shadowed.
        let env = env();
        for (query, _) in ALWAYS {
            assert!(crate::answers::route(query, &env).is_none(), "{query:?} is also an answer");
        }
    }

    #[test]
    fn a_bare_hour_follows_the_users_clock() {
        // 12-hour: the daytime reading. 24-hour: the hour as written.
        let mut twenty_four = env();
        twenty_four.hour12 = Some(false);
        let at_five = parse("remind me at 5 to call Sam", &twenty_four).unwrap();
        assert_eq!(describe(&at_five, &twenty_four), "remind “call Sam” Wed 28 Oct 05:00");
        let mut twelve = env();
        twelve.hour12 = Some(true);
        assert_eq!(describe(&parse("remind me at 5 to call Sam", &twelve).unwrap(), &twelve), "remind “call Sam” Tue 27 Oct 5:00 PM");
    }

    #[test]
    fn a_time_with_no_day_is_the_next_time_the_clock_reads_it() {
        // At six in the evening the next five o'clock is the morning's.
        let evening = env_at("2026-10-27T18:00:00[Asia/Dubai]");
        let intent = parse("remind me at 5 to call Sam", &evening).unwrap();
        assert_eq!(describe(&intent, &evening), "remind “call Sam” Wed 28 Oct 5:00 AM");
    }

    #[test]
    fn in_the_evening_a_bare_hour_is_tonight_and_not_tomorrow_morning() {
        // At 19:00, "at 8" is in an hour — not 8 AM tomorrow, thirteen hours away.
        let evening = env_at("2026-10-27T19:00:00[Asia/Dubai]");
        let intent = parse("remind me at 8 to call Sam", &evening).unwrap();
        assert_eq!(describe(&intent, &evening), "remind “call Sam” Tue 27 Oct 8:00 PM");
        // "today at 8" too; and on a 24-hour clock a bare 8 is 08:00, the next of which is tomorrow's.
        let today = parse("remind me today at 8 to call Sam", &evening).unwrap();
        assert_eq!(describe(&today, &evening), "remind “call Sam” Tue 27 Oct 8:00 PM");
        let mut twenty_four = evening.clone();
        twenty_four.hour12 = Some(false);
        let eight = parse("remind me at 8 to call Sam", &twenty_four).unwrap();
        assert_eq!(describe(&eight, &twenty_four), "remind “call Sam” Wed 28 Oct 08:00");
    }

    #[test]
    fn today_at_midnight_is_the_midnight_at_the_end_of_today() {
        // The midnight that began today has passed; the one asked for is tonight's.
        let intent = parse("remind me today at midnight to take the bins out", &env()).unwrap();
        assert_eq!(describe(&intent, &env()), "remind “take the bins out” Wed 28 Oct 12:00 AM");
    }

    #[test]
    fn in_twenty_minutes_crosses_midnight_and_a_clock_change_correctly() {
        let late = env_at("2026-10-27T23:50:00[Asia/Dubai]");
        let intent = parse("remind me in 20 minutes to sleep", &late).unwrap();
        assert_eq!(describe(&intent, &late), "remind “sleep” Wed 28 Oct 12:10 AM");
        // London's clocks went back at 02:00 BST on 25 October 2026: twenty minutes after 01:50
        // BST is 01:10 GMT, which a wall-clock addition would get wrong.
        let london = env_at("2026-10-25T01:50:00+01:00[Europe/London]");
        let Intent::Remind { due: Some(Due::At(at)), .. } = parse("remind me in 20 minutes to x", &london).unwrap() else {
            panic!("no due time")
        };
        assert_eq!(at.timestamp().as_second() - london.now.timestamp().as_second(), 20 * 60);
    }

    #[test]
    fn the_title_keeps_the_users_case() {
        let Intent::Remind { title, .. } = parse("REMIND ME TO Call SAM", &env()).unwrap() else { panic!() };
        assert_eq!(title, "Call SAM");
    }

    #[test]
    fn a_title_past_the_bound_is_not_a_reminder() {
        let query = format!("remind me to {}", "x".repeat(MAX_TITLE_CHARS + 1));
        assert!(query.len() <= MAX_QUERY_BYTES);
        assert_eq!(parse(&query, &env()), None);
    }

    #[test]
    fn only_a_reminder_writes() {
        let env = env();
        assert!(parse("remind me to call Sam", &env).unwrap().writes());
        assert!(!parse("agenda", &env).unwrap().writes());
        assert!(!parse("next meeting", &env).unwrap().writes());
    }

    proptest! {
        #[test]
        fn any_text_is_read_without_panicking_and_a_long_one_is_never_read(text in "\\PC{0,300}") {
            let env = env();
            let read = parse(&text, &env);
            if text.trim().len() > MAX_QUERY_BYTES {
                prop_assert_eq!(read, None);
            }
        }

        #[test]
        fn reading_is_a_function_of_the_text_and_the_clock(text in "(remind me |agenda|next meeting|tomorrow)?[a-z0-9: ]{0,40}") {
            let env = env();
            prop_assert_eq!(parse(&text, &env), parse(&text, &env));
        }

        #[test]
        fn every_reminder_has_a_real_title_and_a_due_time_ahead_of_now(
            title in "[A-Za-z][A-Za-z0-9 ]{0,30}",
            minutes in 1i64..=600,
            hour in 0u8..24,
            minute in 0u8..60,
        ) {
            let env = env();
            for query in [
                format!("remind me in {minutes} minutes to {title}"),
                format!("remind me at {hour}:{minute:02} to {title}"),
                format!("remind me to {title} at {hour}:{minute:02}"),
            ] {
                if let Some(Intent::Remind { title: read, due }) = parse(&query, &env) {
                    prop_assert!(read.chars().any(char::is_alphanumeric), "{query:?} read {read:?}");
                    prop_assert!(read.chars().count() <= MAX_TITLE_CHARS);
                    if let Some(Due::At(at)) = due {
                        prop_assert!(at > env.now, "{query:?} is due in the past: {at}");
                        prop_assert!(at.timestamp().as_second() - env.now.timestamp().as_second() <= MAX_AHEAD_MINUTES * 60 + 86_400);
                    }
                } else {
                    // Each shape is a whole reminder: a title that starts with a letter, and a time
                    // that exists. Not reading one is a reminder the user typed and did not get.
                    prop_assert!(false, "{query:?} was not read");
                }
            }
        }
    }
}
