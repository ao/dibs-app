//! Time zones: `time in tokyo`, `3pm PST in Dubai`, `15:00 utc to ist`, `3pm pst`.
//!
//! Three forms, each a whole-query match:
//!
//! - **Now somewhere:** `time in <place>` (and `what time is it in`, `current time in`, `now in`).
//! - **A time, moved:** `<time> [<place>] [time] in|to <place>`. With no source the time is the
//!   Mac's own: `3pm in tokyo` is "my 3pm, in Tokyo".
//! - **A time, home:** `<time> <zone>` — an abbreviation, an offset or an IANA name, never a
//!   city — answers in the Mac's own time. `3pm pst` is a common thing to paste from an email;
//!   `3pm london` is as likely a note as a question, so it needs its `in`.
//!
//! A place is, in order: a zone abbreviation ([`super::zones`]), `UTC±h[:mm]`, an IANA name, a
//! city, a country (its capital), a first-order division (its largest city). Anything else is
//! not a place, and `time in a bottle` is not a question.
//!
//! **Which day.** A time without a date is its *next* occurrence in its own zone. Asked at 10:00
//! in Dubai, `3pm PST` is 3pm today in Los Angeles — 16 hours from now — not the 3pm that ended
//! eight hours ago, because a time someone converts is a time they are about to keep. The day is
//! what makes the answer DST-correct: the offset is the one in force *then*, and the row says
//! which (`PST read as Pacific time (PDT on that day)`).

use super::{geo, normalise, zones, Answer, AnswerKind, Env};
use jiff::civil::{Date, Time, Weekday};
use jiff::tz::{Offset, TimeZone};
use jiff::Zoned;

/// The prefixes of "now somewhere", longest first.
const NOW_PREFIXES: &[&str] = &[
    "what time is it in ",
    "what's the time in ",
    "whats the time in ",
    "what is the time in ",
    "current time in ",
    "local time in ",
    "time now in ",
    "time in ",
    "now in ",
];

/// What separates a time from where it is wanted. Spaced, so `toronto` is not `to`.
const SEPARATORS: &[&str] = &[" in ", " to ", " into ", " as ", " -> ", " → "];

/// A place a time can be read in.
struct Place {
    tz: TimeZone,
    /// For the row's expression: `Dubai`, `Pacific time`, `UTC+4`, `India`.
    short: String,
    /// For the subtitle: `Dubai, United Arab Emirates`, `India (New Delhi)`.
    long: String,
    /// The abbreviation it was read from, for the note on how it was read.
    reading: Option<zones::Reading>,
    /// Something the reading cannot help assuming: `The United States has 9 time zones;
    /// this is Washington`.
    caveat: Option<String>,
    /// A zone (abbreviation, offset, IANA name) rather than a place on a map.
    is_zone: bool,
}

/// The answer, or `None`.
pub fn answer(query: &str, env: &Env) -> Option<Answer> {
    let q = normalise(query);
    if q.len() > super::MAX_QUERY_BYTES {
        return None;
    }
    if let Some(rest) = NOW_PREFIXES.iter().find_map(|prefix| q.strip_prefix(prefix)) {
        return now_in(&place(rest, env, true)?, env);
    }
    convert(&q, env)
}

fn now_in(place: &Place, env: &Env) -> Option<Answer> {
    let there = env.now.with_time_zone(place.tz.clone());
    // On another calendar day from here, the day is part of the answer, and of the paste.
    let other_day = there.date() != env.now.date();
    let clock = clock_text(&there, env.hour12());
    let text = if other_day { format!("{clock} {}", date_text(there.date())) } else { clock };
    // How the place was read leads: the row truncates from the end, and a disclosure that is cut
    // off is not made (the re-check, 2026-10-27).
    let mut subtitle: Vec<String> = note(place, &there, "now").into_iter().collect();
    if !other_day {
        subtitle.push(date_text(there.date()));
    }
    subtitle.extend([format!("{} ({})", place.long, zone_label(&there)), relative(&env.now, &there)]);
    Some(Answer::ready(
        AnswerKind::Time,
        format!("Time in {}", place.short),
        text.clone(),
        text,
        subtitle.join(" · "),
    ))
}

fn convert(q: &str, env: &Env) -> Option<Answer> {
    let (left, target) = match split_last(q) {
        Some((left, right)) => (left, Some(right)),
        None => (q, None),
    };
    let (time, twelve, rest) = clock(left.trim())?;
    let rest = rest.trim();
    let rest = if rest == "time" { "" } else { rest.strip_suffix(" time").unwrap_or(rest) };
    let source = match rest.trim() {
        "" => None,
        // A city as the source only with a target: `3pm london` alone is a note, not a question.
        text => Some(place(text, env, target.is_some())?),
    };
    let target = match target {
        Some(text) => Some(place(text.trim(), env, true)?),
        None => None,
    };
    if target.is_none() && !source.as_ref().is_some_and(|s| s.is_zone) {
        return None;
    }
    // `3pm mst in phoenix`: the other side says which MST.
    let source = source.map(|s| standard_all_year(s, &[target.as_ref().and_then(|t| t.tz.iana_name())]));
    let target = target.map(|t| standard_all_year(t, &[source.as_ref().and_then(|s| s.tz.iana_name())]));

    let home = env.now.time_zone().clone();
    let source_tz = source.as_ref().map_or_else(|| home.clone(), |s| s.tz.clone());
    let now_there = env.now.with_time_zone(source_tz.clone());
    let reading = source.as_ref().and_then(|s| s.reading);
    let (mut at, mut transition) = wall_time(&source_tz, now_there.date(), time, reading)?;
    if at.timestamp() < now_there.timestamp() {
        (at, transition) = wall_time(&source_tz, now_there.date().tomorrow().ok()?, time, reading)?;
    }
    let there = at.with_time_zone(target.as_ref().map_or(home, |t| t.tz.clone()));
    let typed = civil_clock(time.hour(), time.minute(), twelve);

    let shown = clock_text(&there, twelve);
    let days = at.date().until(there.date()).ok()?.get_days();
    // The paste is what is shown, and on another day that includes the day: `2:00 AM` alone is
    // the wrong 2 AM for whoever reads the message tomorrow (the re-check, 2026-10-27).
    let (text, which_day) = match days {
        0 => (shown, date_text(there.date())),
        _ => (
            format!("{shown} {}", date_text(there.date())),
            match days {
                1 => "the next day".to_owned(),
                -1 => "the day before".to_owned(),
                n => format!("{n:+} days"),
            },
        ),
    };
    let local = local_label(env);
    let from = source.as_ref().map_or_else(|| local.clone(), |s| s.short.clone());
    let to = target.as_ref().map_or_else(|| local.clone(), |t| t.short.clone());
    let expression = format!("{typed} {from} → {to}");

    let target_long = target.as_ref().map_or_else(|| local.clone(), |t| t.long.clone());
    // The readings lead, for `now_in`'s reason — a time the clocks skipped or repeated first.
    let mut subtitle: Vec<String> = Vec::new();
    let day = date_text(at.date());
    match transition {
        Transition::None => {}
        Transition::Skipped => subtitle.push(format!(
            "{typed} does not exist in {from} on {day} (the clocks go forward); read as {} {}",
            clock_text(&at, twelve),
            letters_at(&at)
        )),
        Transition::Twice(Some((letters, second))) => subtitle.push(format!(
            "{typed} happens twice in {from} on {day}; {letters} is the {}",
            if second { "second" } else { "first" }
        )),
        Transition::Twice(None) => subtitle.push(format!(
            "{typed} happens twice in {from} on {day}; read as the first ({})",
            letters_at(&at)
        )),
    }
    if let Some(source) = &source {
        subtitle.extend(note(source, &at, "on that day"));
    }
    if let Some(target) = &target {
        subtitle.extend(note(target, &there, "on that day"));
    }
    subtitle.push(format!("{which_day} in {target_long} ({})", zone_label(&there)));
    if source.as_ref().is_none_or(|s| s.reading.is_none()) {
        let source_long = source.as_ref().map_or(local, |s| s.long.clone());
        subtitle.push(format!("from {source_long} ({})", zone_label(&at)));
    }
    Some(Answer::ready(AnswerKind::Time, expression, text.clone(), text, subtitle.join(" · ")))
}

/// How a wall-clock time met its zone's daylight-saving change, for the note that says so.
enum Transition {
    None,
    /// The clocks jumped over it (spring forward): read at the offset before the jump.
    Skipped,
    /// It happened twice (fall back). `Some((letters, second))` when the letters typed chose one
    /// — `PST` is the second, standard occurrence and `PDT` the first; `None` when they could not
    /// (`PT`, a city), and the first was read.
    Twice(Option<(&'static str, bool)>),
}

/// `time` on `date` in `tz`, the occurrence the typed letters name when it happens twice, and
/// how it met a transition. The 1 Nov 2026 fall-back and 14 Mar 2027 spring-forward in Los
/// Angeles are the tests (the re-check asked for both straddles).
fn wall_time(tz: &TimeZone, date: Date, time: Time, reading: Option<zones::Reading>) -> Option<(Zoned, Transition)> {
    use jiff::tz::AmbiguousOffset;
    let ambiguous = tz.to_ambiguous_zoned(date.to_datetime(time));
    match ambiguous.offset() {
        AmbiguousOffset::Unambiguous { .. } => Some((ambiguous.compatible().ok()?, Transition::None)),
        AmbiguousOffset::Gap { .. } => Some((ambiguous.compatible().ok()?, Transition::Skipped)),
        AmbiguousOffset::Fold { .. } => match reading.map(|r| (r.abbreviation, r.season)) {
            Some((letters, zones::Season::Standard)) => {
                Some((ambiguous.later().ok()?, Transition::Twice(Some((letters, true)))))
            }
            Some((letters, zones::Season::Daylight)) => {
                Some((ambiguous.earlier().ok()?, Transition::Twice(Some((letters, false)))))
            }
            _ => Some((ambiguous.earlier().ok()?, Transition::Twice(None))),
        },
    }
}

/// The tz database's letters for `z`'s offset then: `PDT`.
fn letters_at(z: &Zoned) -> String {
    z.time_zone().to_offset_info(z.timestamp()).abbreviation().to_owned()
}

/// Split on the last separator: `3pm pst in dubai` → (`3pm pst`, `dubai`).
fn split_last(q: &str) -> Option<(&str, &str)> {
    let (at, len) = SEPARATORS
        .iter()
        .filter_map(|s| q.rfind(s).map(|at| (at, s.len())))
        .max_by_key(|&(at, _)| at)?;
    Some((&q[..at], &q[at + len..]))
}

/// What `text` names as a place to read a time in. Cities, countries and divisions only when
/// `places` — the zone forms are always allowed.
fn place(text: &str, env: &Env, places: bool) -> Option<Place> {
    let text = text.trim();
    if text.is_empty() || text.len() > 64 {
        return None;
    }
    if let Some(reading) = zones::reading(text, env.region()) {
        let tz = match reading.zone {
            Some(zone) => TimeZone::get(zone).ok()?,
            None => TimeZone::UTC,
        };
        let place = Place {
            tz,
            short: reading.name.to_owned(),
            long: reading.name.to_owned(),
            reading: Some(reading),
            caveat: None,
            is_zone: true,
        };
        return Some(standard_all_year(place, &[env.now.time_zone().iana_name()]));
    }
    if let Some(offset) = offset(text) {
        let label = offset_label(offset);
        return Some(zone_place(TimeZone::fixed(offset), label));
    }
    if text.contains('/') {
        let tz = TimeZone::get(text).ok()?;
        let name = tz.iana_name().unwrap_or(text).to_owned();
        return Some(zone_place(tz, name));
    }
    if !places {
        return None;
    }
    // A shared name is read where the Mac is, and the row says what it read (`geo::place`).
    let read = geo::place(text, env.region())?;
    let typed = title_words(text);
    let (zone, short, long, chose, mut caveat) = match read.found {
        geo::Found::City(city) => (city.zone, city.name.to_owned(), geo::label(city), geo::label(city), None),
        geo::Found::Country(country, capital) => {
            let zones = geo::zones_in(country.code);
            (
                capital.zone,
                country.name.to_owned(),
                format!("{} ({})", country.name, capital.name),
                "the country".to_owned(),
                (zones > 1).then(|| format!("{} has {zones} time zones; this is {}", country.name, capital.name)),
            )
        }
        geo::Found::Division { name, country, largest } => {
            let country = geo::country_name(country).unwrap_or(country);
            (largest.zone, name.to_owned(), format!("{name}, {country} ({})", largest.name), format!("{name}, {country}"), None)
        }
    };
    if read.chosen {
        let read_as = format!("{typed} read as {chose}");
        caveat = Some(match caveat {
            Some(more) => format!("{read_as} · {more}"),
            None => read_as,
        });
    }
    Some(Place { tz: TimeZone::get(zone).ok()?, short, long, reading: None, caveat, is_zone: false })
}

/// `new jersey` → `New Jersey`: what was typed, as a name.
fn title_words(text: &str) -> String {
    text.split_whitespace()
        .map(|word| {
            let mut chars = word.chars();
            chars.next().map_or_else(String::new, |first| first.to_uppercase().chain(chars).collect())
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Zones whose letters most of their users change and one region does not: Arizona keeps MST
/// and Queensland AEST all year. `(letters, the zone that keeps them, its name)`.
const STANDARD_ALL_YEAR: &[(&str, &str, &str)] =
    &[("MST", "America/Phoenix", "Arizona time"), ("AEST", "Australia/Brisbane", "Queensland time")];

/// `place`, read as the region that keeps standard time all year when the Mac is there or the
/// other side of the conversion is (`3pm mst in phoenix`).
fn standard_all_year(place: Place, zones: &[Option<&str>]) -> Place {
    let Some(reading) = place.reading else {
        return place;
    };
    let Some(&(_, zone, name)) = STANDARD_ALL_YEAR
        .iter()
        .find(|(letters, zone, _)| *letters == reading.abbreviation && zones.contains(&Some(*zone)))
    else {
        return place;
    };
    let Ok(tz) = TimeZone::get(zone) else {
        return place;
    };
    let reading = zones::Reading { name, season: zones::Season::Either, aside: None, ..reading };
    Place { tz, short: name.to_owned(), long: name.to_owned(), reading: Some(reading), ..place }
}

fn zone_place(tz: TimeZone, label: String) -> Place {
    Place { tz, short: label.clone(), long: label, reading: None, caveat: None, is_zone: true }
}

/// `utc+4`, `gmt+5:30`, `utc-07:00`, `utc+0530`.
fn offset(text: &str) -> Option<Offset> {
    let rest = text.strip_prefix("utc").or_else(|| text.strip_prefix("gmt"))?;
    let rest = rest.trim_start();
    let (sign, rest) = match rest.chars().next()? {
        '+' => (1, &rest[1..]),
        '-' => (-1, &rest[1..]),
        '−' => (-1, &rest['−'.len_utf8()..]),
        _ => return None,
    };
    let rest = rest.trim_start();
    // ASCII digits and one `:` before anything is split, so every index below falls between two
    // ASCII bytes: `utc+1é5` is four bytes, and splitting it at 2 cut `é` in half — a panic on
    // the main thread, from typing (the re-check, 2026-10-27).
    if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit() || b == b':') {
        return None;
    }
    let (hours, minutes) = match rest.split_once(':') {
        Some((h, m)) => (h, m),
        None if rest.len() == 4 => rest.split_at(2),
        None => (rest, "0"),
    };
    if hours.is_empty() || !hours.bytes().all(|b| b.is_ascii_digit()) || !minutes.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let (hours, minutes): (i32, i32) = (hours.parse().ok()?, minutes.parse().ok()?);
    if hours > 14 || minutes > 59 {
        return None;
    }
    Offset::from_seconds(sign * (hours * 3600 + minutes * 60)).ok()
}

/// A time at the start of `text`, whether it was written 12-hour, and the rest.
///
/// `3pm`, `3 pm`, `3:30pm`, `10:30 a.m.`, `15:00`, `noon`, `midnight`. A bare `3` is not a time:
/// `9 to 5` is not a question about zones.
fn clock(text: &str) -> Option<(Time, bool, &str)> {
    for (word, hour) in [("noon", 12), ("midday", 12), ("midnight", 0)] {
        if let Some(rest) = text.strip_prefix(word) {
            if rest.is_empty() || rest.starts_with(' ') {
                return Some((Time::new(hour, 0, 0, 0).ok()?, true, rest));
            }
        }
    }
    let digits = text.bytes().take_while(u8::is_ascii_digit).count();
    if !(1..=2).contains(&digits) {
        return None;
    }
    let hour: i8 = text[..digits].parse().ok()?;
    let mut minute: i8 = 0;
    let mut end = digits;
    let colon = text[end..].starts_with(':');
    if colon {
        let minutes = text.get(end + 1..end + 3)?;
        if !minutes.bytes().all(|b| b.is_ascii_digit()) || text[end + 3..].starts_with(|c: char| c.is_ascii_digit()) {
            return None;
        }
        minute = minutes.parse().ok()?;
        end += 3;
    }
    let after = &text[end..];
    let spaced = after.strip_prefix(' ').unwrap_or(after);
    let meridiem = ["am", "pm", "a.m.", "p.m."].iter().find_map(|m| {
        spaced
            .strip_prefix(m)
            .filter(|rest| rest.is_empty() || rest.starts_with(' '))
            .map(|rest| (m.starts_with('p'), rest))
    });
    if minute > 59 {
        return None;
    }
    match meridiem {
        Some((pm, rest)) => {
            if !(1..=12).contains(&hour) {
                return None;
            }
            let hour = hour % 12 + if pm { 12 } else { 0 };
            Some((Time::new(hour, minute, 0, 0).ok()?, true, rest))
        }
        None => {
            if !colon || hour > 23 || !(after.is_empty() || after.starts_with(' ')) {
                return None;
            }
            Some((Time::new(hour, minute, 0, 0).ok()?, false, after))
        }
    }
}

/// `3:00 PM` or `15:00`.
pub(crate) fn clock_text(z: &Zoned, twelve: bool) -> String {
    civil_clock(z.hour(), z.minute(), twelve)
}

/// [`clock_text`] for a time with no zone — what was typed.
fn civil_clock(hour: i8, minute: i8, twelve: bool) -> String {
    if twelve {
        let shown = match hour % 12 {
            0 => 12,
            h => h,
        };
        format!("{shown}:{minute:02} {}", if hour < 12 { "AM" } else { "PM" })
    } else {
        format!("{hour:02}:{minute:02}")
    }
}

/// `Wed 28 Oct`.
pub(crate) fn date_text(date: Date) -> String {
    format!("{} {} {}", weekday_short(date.weekday()), date.day(), month_short(date.month()))
}

pub(crate) fn weekday_short(day: Weekday) -> &'static str {
    match day {
        Weekday::Monday => "Mon",
        Weekday::Tuesday => "Tue",
        Weekday::Wednesday => "Wed",
        Weekday::Thursday => "Thu",
        Weekday::Friday => "Fri",
        Weekday::Saturday => "Sat",
        Weekday::Sunday => "Sun",
    }
}

pub(crate) fn month_short(month: i8) -> &'static str {
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    MONTHS.get(usize::try_from(month - 1).unwrap_or(0)).copied().unwrap_or("")
}

/// `JST, UTC+9` — or `UTC+4` alone where the tz database has no letters for the zone, which it
/// no longer invents (Dubai's abbreviation is `+04`).
fn zone_label(z: &Zoned) -> String {
    let info = z.time_zone().to_offset_info(z.timestamp());
    let offset = offset_label(info.offset());
    let letters = info.abbreviation();
    let lettered = !letters.is_empty() && !letters.starts_with(['+', '-']);
    match (lettered, info.offset().seconds()) {
        (false, _) => offset,
        // London in winter is `GMT`, and `GMT, UTC` says one thing twice.
        (true, 0) => letters.to_owned(),
        (true, _) => format!("{letters}, {offset}"),
    }
}

/// `UTC+5:30`, `UTC−7`, `UTC`.
fn offset_label(offset: Offset) -> String {
    let seconds = offset.seconds();
    if seconds == 0 {
        return "UTC".to_owned();
    }
    let sign = if seconds < 0 { '−' } else { '+' };
    let (hours, minutes) = (seconds.abs() / 3600, seconds.abs() % 3600 / 60);
    if minutes == 0 {
        format!("UTC{sign}{hours}")
    } else {
        format!("UTC{sign}{hours}:{minutes:02}")
    }
}

/// `5 hours ahead`, `3 h 30 min behind`, `same time as here`.
fn relative(here: &Zoned, there: &Zoned) -> String {
    let difference = there.offset().seconds() - here.offset().seconds();
    if difference == 0 {
        return "same time as here".to_owned();
    }
    let direction = if difference > 0 { "ahead" } else { "behind" };
    let (hours, minutes) = (difference.abs() / 3600, difference.abs() % 3600 / 60);
    match (hours, minutes) {
        (1, 0) => format!("1 hour {direction}"),
        (h, 0) => format!("{h} hours {direction}"),
        (0, m) => format!("{m} min {direction}"),
        (h, m) => format!("{h} h {m} min {direction}"),
    }
}

/// How the place was read, when that was a choice: an abbreviation for the other season, one
/// with several meanings, a country with several zones.
fn note(place: &Place, at: &Zoned, when: &str) -> Option<String> {
    let mut notes = Vec::new();
    if let Some(reading) = place.reading {
        let info = place.tz.to_offset_info(at.timestamp());
        let in_dst = info.dst().is_dst();
        let wrong_season = match reading.season {
            zones::Season::Standard => in_dst,
            zones::Season::Daylight => !in_dst,
            zones::Season::Either => false,
        };
        if wrong_season {
            let aside = reading.aside.map_or_else(String::new, |aside| format!("; {aside}"));
            notes.push(format!(
                "{} read as {} ({} {when}{aside})",
                reading.abbreviation,
                reading.name,
                info.abbreviation()
            ));
        } else if reading.ambiguous {
            notes.push(format!("{} read as {}", reading.abbreviation, reading.name));
        }
    }
    notes.extend(place.caveat.clone());
    (!notes.is_empty()).then(|| notes.join(" · "))
}

/// The Mac's own zone, as a place: `Dubai time`, from `Asia/Dubai`.
fn local_label(env: &Env) -> String {
    let city = env
        .now
        .time_zone()
        .iana_name()
        .and_then(|name| name.rsplit('/').next())
        .map(|city| city.replace('_', " "));
    match city {
        Some(city) if !city.is_empty() && city != "UTC" => format!("{city} time"),
        _ => "your time".to_owned(),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::answers::tests::{env, env_at};

    /// `(query, the row's answer)`, at Tuesday 27 October 2026, 10:00 in Dubai, `en-US`.
    ///
    /// Two DST facts make this a test of the rule rather than of offsets: the UK left summer
    /// time on 25 October (London is GMT), and the US leaves it on 1 November (Los Angeles is
    /// still on PDT).
    pub(crate) static ALWAYS: &[(&str, &str)] = &[
        ("3pm PST in Dubai", "2:00 AM Wed 28 Oct"),
        ("3pm pst to dubai", "2:00 AM Wed 28 Oct"),
        ("3 pm PST in Dubai", "2:00 AM Wed 28 Oct"),
        ("3pm pst", "2:00 AM Wed 28 Oct"),
        ("noon pst in tokyo", "4:00 AM Wed 28 Oct"),
        ("3pm est in dubai", "11:00 PM"),
        ("10:30am cet in new york", "5:30 AM"),
        ("midnight gmt in dubai", "4:00 AM"),
        ("8:00 pm aest in london", "9:00 AM"),
        ("5pm ist in new york", "7:30 AM"),
        ("15:00 utc to ist", "20:30"),
        ("9am new york in london", "1:00 PM"),
        ("9am new york time in london", "1:00 PM"),
        ("3pm in tokyo", "8:00 PM"),
        ("2:30 p.m. london to sydney", "1:30 AM Wed 28 Oct"),
        ("9am utc+4 in utc", "5:00 AM"),
        ("time in tokyo", "3:00 PM"),
        ("time in london", "6:00 AM"),
        ("time in new york", "2:00 AM"),
        ("Time in NYC", "2:00 AM"),
        ("what time is it in sydney?", "5:00 PM"),
        ("current time in india", "11:30 AM"),
        ("time in the uk", "6:00 AM"),
        ("time in utc", "6:00 AM"),
        ("time in ist", "11:30 AM"),
        ("time in california", "11:00 PM Mon 26 Oct"),
        ("now in paris", "7:00 AM"),
        ("time in asia/kolkata", "11:30 AM"),
        ("time in utc+4", "10:00 AM"),
        ("time in gmt+5:30", "11:30 AM"),
        ("time in portland, maine", "2:00 AM"),
        ("time in zurich", "7:00 AM"),
    ];

    /// Strings near this grammar that must not answer.
    static NEVER: &[&str] = &[
        "time machine",
        "time",
        "time in",
        "time zone",
        "timezone converter",
        "time sheet",
        "time in a bottle",
        "time in seconds",
        "the time in between",
        "what time is it",
        "PST file",
        "pst",
        "3pm",
        "3pm meeting",
        "3pm in",
        "3pm london",
        "3pm tokyo time",
        "meeting at 3pm in london",
        "9am flight to dubai",
        "flight at 9am to dubai",
        "3pm in the afternoon",
        "10:30 in the morning",
        "9 to 5",
        "9am to 5pm",
        "pst to est",
        "25pm pst in dubai",
        "13pm pst in dubai",
        "0am pst in dubai",
        "3:75pm pst in dubai",
        "3:5pm pst in dubai",
        "123pm pst in dubai",
        "3pmpst in dubai",
        "3pm pst in narnia",
        "3pm narnia in dubai",
        "15:00",
        "12:30 lunch",
        "2:30",
        "est. 1998",
        "time in utc+15",
        "time in utc+4:75",
        "time in nowhere/else",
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
    fn the_demo_query_says_how_it_read_pst_while_pacific_time_is_on_pdt() {
        // The design's demo, and the DST rule in one row: 27 October is PDT in Los Angeles, so
        // "PST" is read as Pacific time and the subtitle says so rather than silently using −8.
        let answer = answer("3pm PST in Dubai", &env()).unwrap();
        assert_eq!(answer.expression, "3:00 PM Pacific time → Dubai");
        // The paste is what is shown, day and all: `2:00 AM` alone would be the wrong 2 AM for
        // anyone who reads it tomorrow (the re-check, 2026-10-27).
        assert_eq!(answer.text, "2:00 AM Wed 28 Oct");
        assert_eq!(answer.value_to_paste, "2:00 AM Wed 28 Oct");
        // The reading leads the subtitle: the row truncates from the end, and a disclosure that
        // is cut off is not made (the re-check, 2026-10-27).
        assert_eq!(
            answer.subtitle,
            "PST read as Pacific time (PDT on that day) · the next day in Dubai, United Arab Emirates (UTC+4)"
        );
        // After 1 November the same letters are simply right, and nothing needs saying.
        let winter = super::answer("3pm PST in Dubai", &env_at("2026-11-10T10:00:00[Asia/Dubai]")).unwrap();
        assert_eq!(winter.text, "3:00 AM Wed 11 Nov");
        assert!(!winter.subtitle.contains("read as"), "{}", winter.subtitle);
    }

    #[test]
    fn an_ambiguous_abbreviation_follows_where_the_mac_is_and_names_its_reading() {
        let dubai = answer("time in ist", &env()).unwrap();
        assert!(dubai.subtitle.starts_with("IST read as India Standard Time · "), "{}", dubai.subtitle);
        let mut dublin = env_at("2026-10-27T06:00:00[Europe/Dublin]");
        dublin.locale = Some("IE".to_owned());
        let irish = answer("time in ist", &dublin).unwrap();
        assert_eq!(irish.text, "06:00", "Irish time, read on a Mac in Dublin");
        assert!(irish.subtitle.contains("IST read as Irish time"), "{}", irish.subtitle);
    }

    #[test]
    fn a_time_is_its_next_occurrence_in_its_own_zone() {
        // Asked at 10:00 in Dubai — 23:00 the night before in Los Angeles — 3pm PST is the 3pm
        // sixteen hours away, not the one eight hours gone.
        let answer = answer("3pm pst", &env()).unwrap();
        assert!(answer.text.ends_with("Wed 28 Oct"), "{}", answer.text);
        // And a time still ahead today is today's.
        let today = super::answer("3pm in tokyo", &env()).unwrap();
        assert!(today.subtitle.contains("Tue 27 Oct in "), "{}", today.subtitle);
    }

    #[test]
    fn a_time_on_the_same_day_pastes_the_time_and_one_on_another_day_pastes_the_day_too() {
        let env = env();
        let same = answer("3pm est in dubai", &env).unwrap();
        assert_eq!((same.text.as_str(), same.value_to_paste.as_str()), ("11:00 PM", "11:00 PM"));
        let earlier = answer("10am dubai in los angeles", &env).unwrap();
        assert_eq!(earlier.value_to_paste, "11:00 PM Mon 26 Oct");
        assert!(earlier.subtitle.contains("the day before in Los Angeles"), "{}", earlier.subtitle);
        // "Now somewhere" on another calendar day says which.
        assert_eq!(answer("time in california", &env).unwrap().value_to_paste, "11:00 PM Mon 26 Oct");
        assert_eq!(answer("time in tokyo", &env).unwrap().value_to_paste, "3:00 PM");
    }

    #[test]
    fn a_time_that_happens_twice_at_the_fall_back_is_read_by_its_letters_or_says_which() {
        // 1 Nov 2026 in Los Angeles: 2:00 PDT falls back to 1:00 PST, so 1:30 AM happens twice.
        // Asked at 20:00 PDT the evening before (07:00 in Dubai), the next 1:30 is that one.
        let env = env_at("2026-11-01T07:00:00[Asia/Dubai]");
        // `PST` names the second 1:30 (UTC−8), `PDT` the first (UTC−7).
        assert_eq!(answer("1:30am pst in dubai", &env).unwrap().text, "1:30 PM");
        assert_eq!(answer("1:30am pdt in dubai", &env).unwrap().text, "12:30 PM");
        // Letters with no season, or a city, cannot choose — so the row says which it took.
        for query in ["1:30am pt in dubai", "1:30am los angeles in dubai"] {
            let answer = answer(query, &env).unwrap();
            assert_eq!(answer.text, "12:30 PM", "{query:?}");
            assert!(answer.subtitle.starts_with("1:30 AM happens twice in "), "{query:?}: {}", answer.subtitle);
            assert!(answer.subtitle.contains("on Sun 1 Nov; read as the first (PDT)"), "{query:?}: {}", answer.subtitle);
        }
        let pst = answer("1:30am pst in dubai", &env).unwrap();
        assert!(pst.subtitle.starts_with("1:30 AM happens twice in Pacific time on Sun 1 Nov; PST is the second"), "{}", pst.subtitle);
    }

    #[test]
    fn a_time_skipped_at_the_spring_forward_says_where_it_landed() {
        // 14 Mar 2027, the second Sunday of March: 2:00 PST springs forward to 3:00 PDT, so 2:30
        // AM does not exist in Los Angeles. Asked at 19:00 PST the evening before.
        let env = env_at("2027-03-14T07:00:00[Asia/Dubai]");
        let answer = answer("2:30am pst in dubai", &env).unwrap();
        // Read at the offset before the jump: 2:30 at UTC−8, which is 3:30 PDT.
        assert_eq!(answer.text, "2:30 PM");
        assert!(
            answer.subtitle.starts_with("2:30 AM does not exist in Pacific time on Sun 14 Mar (the clocks go forward); read as 3:30 AM PDT"),
            "{}",
            answer.subtitle
        );
    }

    #[test]
    fn an_ambiguous_place_is_read_where_the_mac_is_and_says_so() {
        // Georgia is a country and a US state; Victoria an Australian state, a Canadian city and
        // a district of Hong Kong; Cambridge is in England and Massachusetts; Jersey an island
        // and, to an American, New Jersey. Where the Mac is decides, and the row says what it
        // read (the re-check, 2026-10-27).
        let us = env_at("2026-10-27T10:00:00[America/New_York]");
        let state = answer("time in georgia", &us).unwrap();
        assert_eq!(state.text, "10:00 AM", "Atlanta keeps New York's time");
        assert!(state.subtitle.starts_with("Georgia read as Georgia, United States"), "{}", state.subtitle);
        let country = answer("time in georgia", &env()).unwrap();
        assert!(country.subtitle.starts_with("Georgia read as the country"), "{}", country.subtitle);

        let melbourne = env_at("2026-10-27T10:00:00[Australia/Melbourne]");
        assert!(answer("time in victoria", &melbourne).unwrap().subtitle.contains("Victoria, Australia"));
        let vancouver = env_at("2026-10-27T10:00:00[America/Vancouver]");
        assert!(answer("time in victoria", &vancouver).unwrap().subtitle.contains("Victoria, British Columbia"));

        let london = env_at("2026-10-27T10:00:00[Europe/London]");
        assert!(answer("time in cambridge", &us).unwrap().subtitle.contains("Cambridge, Massachusetts"));
        assert!(answer("time in cambridge", &london).unwrap().subtitle.contains("Cambridge, United Kingdom"));
        assert!(answer("time in jersey", &us).unwrap().subtitle.contains("New Jersey"));
        assert!(!answer("time in jersey", &london).unwrap().subtitle.contains("New Jersey"));

        // A great city is not outvoted by a small namesake next door, and needs no note.
        let toronto = env_at("2026-10-27T10:00:00[America/Toronto]");
        let big = answer("time in london", &toronto).unwrap();
        assert!(big.subtitle.contains("London, United Kingdom") && !big.subtitle.contains("read as"), "{}", big.subtitle);
    }

    #[test]
    fn arizona_and_queensland_keep_standard_time_when_the_mac_or_the_city_says_so() {
        // MST and AEST name zones that change for most of their users and not for Arizona or
        // Queensland. In July, Mountain time is on MDT and Phoenix is not.
        let phoenix = env_at("2026-07-01T09:00:00[America/Phoenix]");
        let arizona = answer("3pm mst in new york", &phoenix).unwrap();
        assert_eq!(arizona.text, "6:00 PM", "Arizona's 3pm is UTC−7 all year");
        let summer = env_at("2026-07-01T09:00:00[Asia/Dubai]");
        let mountain = answer("3pm mst in new york", &summer).unwrap();
        assert_eq!(mountain.text, "5:00 PM", "Mountain time is on MDT in July");
        assert!(mountain.subtitle.contains("Arizona stays on MST"), "{}", mountain.subtitle);
        assert_eq!(answer("3pm mst in phoenix", &summer).unwrap().text, "3:00 PM");
        // December: Sydney is on AEDT, Brisbane on AEST.
        let brisbane = env_at("2026-12-01T09:00:00[Australia/Brisbane]");
        assert_eq!(answer("9am aest in london", &brisbane).unwrap().text, "11:00 PM Mon 30 Nov");
        let sydney_side = env_at("2026-12-01T09:00:00[Asia/Dubai]");
        let sydney = answer("9am aest in london", &sydney_side).unwrap();
        assert!(sydney.subtitle.contains("Queensland stays on AEST"), "{}", sydney.subtitle);
    }

    #[test]
    fn the_clock_follows_how_the_time_was_written_and_the_locale_otherwise() {
        let env = env();
        assert_eq!(answer("15:00 utc to ist", &env).unwrap().text, "20:30");
        assert_eq!(answer("3pm utc to ist", &env).unwrap().text, "8:30 PM");
        let mut uk = env.clone();
        uk.locale = Some("GB".to_owned());
        assert_eq!(answer("time in tokyo", &uk).unwrap().text, "15:00");
    }

    #[test]
    fn a_country_with_several_zones_says_which_one_it_read() {
        let answer = answer("time in the us", &env()).unwrap();
        assert!(answer.subtitle.starts_with("United States has "), "{}", answer.subtitle);
        assert!(answer.subtitle.contains("time zones; this is Washington"), "{}", answer.subtitle);
        assert_eq!(answer.text, "2:00 AM");
    }

    #[test]
    fn the_subtitle_says_how_far_ahead_or_behind() {
        let env = env();
        assert!(answer("time in tokyo", &env).unwrap().subtitle.contains("5 hours ahead"));
        assert!(answer("time in india", &env).unwrap().subtitle.contains("1 h 30 min ahead"));
        assert!(answer("time in london", &env).unwrap().subtitle.contains("4 hours behind"));
        assert!(answer("time in dubai", &env).unwrap().subtitle.contains("same time as here"));
    }

    #[test]
    fn an_offset_with_a_character_that_is_not_ascii_is_refused_rather_than_split() {
        // `utc+1é5` is four bytes after the sign with `é` straddling byte 2, and the offset
        // parser split it there: a panic on the main thread, from typing (the re-check, 2026-10-27).
        let env = env();
        for query in ["time in utc+1é5", "3pm gmt+1中", "time in gmt+中中", "time in utc+12é", "9am utc−1é in dubai"] {
            assert_eq!(answer(query, &env), None, "{query:?}");
        }
    }

    #[test]
    fn the_corpora_are_large_enough_and_disjoint() {
        assert!(ALWAYS.len() >= 30 && NEVER.len() >= 40, "{} / {}", ALWAYS.len(), NEVER.len());
        for (query, _) in ALWAYS {
            assert!(!NEVER.contains(query), "{query:?} is in both");
        }
    }
}
