//! Answers in the field: the one row above the results that says what the query *means*.
//!
//! `100 USD to AED`, `100 divided by 12`, `3pm PST in Dubai`, `days until christmas`,
//! `weather in new york` — the owner's demo script (design `2026-10-27-dibs-next-design.md`,
//! G1). Each is a **grammar**: an explicit, whole-query pattern with its own NEVER and ALWAYS
//! corpora, in the shape `actions/calc.rs` established. That module is the first grammar here and
//! is asked first, unchanged; everything below it extends its philosophy rather than replacing it.
//!
//! ## The rule this module inherits
//!
//! **A row that hijacks a search is worse than no row.** The failure is asymmetric: a missed
//! answer costs a keystroke, a stolen query costs the user the clip they were looking for. So
//! every grammar matches the *whole* query or nothing, returns `None` by default, and keeps a
//! corpus of strings it must never claim — `PST file`, `time machine`, `weather app`,
//! `aed invoice`, a phone number, a date inside a sentence. [`tests::NEVER_AN_ANSWER`] is the
//! router-wide one, and it includes every entry of calc's own negative corpus but two, each
//! named with the grammar that now answers it.
//!
//! ## Why a router of grammars, not a general parser
//!
//! A general parser (fend, `rink`, a model) answers anything it can read, and it can read
//! almost anything: fend-core answers `1-800-555-1234` with −2588 and `2026-09-17` with 2000
//! (measured, 2026-10-27, on the EC2 builder). The gates that keep calc honest would have to be
//! rebuilt in front of it, at 0.9 MB of binary for the privilege. A grammar is a small,
//! readable claim about one kind of question, and its refusals are as deliberate as its answers.
//!
//! ## Order
//!
//! Cheapest and most certain first: calc, then arithmetic in words, then currency (which must
//! come after calc so `50 pounds in kg` stays a mass), time zones, dates, weather. The first
//! grammar that claims the query answers it; none of them overlap by construction, and
//! [`tests::no_query_in_any_always_corpus_is_claimed_by_an_earlier_grammar`] keeps it so.
//!
//! ## Nothing typed leaves the Mac
//!
//! Two grammars need the network, and neither sends the query. Currency fetches the whole day's
//! rate table from Frankfurter, at most once a day, and converts locally ([`rates`]); weather
//! sends the rounded coordinates of a bundled city to Open-Meteo, at most every fifteen minutes
//! per city ([`weather`]). Both sit behind `answers.live`, off by default; while it is off a
//! matching query shows a row that offers to turn it on, rather than nothing ([`live`]).
//!
//! ## For Ask
//!
//! The same grammars are Ask's `calculate`, `convert` and `time_in` tools ([`ask`]): offline, and
//! for currency only through [`live`] while `answers.live` is on, so a tool can never make the
//! Mac fetch what the field would not.

pub mod ask;
pub mod currency;
pub mod dates;
pub mod geo;
pub mod live;
pub mod rates;
pub mod time;
pub mod weather;
pub mod words;
pub mod zones;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// What turning live answers on fetches, both halves, in the words every offer row uses — the one
/// switch turns on both, so each offer says what both send (the re-check, 2026-10-27). The
/// panel's confirmation shows it as the offer sends it, so there is one copy of the sentence.
pub const WHAT_LIVE_ANSWERS_FETCH: &str = "From Frankfurter: the whole rate table, once a day — nothing you type. \
     From Open-Meteo: the rounded coordinates of a city you ask about.";

/// Queries longer than this are not questions — calc's own bound, for calc's reason: it is what
/// makes a multi-megabyte paste an O(1) refusal here too.
pub const MAX_QUERY_BYTES: usize = crate::actions::calc::MAX_QUERY_BYTES;

/// One answer, in the forms the row needs.
///
/// Crosses IPC, so it is generated (ts-rs) rather than mirrored by hand.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct Answer {
    /// The query this answers, trimmed. The row shows an answer only while it is the query in
    /// the field, so a reply that lands after another keystroke is never drawn — or pasted —
    /// under a query it does not answer (the re-check's `2+2` → `2+20` race).
    pub query: String,
    pub kind: AnswerKind,
    /// The question as the grammar read it — the row's left half: `100 USD → AED`,
    /// `3:00 PM Pacific time → Dubai`. Not the raw query: what the grammar *understood* is the
    /// thing a user needs to check, which is why `PST` comes back as "Pacific time".
    pub expression: String,
    /// The answer — the row's right half, and its emphasis: `367.25 AED`.
    pub text: String,
    /// What ↵ pastes and ⌘C copies: `367.25`. Often shorter than `text` — a number pasted into
    /// a spreadsheet must not carry its unit — and empty when there is nothing to paste yet
    /// ([`Answer::pending`], [`Answer::needs_live`]).
    pub value_to_paste: String,
    /// The interpretation and the provenance: `1 USD = 3.6725 AED · Rates 27 Oct · Frankfurter`,
    /// `PST read as Pacific time (PDT now)`. Never empty: an answer with no subtitle has hidden
    /// either what it assumed or where it came from.
    pub subtitle: String,
    /// A network grammar matched while `answers.live` is off. The row is an offer — ↵ opens a
    /// confirmation whose "Turn on" (or ⌘↵) turns live answers on — and `text` says so.
    pub needs_live: bool,
    /// The answer is being fetched. The row is drawn now, so the list does not jump when it
    /// arrives; `answers:ready` says when to ask again.
    pub pending: bool,
    /// ↵ fetches this answer (a forecast) rather than pasting it: nothing was fetched while the
    /// query was being typed, or the city may be the start of a longer name (`weather san…`).
    pub fetch_on_enter: bool,
}

/// Which grammar answered, for the row's glyph.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub enum AnswerKind {
    Calculation,
    Conversion,
    Currency,
    Time,
    Date,
    Weather,
}

impl Answer {
    /// An answer that is final: nothing pending, nothing to turn on.
    pub(crate) fn ready(
        kind: AnswerKind,
        expression: impl Into<String>,
        text: impl Into<String>,
        value_to_paste: impl Into<String>,
        subtitle: impl Into<String>,
    ) -> Self {
        Self {
            query: String::new(),
            kind,
            expression: expression.into(),
            text: text.into(),
            value_to_paste: value_to_paste.into(),
            subtitle: subtitle.into(),
            needs_live: false,
            pending: false,
            fetch_on_enter: false,
        }
    }
}

/// What the grammars need from the world, passed in so each one is a pure function of the query
/// and this — and so every test can say what day it is.
#[derive(Debug, Clone)]
pub struct Env {
    /// Now, in the Mac's own time zone.
    pub now: jiff::Zoned,
    /// Where the Mac is: the country of its time zone (`Asia/Dubai` → `AE`). Decides the
    /// readings that depend on place — `IST`, `CST`, `$`, `¥`, "rupees", Thanksgiving.
    pub place: Option<String>,
    /// The user's locale region (`en-US` → `US`). Decides the readings that are preferences —
    /// °F and the 12-hour clock — which follow the language a user chose rather than the city
    /// they are in.
    pub locale: Option<String>,
    /// The webview's own answer to "12-hour clock?", when it had one (`Intl`'s `hourCycle`).
    pub hour12: Option<bool>,
}

/// Regions whose clocks read 12-hour by default, when the webview did not say.
const TWELVE_HOUR_REGIONS: &[&str] = &[
    "US", "CA", "AU", "NZ", "IN", "PK", "BD", "PH", "EG", "SA", "AE", "JO", "MY", "CO",
];

/// Where temperatures are Fahrenheit.
const FAHRENHEIT_REGIONS: &[&str] = &["US", "LR", "MM", "BS", "BZ", "KY", "PW", "FM", "MH"];

impl Env {
    /// The Mac's environment now: its clock and zone, and the country the zone is in.
    pub fn current(locale: Option<&str>, hour12: Option<bool>) -> Self {
        let now = jiff::Zoned::now();
        let place = now
            .time_zone()
            .iana_name()
            .and_then(geo::country_of_zone)
            .map(str::to_owned);
        Self {
            now,
            place,
            locale: locale.and_then(locale_region),
            hour12,
        }
    }

    /// The region a place-dependent reading follows: where the Mac is, else its locale.
    pub fn region(&self) -> Option<&str> {
        self.place.as_deref().or(self.locale.as_deref())
    }

    /// The region a preference follows: the locale, else where the Mac is.
    fn preference_region(&self) -> Option<&str> {
        self.locale.as_deref().or(self.place.as_deref())
    }

    /// Whether to write `2:00 PM` rather than `14:00` when the query did not show a style.
    pub fn hour12(&self) -> bool {
        self.hour12.unwrap_or_else(|| {
            self.preference_region()
                .is_some_and(|r| TWELVE_HOUR_REGIONS.contains(&r))
        })
    }

    /// Whether a temperature leads in °F.
    pub fn fahrenheit(&self) -> bool {
        self.preference_region()
            .is_some_and(|r| FAHRENHEIT_REGIONS.contains(&r))
    }
}

/// `en-US` → `US`, `zh-Hans-CN` → `CN`, `en_GB.UTF-8` → `GB`; `None` for a bare language.
pub fn locale_region(locale: &str) -> Option<String> {
    let tag = locale.split(['.', '@']).next()?;
    tag.split(['-', '_'])
        .skip(1)
        .find(|part| part.len() == 2 && part.bytes().all(|b| b.is_ascii_alphabetic()))
        .map(str::to_ascii_uppercase)
}

/// What the router decided. Network grammars hand back what they need rather than an answer,
/// because whether one can be given — and from which cache — is [`live`]'s business, not a
/// grammar's.
#[derive(Debug, Clone, PartialEq)]
pub enum Intent {
    Ready(Answer),
    Currency(currency::Conversion),
    Weather(weather::Request),
}

/// The router: ask each grammar in turn, and let the first that claims the query answer it.
///
/// Pure, and fast by construction — every grammar is a few string scans over at most
/// [`MAX_QUERY_BYTES`], and the city table is indexed once ([`geo`]). `None` is the ordinary
/// answer, as it is in calc.
pub fn route(query: &str, env: &Env) -> Option<Intent> {
    let query = query.trim();
    if query.is_empty() || query.len() > MAX_QUERY_BYTES {
        return None;
    }
    route_trimmed(query, env).map(|intent| match intent {
        Intent::Ready(answer) => Intent::Ready(Answer { query: query.to_owned(), ..answer }),
        other => other,
    })
}

fn route_trimmed(query: &str, env: &Env) -> Option<Intent> {
    if let Some(answer) = calculation(query) {
        return Some(Intent::Ready(answer));
    }
    if let Some(answer) = words::answer(query) {
        return Some(Intent::Ready(answer));
    }
    if let Some(conversion) = currency::parse(query, env) {
        return Some(Intent::Currency(conversion));
    }
    if let Some(answer) = time::answer(query, env) {
        return Some(Intent::Ready(answer));
    }
    if let Some(answer) = dates::answer(query, env) {
        return Some(Intent::Ready(answer));
    }
    if let Some(request) = weather::parse(query, env) {
        return Some(Intent::Weather(request));
    }
    None
}

/// calc, as an [`Answer`]: the first grammar, and the one every other is measured against.
fn calculation(query: &str) -> Option<Answer> {
    let calc = crate::actions::calc::evaluate(query)?;
    // calc's explanation names the rule ("Arithmetic", "15% of 340", "kg → lb"); an arrow means
    // it converted something.
    let kind = if calc.explanation.contains('→') {
        AnswerKind::Conversion
    } else {
        AnswerKind::Calculation
    };
    Some(Answer::ready(kind, query, calc.display, calc.copy, calc.explanation))
}

/// A query lowered, with runs of whitespace collapsed and a trailing `?` dropped — the form
/// every word grammar matches against. `What time is it in Tokyo?` and `what time is it in
/// tokyo` are one question.
pub(crate) fn normalise(query: &str) -> String {
    let trimmed = query.trim().trim_end_matches('?').trim_end();
    trimmed
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// `1,234.56`-style money: two decimals, grouped for the row; ungrouped for the paste. Values
/// under one keep four significant digits instead, because `0.00` is not what 1 IDR is in USD.
pub(crate) fn money(value: f64) -> (String, String) {
    use crate::actions::calc::{group, significant};
    if value != 0.0 && value.abs() < 1.0 {
        let digits = significant(value, 4);
        return (digits.clone(), digits);
    }
    let fixed = format!("{value:.2}");
    let fixed = if fixed == "-0.00" { "0.00".to_owned() } else { fixed };
    (group(&fixed), fixed)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A fixed environment: Tuesday 27 October 2026, 10:00 in Dubai, an `en-US` locale.
    ///
    /// The day the stream was built, deliberately. Pacific time is still on daylight time until
    /// 1 November, which is what makes `3pm PST in Dubai` a test of the DST rule rather than of
    /// a fixed offset; Christmas is 59 days away.
    pub(crate) fn env() -> Env {
        env_at("2026-10-27T10:00:00[Asia/Dubai]")
    }

    pub(crate) fn env_at(stamp: &str) -> Env {
        let now: jiff::Zoned = stamp.parse().expect("a test timestamp");
        let place = now
            .time_zone()
            .iana_name()
            .and_then(geo::country_of_zone)
            .map(str::to_owned);
        Env {
            now,
            place,
            locale: Some("US".to_owned()),
            hour12: None,
        }
    }

    /// The router-wide negative corpus: everything a launcher sees that must produce no answer
    /// row from *any* grammar. Each grammar keeps its own as well; these are the ones that
    /// cross grammars, or that the design names.
    pub(crate) static NEVER_AN_ANSWER: &[&str] = &[
        // ── Named in the design (2026-10-27): the words that look like a grammar. ──
        "PST file",
        "time machine",
        "weather app",
        "aed invoice",
        // ── Plain numbers, phone numbers, version strings. ──
        "42",
        "100",
        "2026",
        "3.14",
        "+1 415 555 0100",
        "(415) 555-0100",
        "1-800-555-1234",
        "555-0100",
        "v2.4.1",
        "version 1.2",
        "macOS 26.7.1",
        "node 24",
        // ── Dates inside sentences, and dates on their own. ──
        "meeting at 3pm in london",
        "call mom tomorrow",
        "lunch on friday in 2 weeks with sam",
        "flight to dubai on 25 dec",
        "christmas party 2026",
        "christmas list",
        "christmas",
        "easter eggs",
        "new year resolutions",
        "today",
        "tomorrow",
        "friday",
        "next week",
        "2026-12-25",
        "25 dec",
        "dec 25",
        // ── Words a grammar uses, with nothing to answer. ──
        "time",
        "time in",
        "time zone",
        "time zones",
        "time sheet",
        "time in a bottle",
        "weather",
        "weather in",
        "weather forecast",
        "weather widget",
        "weather.com",
        "nice weather",
        "london weather",
        "days until",
        "days of our lives",
        "500 days of summer",
        "28 days later",
        "usd",
        "eur",
        "usd to aed",
        "100 usd",
        "$100",
        "€50",
        "pounds",
        "dollars to donuts",
        "100 dollars to donuts",
        "pst",
        "3pm",
        "15:00",
        "noon",
        "dubai",
        "new york",
        // ── Searches that happen to contain a place or a zone. ──
        "est. 1998",
        "ist exam results",
        "gst invoice",
        "cst-1234",
        "paris hilton",
        "london calling",
        "tokyo drift",
        "the time in between",
        "weather report template",
        "dubai mall opening hours",
        // ── Malformed or out of reach. ──
        "100 usd to",
        "100 usd to aed and eur",
        "100 xyz to usd",
        "time in narnia",
        "weather in narnia",
        "3pm pst in narnia",
        "25pm pst in dubai",
        "13pm pst in dubai",
        "3:75pm pst in dubai",
        "days until the meeting",
        "days until 31 feb",
        "sqrt of",
        "sqrt of -4",
        "square root",
    ];

    /// Calc's negative corpus entries the router *does* answer, each with the grammar that
    /// claims it. Calc still refuses them — its own test says so — and this list is the record
    /// that the router's answer is deliberate, not a regression of calc's gates.
    pub(crate) static CALC_NEVER_THE_ROUTER_ANSWERS: &[(&str, &str)] = &[
        ("100 usd in eur", "currency: the design's own example of a currency grammar"),
        ("today + 30 days", "dates: date arithmetic, which calc refused for want of a clock"),
    ];

    #[test]
    fn no_string_in_the_router_s_negative_corpus_gets_an_answer() {
        let env = env();
        for query in NEVER_AN_ANSWER {
            assert_eq!(route(query, &env), None, "{query:?} was answered");
        }
    }

    #[test]
    fn every_calc_refusal_stays_refused_except_the_two_the_router_names() {
        // Wrapping calc in more grammars must not turn a refusal there into a row here: those
        // strings were collected from what a launcher really sees. The two exceptions are the
        // grammars this module adds, and each names itself.
        let env = env();
        for query in crate::actions::calc::tests::NEVER_A_CALCULATION {
            let named = CALC_NEVER_THE_ROUTER_ANSWERS.iter().any(|(q, _)| q == query);
            let answered = route(query, &env).is_some();
            assert_eq!(answered, named, "{query:?}: answered = {answered}, named = {named}");
        }
        for (query, reason) in CALC_NEVER_THE_ROUTER_ANSWERS {
            assert!(reason.contains(':'), "{query:?} has no grammar named");
        }
    }

    #[test]
    fn the_router_s_negative_corpus_is_large_enough_to_be_one() {
        assert!(NEVER_AN_ANSWER.len() >= 80, "{} entries", NEVER_AN_ANSWER.len());
    }

    #[test]
    fn calc_is_asked_first_and_answers_as_it_always_has() {
        // The first grammar is calc, unchanged: what the retired `calc_eval` answered, `answer_query` answers.
        let env = env();
        let Some(Intent::Ready(answer)) = route("1.2kg in lb", &env) else {
            panic!("calc did not answer");
        };
        assert_eq!(answer.text, "2.6455 lb");
        assert_eq!(answer.value_to_paste, "2.64554714622");
        assert_eq!(answer.subtitle, "kg → lb");
        assert_eq!(answer.kind, AnswerKind::Conversion);
        let Some(Intent::Ready(sum)) = route("2+2", &env) else {
            panic!("calc did not answer 2+2");
        };
        assert_eq!((sum.text.as_str(), sum.kind), ("4", AnswerKind::Calculation));
    }

    #[test]
    fn a_pathological_paste_is_refused_without_being_parsed() {
        let env = env();
        assert_eq!(route(&"time in ".repeat(5_000), &env), None);
        assert_eq!(route(&"9".repeat(100_000), &env), None);
    }

    #[test]
    fn every_answer_has_a_subtitle_and_something_to_paste() {
        // An answer with no subtitle has hidden what it assumed or where it came from; one with
        // nothing to paste has a ↵ that does nothing (AGENTS.md §1.1).
        let env = env();
        let corpora = [
            words::tests::ALWAYS.iter().map(|(q, _)| *q).collect::<Vec<_>>(),
            time::tests::ALWAYS.iter().map(|(q, _)| *q).collect(),
            dates::tests::ALWAYS.iter().map(|(q, _)| *q).collect(),
        ];
        for query in corpora.iter().flatten() {
            let Some(Intent::Ready(answer)) = route(query, &env) else {
                panic!("{query:?} was not answered by the router");
            };
            assert!(!answer.subtitle.is_empty(), "{query:?} has no subtitle");
            assert!(!answer.value_to_paste.is_empty(), "{query:?} pastes nothing");
            assert!(!answer.expression.is_empty(), "{query:?} has no expression");
        }
    }

    #[test]
    fn no_query_in_any_always_corpus_is_claimed_by_an_earlier_grammar() {
        // The order is a claim: a grammar's positive corpus reaches that grammar. If calc ever
        // started answering `100 divided by 12`, or time answered a date, this says which.
        let env = env();
        for (query, _) in words::tests::ALWAYS {
            assert!(crate::actions::calc::evaluate(query).is_none(), "calc took {query:?}");
        }
        for (query, _) in currency::tests::ALWAYS {
            assert!(matches!(route(query, &env), Some(Intent::Currency(_))), "{query:?}");
        }
        for (query, _) in time::tests::ALWAYS {
            assert!(calculation(query).is_none() && words::answer(query).is_none(), "{query:?}");
            assert!(currency::parse(query, &env).is_none(), "currency took {query:?}");
        }
        for (query, _) in dates::tests::ALWAYS {
            assert!(time::answer(query, &env).is_none(), "time took {query:?}");
            assert!(currency::parse(query, &env).is_none(), "currency took {query:?}");
        }
        for query in weather::tests::ALWAYS {
            assert!(matches!(route(query, &env), Some(Intent::Weather(_))), "{query:?}");
        }
    }

    /// The design's budget: grammars run in Rust in under 2 ms (keystroke to row under 50 ms).
    /// Timing, so ignored and run on purpose — a shared builder under load is no place for a
    /// latency assertion that runs on every commit:
    ///
    /// `cargo test --lib -- --ignored answers::tests::every_offline_grammar_answers_in_under_two_milliseconds --nocapture`
    ///
    /// Measured in the debug profile (`opt-level = 1`), which is slower than the app's.
    #[test]
    #[ignore = "a timing measurement; run on purpose"]
    fn every_offline_grammar_answers_in_under_two_milliseconds() {
        let env = env();
        geo::warm();
        let mut queries: Vec<&str> = NEVER_AN_ANSWER.to_vec();
        queries.extend(words::tests::ALWAYS.iter().map(|(q, _)| *q));
        queries.extend(time::tests::ALWAYS.iter().map(|(q, _)| *q));
        queries.extend(dates::tests::ALWAYS.iter().map(|(q, _)| *q));
        queries.extend(currency::tests::ALWAYS.iter().map(|(q, _)| *q));
        queries.extend(weather::tests::ALWAYS.iter().copied());
        let mut timings: Vec<(std::time::Duration, &str)> = queries
            .iter()
            .map(|query| {
                let started = std::time::Instant::now();
                for _ in 0..20 {
                    std::hint::black_box(route(query, &env));
                }
                (started.elapsed() / 20, *query)
            })
            .collect();
        timings.sort();
        let (median, worst) = (timings[timings.len() / 2], timings[timings.len() - 1]);
        println!("{} queries · median {:?} ({:?}) · worst {:?} ({:?})", timings.len(), median.0, median.1, worst.0, worst.1);
        assert!(worst.0 < std::time::Duration::from_millis(2), "{:?} took {:?}", worst.1, worst.0);
    }

    /// Properties over generated queries, run by every `cargo test`: the router reads whatever is
    /// typed or pasted into the field, on every keystroke, so no input may panic it or keep it
    /// long. The `answers` fuzz target in `src-tauri/fuzz/` holds the same claims for longer.
    mod properties {
        use super::*;
        use proptest::prelude::*;

        /// Starts that reach each grammar's parser, so the generated tail is read by it rather
        /// than refused at the door.
        const STARTS: &[&str] = &[
            "", "time in ", "time in utc+", "3pm ", "3pm gmt+", "9:", "15:00 utc to ", "weather ",
            "weather in ", "days until ", "days since ", "friday in ", "today + ", "100 usd to ",
            "€", "100 ", "sqrt of ", "5 times ", "1 kg in ", "2026-",
        ];

        fn check(query: &str) {
            let started = std::time::Instant::now();
            let env = env();
            if let Some(Intent::Ready(answer)) = route(query, &env) {
                assert!(!answer.text.is_empty() && !answer.subtitle.is_empty(), "{query:?}: {answer:?}");
            }
            assert!(started.elapsed() < std::time::Duration::from_millis(200), "{query:?} took {:?}", started.elapsed());
        }

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(2_000))]

            #[test]
            fn no_text_at_all_panics_the_router(query in any::<String>()) {
                check(&query);
            }

            #[test]
            fn no_tail_after_a_grammar_s_start_panics_it(
                start in proptest::sample::select(STARTS),
                tail in "[0-9a-z+−:.,/ éü中€$£¥₹\u{301}]{0,12}",
            ) {
                check(&format!("{start}{tail}"));
            }
        }
    }

    #[test]
    fn the_region_comes_from_the_zone_and_the_preference_from_the_locale() {
        assert_eq!(locale_region("en-US").as_deref(), Some("US"));
        assert_eq!(locale_region("zh-Hans-CN").as_deref(), Some("CN"));
        assert_eq!(locale_region("en_GB.UTF-8").as_deref(), Some("GB"));
        assert_eq!(locale_region("en"), None);
        let env = env();
        assert_eq!(env.region(), Some("AE"), "a Mac in Dubai is in the UAE");
        assert!(env.fahrenheit(), "an en-US locale reads °F wherever it is");
        assert!(env.hour12());
        let mut uk = env.clone();
        uk.locale = Some("GB".to_owned());
        assert!(!uk.fahrenheit() && !uk.hour12());
        uk.hour12 = Some(true);
        assert!(uk.hour12(), "the webview's own answer wins");
    }

    #[test]
    fn money_has_two_decimals_and_a_small_amount_keeps_its_digits() {
        assert_eq!(money(367.25), ("367.25".to_owned(), "367.25".to_owned()));
        assert_eq!(money(1234567.891), ("1,234,567.89".to_owned(), "1234567.89".to_owned()));
        assert_eq!(money(0.00006131).0, "0.00006131");
        assert_eq!(money(-0.001).0, "-0.001");
        assert_eq!(money(0.0).0, "0.00");
    }
}
