//! The day's exchange rates: Frankfurter's whole table, kept on disk with its date.
//!
//! ## What leaves the Mac
//!
//! One GET of [`RATES_URL`] — the same URL for every user and every query, with no parameter of
//! the user's in it — at most once a day ([`RateTable::is_stale`]), and only while `answers.live`
//! is on. Every conversion is then local. That is the design's rule ("no query text ever leaves
//! the Mac") made structural: there is no code path that puts an amount or a currency pair in a
//! request, and `live::tests::a_rates_request_carries_nothing_the_user_typed` asserts the URL.
//!
//! Frankfurter (<https://frankfurter.dev>) is free, keyless and open source, publishes central
//! bank reference rates, and does not log requests. Its v2 answer, verified 2026-10-27, is an
//! array of `{date, base, quote, rate}` — 170 quotes, each with its own date, because sources
//! publish on different days (BTC was 23 Oct when AED was 27 Oct).
//!
//! ## Used offline, with its age shown
//!
//! The table is written to `answers-rates.json` in the app's data directory (no `dibs.db`
//! schema change) and read from there at launch. A table of any age answers; the row says which
//! day's rates it used ("Rates 26 Oct · Frankfurter"), because a rate silently a week old is a
//! wrong answer and a rate that says it is a week old is a useful one.

use jiff::civil::Date;
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;

/// The whole table, quoted against the US dollar. The same for everyone, every time.
pub const RATES_URL: &str = "https://api.frankfurter.dev/v2/rates?base=USD";

/// Where the table is kept, in the app's data directory.
pub const CACHE_FILE: &str = "answers-rates.json";

/// How old a table may be before it is fetched again: once a day.
pub const REFRESH_AFTER_SECONDS: i64 = 24 * 60 * 60;

/// The largest body read: the real one is ~11 KB.
pub const MAX_BODY_BYTES: usize = 512 * 1024;

/// A table with fewer quotes than this is a truncated or wrong answer, not a table.
const MIN_QUOTES: usize = 20;

/// Units per dollar a real quote falls between, with room: BTC was 1.2e-5 and IRR 1.8e6 on
/// 2026-10-27. Outside it a rate is a unit or decimal error upstream, and is dropped.
const PLAUSIBLE: std::ops::RangeInclusive<f64> = 1e-6..=1e7;

/// The share of quotes that may halve or double between two tables before the newer one is
/// refused as a broken publication ([`RateTable::parse_after`]).
const MAX_MOVED_SHARE: f64 = 0.2;

/// One quote as Frankfurter sends it, and as it is stored.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Quote {
    #[serde(default)]
    base: Option<String>,
    quote: String,
    rate: f64,
    date: String,
}

/// What `answers-rates.json` holds.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Stored {
    /// When the table was fetched, as a Unix timestamp: what "once a day" is measured from.
    fetched_at: i64,
    quotes: Vec<Quote>,
}

/// Why a conversion has no answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unconvertible {
    /// The table has no rate for this code — one Frankfurter stopped publishing.
    NoRate(String),
    /// The answer is beyond what an `f64` holds.
    TooLarge,
}

/// The rates of one fetch: units of each currency per US dollar, each with its own date.
#[derive(Debug, Clone, PartialEq)]
pub struct RateTable {
    pub fetched_at: Timestamp,
    per_dollar: HashMap<String, (f64, Date)>,
}

impl RateTable {
    /// Frankfurter's v2 body, checked: every quote against USD, every rate finite and positive,
    /// every date a date, and enough of them to be the table rather than a fragment of it.
    pub fn parse(body: &[u8], fetched_at: Timestamp) -> Result<Self, String> {
        let quotes: Vec<Quote> =
            serde_json::from_slice(body).map_err(|e| format!("Frankfurter's answer was not a rate table ({e})"))?;
        Self::from_quotes(quotes, fetched_at)
    }

    /// [`RateTable::parse`], and refused whole if it disagrees with `previous` too much to be a
    /// day's movement: more than [`MAX_MOVED_SHARE`] of the quotes both tables carry halved or
    /// doubled. Day to day, rates move by a percent or two; a table like that is a broken
    /// publication, and the last good one answers better than it would.
    pub fn parse_after(body: &[u8], fetched_at: Timestamp, previous: Option<&RateTable>) -> Result<Self, String> {
        let table = Self::parse(body, fetched_at)?;
        let Some(previous) = previous else {
            return Ok(table);
        };
        let (mut shared, mut moved) = (0usize, 0usize);
        for (code, &(rate, _)) in &table.per_dollar {
            if code == "USD" {
                continue;
            }
            if let Some(&(before, _)) = previous.per_dollar.get(code) {
                shared += 1;
                let ratio = rate / before;
                if !(0.5..=2.0).contains(&ratio) {
                    moved += 1;
                }
            }
        }
        if shared > 0 && moved as f64 > shared as f64 * MAX_MOVED_SHARE {
            return Err(format!(
                "{moved} of {shared} rates halved or doubled since the last table, which is not a day's movement"
            ));
        }
        Ok(table)
    }

    fn from_quotes(quotes: Vec<Quote>, fetched_at: Timestamp) -> Result<Self, String> {
        let mut per_dollar = HashMap::with_capacity(quotes.len() + 1);
        for quote in quotes {
            if quote.base.as_deref().is_some_and(|base| !base.eq_ignore_ascii_case("USD")) {
                return Err(format!("a rate against {} rather than USD", quote.base.unwrap_or_default()));
            }
            let code = quote.quote.to_ascii_uppercase();
            let well_formed = code.len() == 3 && code.bytes().all(|b| b.is_ascii_uppercase());
            if !well_formed || !quote.rate.is_finite() || !PLAUSIBLE.contains(&quote.rate) {
                continue;
            }
            let Ok(date) = quote.date.parse::<Date>() else {
                continue;
            };
            per_dollar.insert(code, (quote.rate, date));
        }
        if per_dollar.len() < MIN_QUOTES {
            return Err(format!("Frankfurter sent {} usable rates", per_dollar.len()));
        }
        // The base is one dollar per dollar, on the newest date in the table.
        if !per_dollar.contains_key("USD") {
            let newest = per_dollar.values().map(|&(_, d)| d).max().unwrap_or_default();
            per_dollar.insert("USD".to_owned(), (1.0, newest));
        }
        Ok(Self { fetched_at, per_dollar })
    }

    /// `amount` of `from` in `to`, the rate for one unit, and the date of the older of the two
    /// quotes — the day the answer is as good as.
    pub fn convert(&self, amount: f64, from: &str, to: &str) -> Result<(f64, f64, Date), Unconvertible> {
        let rate = |code: &str| self.per_dollar.get(code).copied().ok_or_else(|| Unconvertible::NoRate(code.to_owned()));
        let ((from_rate, from_date), (to_rate, to_date)) = (rate(from)?, rate(to)?);
        let unit = to_rate / from_rate;
        let value = amount * unit;
        if !(value.is_finite() && unit.is_finite()) {
            return Err(Unconvertible::TooLarge);
        }
        Ok((value, unit, from_date.min(to_date)))
    }

    /// Whether this table is a day old — or from the future, which a clock that ran ahead and
    /// came back leaves behind, and which would otherwise stay "fresh" for days — so the next
    /// currency question should fetch another.
    pub fn is_stale(&self, now: Timestamp) -> bool {
        let age = now.as_second() - self.fetched_at.as_second();
        !(0..REFRESH_AFTER_SECONDS).contains(&age)
    }

    pub fn has(&self, code: &str) -> bool {
        self.per_dollar.contains_key(code)
    }

    /// The table kept in `dir`, or `None` when there is none or it does not read — in which case
    /// the next currency question fetches a new one.
    pub fn load(dir: &Path) -> Option<Self> {
        let bytes = std::fs::read(dir.join(CACHE_FILE)).ok()?;
        let stored: Stored = serde_json::from_slice(&bytes)
            .map_err(|e| tracing::warn!("{CACHE_FILE} does not read, and will be fetched again: {e}"))
            .ok()?;
        let fetched_at = Timestamp::from_second(stored.fetched_at).ok()?;
        Self::from_quotes(stored.quotes, fetched_at).ok()
    }

    /// Keep the table in `dir` — owner-only, written then renamed, like every file there.
    pub fn save(&self, dir: &Path) -> Result<(), String> {
        let mut quotes: Vec<Quote> = self
            .per_dollar
            .iter()
            .map(|(code, &(rate, date))| Quote { base: None, quote: code.clone(), rate, date: date.to_string() })
            .collect();
        quotes.sort_by(|a, b| a.quote.cmp(&b.quote));
        let stored = Stored { fetched_at: self.fetched_at.as_second(), quotes };
        let json = serde_json::to_vec(&stored).map_err(|e| e.to_string())?;
        crate::private_files::create_dir_all(dir).map_err(|e| e.to_string())?;
        crate::private_files::replace(&dir.join(CACHE_FILE), &json, crate::private_files::Flush::No)
            .map(drop)
            .map_err(|e| e.to_string())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A slice of the real answer of 2026-10-27, padded with the real codes so it is a table.
    pub(crate) fn sample_body() -> String {
        let mut quotes = vec![
            r#"{"date":"2026-10-27","base":"USD","quote":"AED","rate":3.6725}"#.to_owned(),
            r#"{"date":"2026-10-27","base":"USD","quote":"EUR","rate":0.89247}"#.to_owned(),
            r#"{"date":"2026-10-27","base":"USD","quote":"GBP","rate":0.74813}"#.to_owned(),
            r#"{"date":"2026-10-27","base":"USD","quote":"INR","rate":95.05}"#.to_owned(),
            r#"{"date":"2026-10-27","base":"USD","quote":"JPY","rate":157.3}"#.to_owned(),
            r#"{"date":"2026-10-27","base":"USD","quote":"CAD","rate":1.3912}"#.to_owned(),
            r#"{"date":"2026-10-27","base":"USD","quote":"KWD","rate":0.3061}"#.to_owned(),
            r#"{"date":"2026-10-23","base":"USD","quote":"BTC","rate":0.000012272}"#.to_owned(),
            r#"{"date":"2026-10-27","base":"USD","quote":"USD","rate":1.0}"#.to_owned(),
        ];
        for (i, code) in ["AUD", "BRL", "CHF", "CNY", "CZK", "DKK", "HKD", "HUF", "IDR", "ILS", "KRW", "MXN", "MYR", "NOK", "NZD", "PHP", "PLN", "SAR", "SEK", "SGD", "THB", "TRY", "ZAR"]
            .iter()
            .enumerate()
        {
            quotes.push(format!(r#"{{"date":"2026-10-26","base":"USD","quote":"{code}","rate":{}}}"#, 1.5 + i as f64));
        }
        format!("[{}]", quotes.join(","))
    }

    fn table() -> RateTable {
        RateTable::parse(sample_body().as_bytes(), Timestamp::from_second(1_793_000_000).unwrap()).unwrap()
    }

    #[test]
    fn the_v2_answer_parses_into_a_table_against_the_dollar() {
        let table = table();
        let (value, unit, date) = table.convert(100.0, "USD", "AED").unwrap();
        assert_eq!(table.convert(1.0, "USD", "XAU"), Err(Unconvertible::NoRate("XAU".to_owned())));
        assert!((value - 367.25).abs() < 1e-9, "{value}");
        assert!((unit - 3.6725).abs() < 1e-12);
        assert_eq!(date.to_string(), "2026-10-27");
    }

    #[test]
    fn a_cross_rate_goes_through_the_dollar_and_is_as_old_as_its_older_quote() {
        let (value, _, date) = table().convert(50.0, "EUR", "GBP").unwrap();
        assert!((value - 50.0 * 0.74813 / 0.89247).abs() < 1e-9);
        assert_eq!(date.to_string(), "2026-10-27");
        let (_, _, btc) = table().convert(1.0, "USD", "BTC").unwrap();
        assert_eq!(btc.to_string(), "2026-10-23", "BTC's quote is older, and so is the answer");
    }

    #[test]
    fn anything_that_is_not_the_table_is_refused_whole() {
        let at = Timestamp::from_second(1_793_000_000).unwrap();
        for body in [
            "",
            "{}",
            "<html>rate limited</html>",
            r#"[{"date":"2026-10-27","base":"USD","quote":"AED","rate":3.6725}]"#,
            r#"[{"date":"2026-10-27","base":"EUR","quote":"AED","rate":4.1}]"#,
        ] {
            assert!(RateTable::parse(body.as_bytes(), at).is_err(), "{body:?} was accepted");
        }
        // A quote that is wrong on its own is dropped, and the rest of the table stands.
        let body = sample_body().replacen("3.6725", "-1", 1);
        let table = RateTable::parse(body.as_bytes(), at).unwrap();
        assert!(!table.has("AED") && table.has("EUR"));
    }

    #[test]
    fn the_table_survives_a_round_trip_through_the_data_directory() {
        let dir = tempfile::tempdir().unwrap();
        let table = table();
        table.save(dir.path()).unwrap();
        assert_eq!(RateTable::load(dir.path()), Some(table));
        // A file that does not read is no table, not a crash.
        std::fs::write(dir.path().join(CACHE_FILE), b"not json").unwrap();
        assert_eq!(RateTable::load(dir.path()), None);
    }

    #[test]
    fn a_rate_outside_any_plausible_band_is_dropped() {
        // 1e-6 to 1e7 units per dollar holds every real quote with room (BTC 1.2e-5, IRR 1.8e6
        // on 2026-10-27); a rate outside it is a unit or decimal error upstream, and converting
        // with it would be a confident wrong answer.
        let at = Timestamp::from_second(1_793_000_000).unwrap();
        let body = sample_body().replacen("3.6725", "3.6725e9", 1).replacen("0.89247", "8.9e-9", 1);
        let table = RateTable::parse(body.as_bytes(), at).unwrap();
        assert!(!table.has("AED") && !table.has("EUR") && table.has("GBP"));
    }

    #[test]
    fn a_table_that_moved_too_far_from_the_last_one_is_refused_whole() {
        // Day to day, rates move by a percent or two. A table in which a fifth of the quotes
        // halved or doubled is a broken publication, and the last good table answers better.
        let at = Timestamp::from_second(1_793_000_000).unwrap();
        let previous = table();
        let mut quotes: Vec<serde_json::Value> = serde_json::from_str(&sample_body()).unwrap();
        for quote in quotes.iter_mut().filter(|q| q["quote"] != "USD") {
            let rate = quote["rate"].as_f64().unwrap();
            quote["rate"] = serde_json::json!(rate * 10.0);
        }
        let tenfold = serde_json::to_string(&quotes).unwrap();
        assert!(RateTable::parse_after(tenfold.as_bytes(), at, Some(&previous)).is_err());
        // One currency moving a lot is news, not a fault.
        let one = sample_body().replacen("95.05", "190.1", 1);
        assert!(RateTable::parse_after(one.as_bytes(), at, Some(&previous)).is_ok());
    }

    #[test]
    fn a_table_fetched_in_the_future_is_stale() {
        // A clock that ran ahead and came back would otherwise keep a table "fresh" for days.
        let table = table();
        let earlier = Timestamp::from_second(table.fetched_at.as_second() - 3_600).unwrap();
        assert!(table.is_stale(earlier));
    }

    #[test]
    fn a_table_is_stale_a_day_after_it_was_fetched() {
        let table = table();
        let fetched = table.fetched_at.as_second();
        assert!(!table.is_stale(Timestamp::from_second(fetched + REFRESH_AFTER_SECONDS - 1).unwrap()));
        assert!(table.is_stale(Timestamp::from_second(fetched + REFRESH_AFTER_SECONDS).unwrap()));
    }
}
