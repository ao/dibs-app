//! Date and time patterns in Unicode's own language (UTS #35, "TR35") — the subset a snippet needs.
//!
//! Why TR35 and not `strftime` (design D8): it is the pattern language of Apple's `DateFormatter`,
//! of Raycast's `{date format="…"}` and of Alfred's `{date:…}`, so a pattern a user already has
//! works here unchanged — `yyyy-MM-dd`, `EEEE d MMMM`, `h:mm a`.
//!
//! | Letters | Means |
//! |---|---|
//! | `y` `yy` `yyy…` | year: as is, its last two digits, or zero-padded to the count |
//! | `M` `MM` `MMM` `MMMM` `MMMMM` | month: number, two digits, `Jan`, `January`, `J` |
//! | `d` `dd` | day of the month |
//! | `E` `EE` `EEE` `EEEE` `EEEEE` | weekday: `Tue` (one to three), `Tuesday`, `T` |
//! | `H` `HH` · `h` `hh` | hour, 0–23 · 1–12 |
//! | `m` `mm` · `s` `ss` | minute · second |
//! | `a` `aa` `aaa` | `AM` / `PM` |
//! | `L` `LL` `LLL` `LLLL` `LLLLL` | the month standing alone: in English, as `M` |
//! | `c` `cc` · `ccc` `cccc` `ccccc` | the weekday standing alone: its ISO number, Monday 1 · as `E` |
//! | `X` … `XXXXX` | ISO 8601 offset, `Z` at UTC: `-07`, `-0700`, `-07:00`, `-0700`, `-07:00` |
//! | `x` … `xxxxx` | the same, `+00` at UTC rather than `Z` |
//! | `Z` `ZZ` `ZZZ` · `ZZZZ` · `ZZZZZ` | `-0700` · `GMT-07:00` · `-07:00` (`Z` at UTC) |
//! | `z` `zz` `zzz` · `zzzz` | `PDT` · `GMT-07:00` |
//! | `'text'` · `''` | text as written · one single quote |
//!
//! An offset's seconds — local mean time before the 1880s, −4:56:02 in New York — are written by
//! the forms TR35 gives them (`XXXX`, `XXXXX`, `Z`, `ZZZZ`, `ZZZZZ`) and dropped by the others. `z`
//! is the time zone database's abbreviation where it is a word (`PDT`, `IST`) and TR35's fallback,
//! `GMT+4`, where it is a number (`+04`, Dubai's); `zzzz` is always the fallback, `GMT+04:00`,
//! because the long names (`Pacific Daylight Time`) are CLDR's data, which this build does not
//! carry. `c`'s number is ISO's, Monday 1 — CLDR's default first day (territory 001) — not the
//! user's locale's, which waits with localisation.
//!
//! Any other ASCII letter outside quotes is refused, because TR35 reserves every one of them and a
//! letter this subset does not draw would otherwise paste as itself — `Q` for a quarter would come
//! out as `Q`. Everything that is not an ASCII letter is literal. English names only: localisation
//! is deferred (spec §9.1).
//!
//! Pure. The moment is passed in, so a test fixes it.

/// Why a pattern cannot be drawn. The message names the problem, never the moment.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PatternError {
    #[error("'{0}' is not a date or time letter here — put words in single quotes, as in 'at'")]
    UnknownLetter(char),
    #[error("{count} '{letter}' in a row means nothing — at most {max}")]
    TooMany { letter: char, count: usize, max: usize },
    #[error("a quote is not closed — write '' for a single quote")]
    OpenQuote,
    #[error("the pattern is empty")]
    Empty,
}

const MONTHS: [&str; 12] = [
    "January", "February", "March", "April", "May", "June", "July", "August", "September", "October",
    "November", "December",
];
const WEEKDAYS: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];

/// The most of any one letter in a row: past this TR35 means nothing more for this subset.
fn max_run(letter: char) -> Option<usize> {
    Some(match letter {
        'y' => 9,
        'M' | 'L' | 'E' | 'c' | 'X' | 'x' | 'Z' => 5,
        'z' => 4,
        'd' | 'H' | 'h' | 'm' | 's' => 2,
        'a' => 3,
        _ => return None,
    })
}

/// One piece of a pattern.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Piece {
    Text(String),
    Field { letter: char, count: usize },
}

fn compile(pattern: &str) -> Result<Vec<Piece>, PatternError> {
    if pattern.is_empty() {
        return Err(PatternError::Empty);
    }
    let chars: Vec<char> = pattern.chars().collect();
    let mut out: Vec<Piece> = Vec::new();
    let mut text = String::new();
    let mut i = 0;
    let flush = |text: &mut String, out: &mut Vec<Piece>| {
        if !text.is_empty() {
            out.push(Piece::Text(std::mem::take(text)));
        }
    };
    while i < chars.len() {
        let c = chars[i];
        if c == '\'' {
            if chars.get(i + 1) == Some(&'\'') {
                text.push('\'');
                i += 2;
                continue;
            }
            // Quoted text, in which `''` is one quote.
            i += 1;
            loop {
                match chars.get(i) {
                    None => return Err(PatternError::OpenQuote),
                    Some('\'') if chars.get(i + 1) == Some(&'\'') => {
                        text.push('\'');
                        i += 2;
                    }
                    Some('\'') => {
                        i += 1;
                        break;
                    }
                    Some(other) => {
                        text.push(*other);
                        i += 1;
                    }
                }
            }
            continue;
        }
        if c.is_ascii_alphabetic() {
            let max = max_run(c).ok_or(PatternError::UnknownLetter(c))?;
            let start = i;
            while chars.get(i) == Some(&c) {
                i += 1;
            }
            let count = i - start;
            if count > max {
                return Err(PatternError::TooMany { letter: c, count, max });
            }
            flush(&mut text, &mut out);
            out.push(Piece::Field { letter: c, count });
            continue;
        }
        text.push(c);
        i += 1;
    }
    flush(&mut text, &mut out);
    Ok(out)
}

/// Whether `pattern` can be drawn — for the editor and the settings field, before anything is.
pub fn check(pattern: &str) -> Result<(), PatternError> {
    compile(pattern).map(|_| ())
}

fn padded(n: i64, width: usize) -> String {
    if n < 0 {
        format!("-{:0width$}", -n)
    } else {
        format!("{n:0width$}")
    }
}

/// `at`, drawn in `pattern`.
pub fn format(pattern: &str, at: &jiff::Zoned) -> Result<String, PatternError> {
    let pieces = compile(pattern)?;
    let mut out = String::new();
    for piece in pieces {
        match piece {
            Piece::Text(text) => out.push_str(&text),
            Piece::Field { letter, count } => out.push_str(&field(letter, count, at)),
        }
    }
    Ok(out)
}

fn field(letter: char, count: usize, at: &jiff::Zoned) -> String {
    let year = i64::from(at.year());
    let month = usize::try_from(at.month()).unwrap_or(1).clamp(1, 12);
    let day = i64::from(at.day());
    let hour = i64::from(at.hour());
    let weekday = usize::from(at.weekday().to_monday_zero_offset() as u8).min(6);
    match (letter, count) {
        ('y', 1) => year.to_string(),
        ('y', 2) => padded(year.rem_euclid(100), 2),
        ('y', n) => padded(year, n),
        // In English a month standing alone is spelt as one in a date.
        ('M' | 'L', 1) => month.to_string(),
        ('M' | 'L', 2) => padded(month as i64, 2),
        ('M' | 'L', 3) => MONTHS[month - 1][..3].to_owned(),
        ('M' | 'L', 4) => MONTHS[month - 1].to_owned(),
        ('M' | 'L', _) => MONTHS[month - 1][..1].to_owned(),
        ('d', 1) => day.to_string(),
        ('d', _) => padded(day, 2),
        ('c', 1 | 2) => at.weekday().to_monday_one_offset().to_string(),
        ('E' | 'c', 4) => WEEKDAYS[weekday].to_owned(),
        ('E' | 'c', 5) => WEEKDAYS[weekday][..1].to_owned(),
        ('E' | 'c', _) => WEEKDAYS[weekday][..3].to_owned(),
        ('H', 1) => hour.to_string(),
        ('H', _) => padded(hour, 2),
        ('h', n) => {
            let twelve = match hour % 12 {
                0 => 12,
                h => h,
            };
            if n == 1 { twelve.to_string() } else { padded(twelve, 2) }
        }
        ('m', 1) => at.minute().to_string(),
        ('m', _) => padded(i64::from(at.minute()), 2),
        ('s', 1) => at.second().to_string(),
        ('s', _) => padded(i64::from(at.second()), 2),
        ('a', _) => if hour < 12 { "AM" } else { "PM" }.to_owned(),
        ('X', n) => utc_or(at, || iso_offset(at, n)),
        ('x', n) => iso_offset(at, n),
        ('Z', 1..=3) => iso_offset(at, 4),
        ('Z', 4) => gmt(at, true),
        ('Z', _) => utc_or(at, || iso_offset(at, 5)),
        ('z', 4) => gmt(at, true),
        ('z', _) => {
            let info = at.time_zone().to_offset_info(at.timestamp());
            let abbreviation = info.abbreviation();
            if !abbreviation.is_empty() && abbreviation.chars().all(|c| c.is_ascii_alphabetic()) {
                abbreviation.to_owned()
            } else {
                gmt(at, false)
            }
        }
        // `compile` admits no other letter.
        _ => String::new(),
    }
}

/// `at`'s offset from UTC: its sign, and its hours, minutes and seconds.
fn offset_parts(at: &jiff::Zoned) -> (char, i32, i32, i32) {
    let total = at.offset().seconds();
    let sign = if total < 0 { '-' } else { '+' };
    let abs = total.unsigned_abs() as i32;
    (sign, abs / 3600, abs / 60 % 60, abs % 60)
}

/// `Z` at UTC, for `X` and `ZZZZZ`; otherwise what `offset` draws.
fn utc_or(at: &jiff::Zoned, offset: impl FnOnce() -> String) -> String {
    if at.offset().seconds() == 0 { "Z".to_owned() } else { offset() }
}

/// An ISO 8601 offset, as TR35's `x` draws it at `count`: `+05`/`+0530`, `+0530`, `+05:30`, and
/// the basic and extended forms with seconds when the offset has them.
fn iso_offset(at: &jiff::Zoned, count: usize) -> String {
    let (sign, h, m, sec) = offset_parts(at);
    match count {
        1 if m == 0 => format!("{sign}{h:02}"),
        1 | 2 => format!("{sign}{h:02}{m:02}"),
        3 => format!("{sign}{h:02}:{m:02}"),
        4 if sec != 0 => format!("{sign}{h:02}{m:02}{sec:02}"),
        4 => format!("{sign}{h:02}{m:02}"),
        _ if sec != 0 => format!("{sign}{h:02}:{m:02}:{sec:02}"),
        _ => format!("{sign}{h:02}:{m:02}"),
    }
}

/// TR35's localized GMT format: `GMT` at UTC, `GMT-07:00` long, `GMT-7` and `GMT+5:30` short.
fn gmt(at: &jiff::Zoned, long: bool) -> String {
    let (sign, h, m, sec) = offset_parts(at);
    if h == 0 && m == 0 && sec == 0 {
        return "GMT".to_owned();
    }
    let seconds = if sec != 0 { format!(":{sec:02}") } else { String::new() };
    if long {
        format!("GMT{sign}{h:02}:{m:02}{seconds}")
    } else if m != 0 || sec != 0 {
        format!("GMT{sign}{h}:{m:02}{seconds}")
    } else {
        format!("GMT{sign}{h}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn at(text: &str) -> jiff::Zoned {
        text.parse().unwrap()
    }

    /// Thursday 29 October 2026, 14:05:09 in Dubai.
    fn thursday() -> jiff::Zoned {
        at("2026-10-29T14:05:09[Asia/Dubai]")
    }

    #[test]
    fn the_patterns_people_already_have_draw_as_apple_draws_them() {
        let t = thursday();
        for (pattern, want) in [
            ("yyyy-MM-dd", "2026-10-29"),
            ("d MMMM yyyy", "29 October 2026"),
            ("EEEE d MMMM", "Thursday 29 October"),
            ("EEE, MMM d", "Thu, Oct 29"),
            ("MM/dd/yy", "10/29/26"),
            ("HH:mm", "14:05"),
            ("h:mm a", "2:05 PM"),
            ("hh:mm:ss", "02:05:09"),
            ("H:m:s", "14:5:9"),
            ("EEEEE MMMMM", "T O"),
            ("yyyy-MM-dd 'at' HH:mm", "2026-10-29 at 14:05"),
            ("'o''clock'", "o'clock"),
            ("h 'o''clock' a", "2 o'clock PM"),
            ("''", "'"),
            ("— d —", "— 29 —"),
            ("y", "2026"),
            ("yyyyy", "02026"),
        ] {
            assert_eq!(format(pattern, &t).as_deref(), Ok(want), "{pattern}");
        }
    }

    #[test]
    fn midnight_and_noon_are_twelve_on_a_twelve_hour_clock() {
        assert_eq!(format("h a", &at("2026-10-29T00:30:00[UTC]")).unwrap(), "12 AM");
        assert_eq!(format("h a", &at("2026-10-29T12:30:00[UTC]")).unwrap(), "12 PM");
        assert_eq!(format("h a", &at("2026-10-29T23:30:00[UTC]")).unwrap(), "11 PM");
    }

    #[test]
    fn a_letter_this_subset_does_not_draw_is_refused_rather_than_pasted() {
        assert_eq!(check("Q"), Err(PatternError::UnknownLetter('Q')));
        assert_eq!(check("yyyy at HH"), Err(PatternError::UnknownLetter('t')));
        assert_eq!(check("%Y-%m-%d"), Err(PatternError::UnknownLetter('Y')), "strftime is not TR35");
        assert_eq!(check("ddd"), Err(PatternError::TooMany { letter: 'd', count: 3, max: 2 }));
        assert_eq!(check("'open"), Err(PatternError::OpenQuote));
        assert_eq!(check(""), Err(PatternError::Empty));
        assert_eq!(check("é — 日 :"), Ok(()), "non-ASCII letters are text");
    }

    /// ISO 8601 patterns and the stand-alone forms paste — `yyyy-MM-dd'T'HH:mm:ssXXX` is what a
    /// log line or an API wants — drawn as TR35 says (UTS #35, "Zone" and "Month", "Week Day").
    #[test]
    fn the_zone_offset_and_stand_alone_letters_draw_iso_patterns() {
        let dubai = thursday();
        let la = at("2026-10-29T03:05:09[America/Los_Angeles]");
        let utc = at("2026-10-29T10:05:09[UTC]");
        let kolkata = at("2026-10-29T15:35:09[Asia/Kolkata]");
        // New York kept local mean time, −4:56:02, until 1883: an offset with seconds.
        let lmt = at("1850-01-01T12:00:00[America/New_York]");
        for (moment, pattern, want) in [
            (&dubai, "yyyy-MM-dd'T'HH:mm:ssXXX", "2026-10-29T14:05:09+04:00"),
            (&utc, "yyyy-MM-dd'T'HH:mm:ssXXX", "2026-10-29T10:05:09Z"),
            (&utc, "yyyy-MM-dd'T'HH:mm:ssxxx", "2026-10-29T10:05:09+00:00"),
            (&la, "yyyy-MM-dd HH:mm Z", "2026-10-29 03:05 -0700"),
            (&la, "X|XX|XXX|XXXX|XXXXX", "-07|-0700|-07:00|-0700|-07:00"),
            (&la, "x|xx|xxx|xxxx|xxxxx", "-07|-0700|-07:00|-0700|-07:00"),
            (&utc, "X|XX|XXX|XXXX|XXXXX", "Z|Z|Z|Z|Z"),
            (&utc, "x|xx|xxx|xxxx|xxxxx", "+00|+0000|+00:00|+0000|+00:00"),
            (&kolkata, "X|x|XX|XXX", "+0530|+0530|+0530|+05:30"),
            (&lmt, "X|XX|XXX|XXXX|XXXXX", "-0456|-0456|-04:56|-045602|-04:56:02"),
            (&lmt, "Z|ZZZZ|ZZZZZ", "-045602|GMT-04:56:02|-04:56:02"),
            (&la, "Z|ZZ|ZZZ|ZZZZ|ZZZZZ", "-0700|-0700|-0700|GMT-07:00|-07:00"),
            (&utc, "Z|ZZZZ|ZZZZZ", "+0000|GMT|Z"),
            (&la, "z|zz|zzz|zzzz", "PDT|PDT|PDT|GMT-07:00"),
            (&kolkata, "z|zzzz", "IST|GMT+05:30"),
            (&utc, "z|zzzz", "UTC|GMT"),
            // Dubai's abbreviation in the time zone database is `+04`, a number: TR35's fallback.
            (&dubai, "z|zzzz", "GMT+4|GMT+04:00"),
            (&kolkata, "'GMT'x", "GMT+0530"),
            (&dubai, "L|LL|LLL|LLLL|LLLLL", "10|10|Oct|October|O"),
            // `c` is the ISO weekday number, Monday 1 — CLDR's own default first day (territory 001).
            (&dubai, "c|cc|ccc|cccc|ccccc", "4|4|Thu|Thursday|T"),
        ] {
            assert_eq!(format(pattern, moment).as_deref(), Ok(want), "{pattern} at {moment}");
        }
        assert_eq!(check("XXXXXX"), Err(PatternError::TooMany { letter: 'X', count: 6, max: 5 }));
        assert_eq!(check("zzzzz"), Err(PatternError::TooMany { letter: 'z', count: 5, max: 4 }));
    }

    /// Zones whose offsets are whole hours, half hours, quarter hours, negative, past +12, and with
    /// daylight saving on either side of the year.
    const ZONES: &[&str] = &[
        "UTC",
        "America/Los_Angeles",
        "America/New_York",
        "America/St_Johns",
        "America/Sao_Paulo",
        "Europe/London",
        "Europe/Berlin",
        "Asia/Dubai",
        "Asia/Kolkata",
        "Asia/Kathmandu",
        "Asia/Tokyo",
        "Australia/Adelaide",
        "Pacific/Chatham",
        "Pacific/Kiritimati",
        // Offsets with seconds: Monrovia kept −0:44:30 until 1972, after the epoch; Amsterdam
        // +0:19:32 until 1937; Dublin −0:25:21 until 1916.
        "Africa/Monrovia",
        "Europe/Amsterdam",
        "Europe/Dublin",
        // Half an hour behind, and a day skipped across the date line (Apia, 2011).
        "America/Caracas",
        "Pacific/Apia",
    ];

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(2_000))]

        /// Against the formatter that exists: jiff's `strftime`, wherever the two languages say the
        /// same thing. Any moment from 1600 to 2100 — local mean time, offsets with seconds, years
        /// before the epoch — any of [`ZONES`].
        #[test]
        fn the_fields_strftime_also_draws_agree_with_it(secs in -11_676_096_000i64..4_102_444_800i64, zone in 0usize..ZONES.len()) {
            let tz = jiff::tz::TimeZone::get(ZONES[zone]).unwrap();
            let moment = jiff::Timestamp::from_second(secs).unwrap().to_zoned(tz);
            let theirs = |spec: &str| moment.strftime(spec).to_string();
            let iso_z = |extended: &str| if moment.offset().seconds() == 0 { "Z".to_owned() } else { extended.to_owned() };
            for (ours, spec) in [
                ("yyyy-MM-dd'T'HH:mm:ss", "%Y-%m-%dT%H:%M:%S"),
                ("MMM LLL MMMM LLLL", "%b %b %B %B"),
                ("EEE ccc EEEE cccc", "%a %a %A %A"),
                ("c", "%u"),
                ("hh a", "%I %p"),
                ("Z", "%z"),
                ("xxxx", "%z"),
                ("xxxxx", "%:z"),
            ] {
                prop_assert_eq!(format(ours, &moment).unwrap(), theirs(spec), "{} against {}", ours, spec);
            }
            prop_assert_eq!(format("XXXX", &moment).unwrap(), iso_z(&theirs("%z")));
            prop_assert_eq!(format("XXXXX", &moment).unwrap(), iso_z(&theirs("%:z")));
            prop_assert_eq!(format("ZZZZZ", &moment).unwrap(), iso_z(&theirs("%:z")));
            if moment.offset().seconds() % 60 == 0 {
                prop_assert_eq!(format("xx", &moment).unwrap(), theirs("%z"));
                prop_assert_eq!(format("xxx", &moment).unwrap(), theirs("%:z"));
                prop_assert_eq!(format("XXX", &moment).unwrap(), iso_z(&theirs("%:z")));
            }
            let abbreviation = theirs("%Z");
            let short = format("z", &moment).unwrap();
            if abbreviation.chars().all(|c| c.is_ascii_alphabetic()) {
                prop_assert_eq!(short, abbreviation);
            } else {
                prop_assert!(short.starts_with("GMT"), "{} for {}", short, abbreviation);
            }
        }

        #[test]
        fn any_pattern_is_drawn_or_refused_and_never_panics(pattern in ".{0,40}", secs in -2_000_000_000i64..4_000_000_000i64) {
            let Ok(ts) = jiff::Timestamp::from_second(secs) else { return Ok(()) };
            let moment = ts.to_zoned(jiff::tz::TimeZone::UTC);
            let drawn = format(&pattern, &moment);
            prop_assert_eq!(drawn.is_ok(), check(&pattern).is_ok());
        }

        #[test]
        fn a_pattern_with_no_letters_is_its_own_text(text in "[0-9 :/.,\\-—éü]{1,30}") {
            prop_assert_eq!(format(&text, &thursday()).unwrap(), text);
        }
    }
}
