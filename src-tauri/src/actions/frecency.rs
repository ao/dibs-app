//! Frecency — the third factor in spec §9's `fuzzy × typeAffinity × frecency`.
//!
//! ## The seam, and why it is a trait
//!
//! Ranking needs to know how often and how recently an action was used, which is
//! the only part of the ⌘K panel that needs to survive a restart. Everything else
//! in `actions/` is a pure function.
//!
//! So persistence goes behind [`FrecencyStore`] with two implementations:
//! [`InMemoryFrecency`] for tests and for a first run, and [`SqliteFrecency`] for
//! real use. That is not architecture for its own sake — it is what lets
//! [`factor`]'s decay curve be tested at simulated timestamps years apart without
//! a database, and it is what makes `ranking`'s tests deterministic.
//!
//! ## No migration was needed
//!
//! `store/migrations.rs` migration 1 already creates the table this uses:
//!
//! ```sql
//! CREATE TABLE action_usage (
//!     action_id TEXT NOT NULL,
//!     clip_kind TEXT NOT NULL DEFAULT '',
//!     count     INTEGER NOT NULL DEFAULT 0,
//!     used_at   TEXT NOT NULL,
//!     PRIMARY KEY (action_id, clip_kind)
//! );
//! ```
//!
//! …with the comment "Frecency for the M3 action panel. Created now, in the same
//! migration as `clips`, so M1 and M2 never need a schema change just to record
//! usage." This module uses exactly that shape, so nothing in the orchestrator's
//! append-only migration file has to change.
//!
//! ## Per-kind, as the spec says
//!
//! The bucket key is `(action_id, clip_kind)`, so "I always pretty-print JSON" and
//! "I always uppercase text" are learned separately. One consequence is worth
//! naming: usage learned on `Text` clips does not boost the same action on a
//! `Json` clip, so learning is per-kind and therefore slower than a single global
//! counter would be. That is the spec's formula and it is the right trade — a
//! global counter would put "Base64 encode" above "Pretty-print JSON" on a JSON
//! clip purely because the user encodes a lot of text.

use crate::contracts::ClipKind;
use crate::store::Store;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// How long it takes a use to lose half its weight.
///
/// Two weeks, not Firefox's month: an action panel is a working-habit tool, and
/// what you were doing a month ago is a poor predictor of what you are doing now.
/// Short enough to follow a change of project, long enough to survive a holiday.
pub const HALF_LIFE_DAYS: f64 = 14.0;

/// How much a fresh, heavily-used action can multiply its score by.
///
/// Capped, and capped low. Frecency is a tiebreak among things that already match
/// the query and already apply to the clip — if it could dominate, the panel would
/// stop responding to what the user typed, which is the specific way learned
/// rankings become infuriating.
pub const FRECENCY_MAX: f64 = 4.0;

/// How much one use is worth before decay, through `ln(1 + count)`.
///
/// Logarithmic rather than linear so the hundredth use is not a hundred times the
/// first: the interesting signal is "have you used this at all", and after that
/// it saturates.
pub const FRECENCY_WEIGHT: f64 = 1.0;

/// One row of the usage table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Usage {
    pub count: u32,
    pub last_used_at: SystemTime,
}

/// Why writing usage failed.
///
/// A `String` rather than a `rusqlite::Error`, so the trait — and therefore the
/// in-memory fake and any future backend — does not depend on SQLite. The detail
/// is preserved in the message; nothing branches on it.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FrecencyError {
    #[error("could not record action usage: {0}")]
    Storage(String),
}

/// The `clip_kind` column's value for a given context.
///
/// `""` for a query or global action, matching the column's `DEFAULT ''`. A
/// function rather than an inline `map_or` so the read and the write can never
/// disagree about the key — which would look like frecency simply not working.
pub fn bucket(kind: Option<ClipKind>) -> &'static str {
    kind.map_or("", |k| k.as_str())
}

/// Where usage counts live.
pub trait FrecencyStore: Send + Sync {
    /// Record one use of `action_id` on a clip of `kind` at `at`.
    ///
    /// Takes the time rather than calling `SystemTime::now()` so the decay curve
    /// is testable, and so a replayed action records the time it happened.
    fn record(
        &self,
        action_id: &str,
        kind: Option<ClipKind>,
        at: SystemTime,
    ) -> Result<(), FrecencyError>;

    /// Every recorded action for one bucket, keyed by action id.
    ///
    /// The whole bucket in one call rather than a lookup per candidate: ranking
    /// scores ~25 actions on every keystroke, and 25 SQL queries per keystroke is
    /// a design that only looks fine on an empty database.
    ///
    /// Infallible by design. A read failure degrades to "nothing learned yet",
    /// because a ⌘K panel that refuses to open because the usage table is
    /// unreadable is far worse than one that has forgotten your habits.
    fn usage(&self, kind: Option<ClipKind>) -> HashMap<String, Usage>;
}

/// The frecency multiplier for one action.
///
/// ```text
/// factor = 1 + min(FRECENCY_MAX - 1, FRECENCY_WEIGHT · ln(1 + count) · 0.5^(age_days / HALF_LIFE_DAYS))
/// ```
///
/// The properties that matter, each pinned by a test:
///
/// * **Never used is exactly `1.0`** — a neutral multiplier. An unused action must
///   be ranked purely on how well it matches, not penalised for being new.
/// * **Monotone in count and in recency**, so the ranking cannot reward you for
///   using something less.
/// * **Bounded above by [`FRECENCY_MAX`]**, so frecency can break a tie but never
///   overrule the query.
/// * **A timestamp in the future does not amplify anything.** Clocks go backwards
///   — NTP corrections, a laptop restored from a backup, a user fixing their
///   timezone — and an unclamped `0.5^negative` grows without bound, so a single
///   bad row could pin one action to the top of the panel forever.
pub fn factor(usage: Option<&Usage>, now: SystemTime) -> f64 {
    let Some(usage) = usage else { return 1.0 };

    // `duration_since` errors when `last_used_at` is in the future; treating that
    // as zero age is the clamp described above.
    let age = now
        .duration_since(usage.last_used_at)
        .unwrap_or(Duration::ZERO);
    let age_days = age.as_secs_f64() / 86_400.0;
    let decay = 0.5f64.powf(age_days / HALF_LIFE_DAYS);

    let boost = FRECENCY_WEIGHT * (1.0 + f64::from(usage.count)).ln() * decay;
    1.0 + boost.min(FRECENCY_MAX - 1.0)
}

// ─── The fake ────────────────────────────────────────────────────────────────

/// An in-memory [`FrecencyStore`].
///
/// Not only a test double: it is also the correct implementation for a context
/// with no database — the dev harness that serves fixture clips in a browser, and
/// any future ephemeral mode. That is why it is a real type rather than a
/// `#[cfg(test)]` mock.
#[derive(Debug, Default)]
pub struct InMemoryFrecency {
    /// `(bucket, action_id) -> Usage`. A `Mutex` rather than a `RwLock` because
    /// the map is tiny and contention is a human pressing keys.
    rows: Mutex<HashMap<(String, String), Usage>>,
}

impl InMemoryFrecency {
    pub fn new() -> Self {
        Self::default()
    }

    /// Seed a row directly, so a test can describe a history without replaying
    /// it one `record` call at a time.
    pub fn seed(&self, action_id: &str, kind: Option<ClipKind>, usage: Usage) {
        self.rows
            .lock()
            .expect("frecency mutex poisoned")
            .insert((bucket(kind).to_owned(), action_id.to_owned()), usage);
    }
}

impl FrecencyStore for InMemoryFrecency {
    fn record(
        &self,
        action_id: &str,
        kind: Option<ClipKind>,
        at: SystemTime,
    ) -> Result<(), FrecencyError> {
        let mut rows = self.rows.lock().expect("frecency mutex poisoned");
        let entry = rows
            .entry((bucket(kind).to_owned(), action_id.to_owned()))
            .or_insert(Usage {
                count: 0,
                last_used_at: at,
            });
        entry.count = entry.count.saturating_add(1);
        // `max` rather than assignment: recording an older use must not move the
        // recency backwards, which is what an out-of-order replay would do.
        entry.last_used_at = entry.last_used_at.max(at);
        Ok(())
    }

    fn usage(&self, kind: Option<ClipKind>) -> HashMap<String, Usage> {
        let wanted = bucket(kind);
        self.rows
            .lock()
            .expect("frecency mutex poisoned")
            .iter()
            .filter(|((b, _), _)| b == wanted)
            .map(|((_, id), usage)| (id.clone(), *usage))
            .collect()
    }
}

// ─── The real one ────────────────────────────────────────────────────────────

/// The `action_usage` table from migration 1.
pub struct SqliteFrecency {
    store: Arc<Store>,
}

impl SqliteFrecency {
    pub fn new(store: Arc<Store>) -> Self {
        Self { store }
    }
}

impl FrecencyStore for SqliteFrecency {
    fn record(
        &self,
        action_id: &str,
        kind: Option<ClipKind>,
        at: SystemTime,
    ) -> Result<(), FrecencyError> {
        // One upsert rather than a select-then-insert-or-update: the pair is the
        // primary key, so SQLite can do it atomically and two ⌘K presses in the
        // same millisecond cannot lose a count.
        //
        // `MAX(used_at, excluded.used_at)` for the same reason the in-memory
        // implementation uses `max`: recording an older use must not move the
        // recency backwards.
        self.store
            .conn()
            .execute(
                "INSERT INTO action_usage (action_id, clip_kind, count, used_at)
                 VALUES (?1, ?2, 1, ?3)
                 ON CONFLICT(action_id, clip_kind) DO UPDATE SET
                     count   = count + 1,
                     used_at = MAX(used_at, excluded.used_at)",
                rusqlite::params![action_id, bucket(kind), format_iso8601(at)],
            )
            .map_err(|e| FrecencyError::Storage(e.to_string()))?;
        Ok(())
    }

    fn usage(&self, kind: Option<ClipKind>) -> HashMap<String, Usage> {
        let conn = self.store.conn();
        let mut statement = match conn
            .prepare("SELECT action_id, count, used_at FROM action_usage WHERE clip_kind = ?1")
        {
            Ok(statement) => statement,
            Err(e) => {
                tracing::warn!("could not read action_usage: {e}");
                return HashMap::new();
            }
        };

        let rows = statement.query_map(rusqlite::params![bucket(kind)], |row| {
            let id: String = row.get(0)?;
            let count: i64 = row.get(1)?;
            let used_at: String = row.get(2)?;
            Ok((id, count, used_at))
        });

        let Ok(rows) = rows else {
            tracing::warn!("could not query action_usage");
            return HashMap::new();
        };

        rows.filter_map(|row| {
            let (id, count, used_at) = row.ok()?;
            // A row whose timestamp will not parse is skipped rather than
            // defaulted to now: defaulting would make a corrupt row the most
            // recently used action in the panel.
            let last_used_at = parse_iso8601(&used_at)?;
            Some((
                id,
                Usage {
                    count: count.clamp(0, i64::from(u32::MAX)) as u32,
                    last_used_at,
                },
            ))
        })
        .collect()
    }
}

// ─── ISO 8601, both directions ───────────────────────────────────────────────

/// The store's own formatter, under a local name.
///
/// Delegated rather than reimplemented so `action_usage.used_at` is
/// byte-identical to `clips.last_copied_at` — eviction compares those
/// lexicographically, and two timestamp formats in one database is a trap for
/// whoever writes the next query.
///
/// The coupling runs the other way too, and that is the risk worth naming: if
/// `iso8601` ever grew fractional seconds or an offset, [`parse_iso8601`] would
/// reject every row and frecency would silently stop working with no error
/// anywhere. `the_stores_timestamp_format_is_the_one_this_parser_expects` is what
/// turns that into a test failure.
fn format_iso8601(t: SystemTime) -> String {
    crate::store::clips::iso8601(t)
}

/// The inverse of [`format_iso8601`].
///
/// Hand-rolled, because the alternative is a date-time crate for one function, and
/// because the only strings this ever sees are ones Dibs wrote itself. Strict
/// about the format for exactly that reason: a string in any other shape did not
/// come from us, and guessing at it would be worse than skipping the row.
///
/// The civil-date arithmetic is Howard Hinnant's `days_from_civil`, which is exact
/// for the whole proleptic Gregorian calendar and has no branch on leap years —
/// the place a hand-written date conversion normally goes wrong.
pub fn parse_iso8601(text: &str) -> Option<SystemTime> {
    let bytes = text.as_bytes();
    // 1970-01-01T00:00:00Z — 20 bytes, fixed positions. Anything else is not ours.
    if bytes.len() != 20 || bytes[4] != b'-' || bytes[7] != b'-' || bytes[10] != b'T' {
        return None;
    }
    if bytes[13] != b':' || bytes[16] != b':' || bytes[19] != b'Z' {
        return None;
    }

    // Digits and nothing else: `i64::from_str` also takes a sign, so `T-0:00:00Z` and
    // `2026-+1-01T…` read as timestamps no writer here produces. Found by the `iso8601` fuzz
    // target, whose property is the doc's own — a string in any other shape is not ours.
    let field = |from: usize, to: usize| {
        let digits = text.get(from..to)?;
        if digits.bytes().all(|b| b.is_ascii_digit()) {
            digits.parse::<i64>().ok()
        } else {
            None
        }
    };
    let year = field(0, 4)?;
    let month = field(5, 7)?;
    let day = field(8, 10)?;
    let hour = field(11, 13)?;
    let minute = field(14, 16)?;
    let second = field(17, 19)?;

    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || !(0..=23).contains(&hour)
        // 60 for a leap second, which `iso8601` never emits but a hand-edited
        // database could contain.
        || !(0..=60).contains(&second)
        || !(0..=59).contains(&minute)
    {
        return None;
    }

    // A day the month has: `days_from_civil` would carry February 30th into March 2nd, and the
    // writer never wrote either. The month's length is the distance to the next month's first.
    let (next_year, next_month) = if month == 12 { (year + 1, 1) } else { (year, month + 1) };
    if day > days_from_civil(next_year, next_month, 1) - days_from_civil(year, month, 1) {
        return None;
    }

    let days = days_from_civil(year, month, day);
    let seconds = days * 86_400 + hour * 3_600 + minute * 60 + second;
    if seconds < 0 {
        // Pre-epoch. `SystemTime` can represent it, but nothing Dibs writes can
        // produce it, so it is data we do not trust.
        return None;
    }
    Some(UNIX_EPOCH + Duration::from_secs(seconds as u64))
}

/// Days since 1970-01-01 for a proleptic Gregorian date.
///
/// Howard Hinnant's algorithm, transcribed. It shifts the year to start in March
/// so that the leap day lands at the end, which is why there is no `if leap_year`
/// anywhere below.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = year - i64::from(month <= 2);
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400; // [0, 399]
    let day_of_year = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fixed "now", so every decay assertion is arithmetic rather than a race
    /// with the wall clock.
    fn now() -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(1_800_000_000)
    }

    fn days_ago(days: u64) -> SystemTime {
        now() - Duration::from_secs(days * 86_400)
    }

    // ── factor ───────────────────────────────────────────────────────────

    #[test]
    fn an_action_that_has_never_been_used_scores_exactly_one() {
        // Exactly 1.0, because the score is a *product*: anything else would
        // either penalise every new action or inflate every old one, and a new
        // built-in would be unreachable until the user found it some other way.
        assert_eq!(factor(None, now()), 1.0);
    }

    #[test]
    fn a_row_with_a_zero_count_is_also_neutral() {
        // The column defaults to 0, so a row can exist without a use. `ln(1) == 0`
        // makes that neutral without a special case.
        let usage = Usage {
            count: 0,
            last_used_at: now(),
        };

        assert_eq!(factor(Some(&usage), now()), 1.0);
    }

    #[test]
    fn using_something_more_ranks_it_higher_until_the_cap() {
        // Strictly increasing below [`FRECENCY_MAX`], then flat. The flat part is
        // the intended behaviour, not a bug — see
        // `the_boost_saturates_rather_than_growing_without_bound` — so the
        // monotonicity claim is only made where the cap is not what is being
        // measured.
        let scored = |count: u32| {
            factor(
                Some(&Usage {
                    count,
                    last_used_at: now(),
                }),
                now(),
            )
        };

        let below_cap: Vec<f64> = [1u32, 2, 5, 10].iter().map(|c| scored(*c)).collect();
        for pair in below_cap.windows(2) {
            assert!(pair[1] > pair[0], "not monotone in count: {below_cap:?}");
        }
        assert!(
            *below_cap.last().unwrap() < FRECENCY_MAX,
            "these counts must stay under the cap, or this measures the cap"
        );

        // Above the cap it stops rising, so a user who ran something twenty times
        // and one who ran it a thousand times get the same ordering.
        assert_eq!(scored(20), scored(1_000));
    }

    #[test]
    fn the_boost_saturates_rather_than_growing_without_bound() {
        // A logarithm plus a cap. Without the cap, an action used ten thousand
        // times would outrank whatever the user just typed.
        let heavy = factor(
            Some(&Usage {
                count: u32::MAX,
                last_used_at: now(),
            }),
            now(),
        );

        assert!(heavy <= FRECENCY_MAX, "{heavy} exceeded the cap");
        assert_eq!(heavy, FRECENCY_MAX);
    }

    #[test]
    fn ten_times_the_uses_is_worth_far_less_than_ten_times_the_boost() {
        // The point of the logarithm: "have you used this at all" is most of the
        // signal, and the rest saturates. Counts chosen to stay under the cap, so
        // this measures the curve rather than the ceiling.
        let boost = |count: u32| {
            factor(
                Some(&Usage {
                    count,
                    last_used_at: now(),
                }),
                now(),
            ) - 1.0
        };

        let one = boost(1);
        let ten = boost(10);

        assert!(ten > one, "more uses must still rank higher");
        assert!(
            ten < one * 10.0,
            "one={one} ten={ten} — this is not sublinear"
        );
        assert!(
            ten < FRECENCY_MAX - 1.0,
            "the cap must not be what limits this"
        );
    }

    #[test]
    fn a_use_loses_exactly_half_its_weight_every_half_life() {
        // The constant, asserted against the curve, so changing HALF_LIFE_DAYS
        // cannot silently change the shape of the decay.
        let boost_at = |days: u64| {
            factor(
                Some(&Usage {
                    count: 10,
                    last_used_at: days_ago(days),
                }),
                now(),
            ) - 1.0
        };

        let fresh = boost_at(0);
        let one_half_life = boost_at(HALF_LIFE_DAYS as u64);
        let two_half_lives = boost_at(HALF_LIFE_DAYS as u64 * 2);

        assert!(
            (one_half_life - fresh / 2.0).abs() < 1e-9,
            "{one_half_life}"
        );
        assert!(
            (two_half_lives - fresh / 4.0).abs() < 1e-9,
            "{two_half_lives}"
        );
    }

    #[test]
    fn a_long_forgotten_action_decays_back_to_neutral() {
        // Towards 1.0, not towards 0: an action you used a year ago should rank
        // like one you have never used, never *worse* than it. At ten years the
        // boost is smaller than an f64 can hold beside 1.0, so it is exactly
        // neutral — which is the correct limit, not a rounding accident.
        let ancient = factor(
            Some(&Usage {
                count: 1_000,
                last_used_at: days_ago(3_650),
            }),
            now(),
        );

        assert!(ancient >= 1.0, "the factor must never be a penalty");
        assert!(ancient < 1.000_001, "{ancient} has not decayed to neutral");

        // At a plausible "haven't touched it in three months" age it is still
        // measurably above neutral, so the curve is a decay and not a cliff.
        let stale = factor(
            Some(&Usage {
                count: 1_000,
                last_used_at: days_ago(90),
            }),
            now(),
        );
        assert!(stale > 1.0 && stale < 1.2, "{stale}");
    }

    #[test]
    fn a_timestamp_in_the_future_does_not_amplify_the_score() {
        // Clocks go backwards: NTP corrections, restored backups, timezone fixes.
        // `0.5^negative` grows without bound, so an unclamped age would let one
        // bad row pin an action to the top of the panel permanently.
        let future = Usage {
            count: 5,
            last_used_at: now() + Duration::from_secs(365 * 86_400),
        };

        let scored = factor(Some(&future), now());

        assert_eq!(
            scored,
            factor(
                Some(&Usage {
                    count: 5,
                    last_used_at: now()
                }),
                now()
            ),
            "a future timestamp must score as if it were now"
        );
        assert!(scored <= FRECENCY_MAX);
    }

    // ── the bucket key ───────────────────────────────────────────────────

    #[test]
    fn the_bucket_key_for_a_query_or_global_action_is_the_columns_default() {
        // The column is `DEFAULT ''`. If the read and the write disagreed on this,
        // frecency would appear to simply not work for query actions.
        assert_eq!(bucket(None), "");
        assert_eq!(bucket(Some(ClipKind::Json)), "json");
        assert_eq!(bucket(Some(ClipKind::GitSha)), "git-sha");
    }

    #[test]
    fn every_clip_kind_has_a_distinct_bucket() {
        let mut seen = std::collections::HashSet::new();
        for kind in ClipKind::ALL {
            assert!(seen.insert(bucket(Some(*kind))), "{kind:?} collided");
        }
        assert!(
            seen.insert(bucket(None)),
            "the empty bucket collided with a kind"
        );
    }

    // ── the two implementations, tested identically ──────────────────────

    /// Both stores must behave the same, so the same assertions run against
    /// both. A fake that diverges from the real thing is worse than no fake.
    fn both_stores() -> Vec<(&'static str, Box<dyn FrecencyStore>)> {
        vec![
            ("in-memory", Box::new(InMemoryFrecency::new())),
            (
                "sqlite",
                Box::new(SqliteFrecency::new(Arc::new(
                    Store::open_in_memory().unwrap(),
                ))),
            ),
        ]
    }

    #[test]
    fn recording_a_use_creates_a_row_with_a_count_of_one() {
        for (name, store) in both_stores() {
            store
                .record("json.pretty", Some(ClipKind::Json), now())
                .unwrap();

            let usage = store.usage(Some(ClipKind::Json));

            assert_eq!(
                usage.get("json.pretty"),
                Some(&Usage {
                    count: 1,
                    last_used_at: now()
                }),
                "{name}"
            );
        }
    }

    #[test]
    fn recording_the_same_action_twice_increments_rather_than_replacing() {
        for (name, store) in both_stores() {
            store
                .record("json.pretty", Some(ClipKind::Json), days_ago(3))
                .unwrap();
            store
                .record("json.pretty", Some(ClipKind::Json), now())
                .unwrap();

            let usage = store.usage(Some(ClipKind::Json));

            assert_eq!(usage["json.pretty"].count, 2, "{name}");
            assert_eq!(
                usage["json.pretty"].last_used_at,
                now(),
                "{name}: the newer use must win"
            );
        }
    }

    #[test]
    fn recording_an_older_use_does_not_move_recency_backwards() {
        // An out-of-order replay (or a clock correction between two presses) must
        // not make a frequently-used action look stale.
        for (name, store) in both_stores() {
            store
                .record("case.upper", Some(ClipKind::Text), now())
                .unwrap();
            store
                .record("case.upper", Some(ClipKind::Text), days_ago(30))
                .unwrap();

            let usage = store.usage(Some(ClipKind::Text));

            assert_eq!(usage["case.upper"].count, 2, "{name}");
            assert_eq!(usage["case.upper"].last_used_at, now(), "{name}");
        }
    }

    #[test]
    fn usage_is_scoped_to_its_bucket() {
        // The whole point of the per-kind key: `case.upper` on a Text clip must
        // not boost `case.upper` on a Json clip.
        for (name, store) in both_stores() {
            store
                .record("case.upper", Some(ClipKind::Text), now())
                .unwrap();

            assert!(
                store.usage(Some(ClipKind::Text)).contains_key("case.upper"),
                "{name}"
            );
            assert!(store.usage(Some(ClipKind::Json)).is_empty(), "{name}");
            assert!(store.usage(None).is_empty(), "{name}");
        }
    }

    #[test]
    fn a_query_action_records_into_the_empty_bucket() {
        for (name, store) in both_stores() {
            store.record("ai.ask", None, now()).unwrap();

            assert_eq!(store.usage(None)["ai.ask"].count, 1, "{name}");
            assert!(store.usage(Some(ClipKind::Text)).is_empty(), "{name}");
        }
    }

    #[test]
    fn an_empty_store_reports_no_usage_rather_than_failing() {
        for (name, store) in both_stores() {
            assert!(store.usage(Some(ClipKind::Text)).is_empty(), "{name}");
            assert!(store.usage(None).is_empty(), "{name}");
        }
    }

    #[test]
    fn usage_survives_a_reopen_of_the_sqlite_store() {
        // The only property the in-memory implementation cannot have, and the
        // reason `SqliteFrecency` exists at all.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("dibs.db");

        {
            let store = SqliteFrecency::new(Arc::new(Store::open(&path).unwrap()));
            store
                .record("json.pretty", Some(ClipKind::Json), now())
                .unwrap();
            store
                .record("json.pretty", Some(ClipKind::Json), now())
                .unwrap();
        }

        let reopened = SqliteFrecency::new(Arc::new(Store::open(&path).unwrap()));

        assert_eq!(
            reopened.usage(Some(ClipKind::Json))["json.pretty"],
            Usage {
                count: 2,
                last_used_at: now()
            }
        );
    }

    #[test]
    fn a_row_with_an_unparseable_timestamp_is_skipped_not_defaulted() {
        // Defaulting a corrupt row to "now" would make it the most recently used
        // action in the panel — the worst possible response to bad data.
        let store = Arc::new(Store::open_in_memory().unwrap());
        store
            .conn()
            .execute(
                "INSERT INTO action_usage (action_id, clip_kind, count, used_at)
                 VALUES ('bad.row', 'text', 99, 'not a timestamp'),
                        ('good.row', 'text', 1, '2027-01-01T00:00:00Z')",
                [],
            )
            .unwrap();

        let usage = SqliteFrecency::new(store).usage(Some(ClipKind::Text));

        assert!(!usage.contains_key("bad.row"));
        assert!(usage.contains_key("good.row"));
    }

    #[test]
    fn the_in_memory_store_can_be_seeded_with_a_history() {
        let store = InMemoryFrecency::new();
        store.seed(
            "json.pretty",
            Some(ClipKind::Json),
            Usage {
                count: 7,
                last_used_at: days_ago(2),
            },
        );

        assert_eq!(store.usage(Some(ClipKind::Json))["json.pretty"].count, 7);
    }

    // ── ISO 8601 ─────────────────────────────────────────────────────────

    #[test]
    fn a_signed_field_or_a_day_the_month_lacks_is_not_a_timestamp() {
        // Found by the `iso8601` fuzz target, against this parser's own claim that it accepts
        // only what `store::clips::iso8601` writes: a sign parsed as part of a number, and
        // February 30th was carried into March.
        for text in [
            "2026-01-01T-0:00:00Z",
            "2026-+1-01T00:00:00Z",
            "2026-01-+1T00:00:00Z",
            "2026-01-01T00:00:+5Z",
            "2026-02-30T00:00:00Z",
            "2025-02-29T00:00:00Z",
            "2026-04-31T00:00:00Z",
        ] {
            assert_eq!(parse_iso8601(text), None, "{text}");
        }
        // And the days that exist still read, leap day included.
        assert!(parse_iso8601("2024-02-29T23:59:59Z").is_some());
        assert!(parse_iso8601("2026-12-31T00:00:00Z").is_some());
    }

    #[test]
    fn the_stores_timestamp_format_is_the_one_this_parser_expects() {
        // `parse_iso8601` is strict about length and separator positions, and the
        // only strings it ever sees come from `store::clips::iso8601`. If that
        // formatter grew fractional seconds or an offset, every row would fail to
        // parse and frecency would stop working with no error anywhere — so the
        // shape it produces is asserted here rather than assumed.
        for seconds in [0u64, 1, 1_600_000_000, 1_800_000_000, 4_107_542_400] {
            let t = UNIX_EPOCH + Duration::from_secs(seconds);
            let formatted = crate::store::clips::iso8601(t);

            assert_eq!(formatted.len(), 20, "{formatted}");
            assert!(formatted.ends_with('Z'), "{formatted}");
            assert_eq!(parse_iso8601(&formatted), Some(t), "{formatted}");
        }
    }

    #[test]
    fn parsing_is_the_exact_inverse_of_formatting() {
        // The strongest available assertion: checked against the repository's own
        // formatter across leap years, century boundaries and month ends, rather
        // than against a table of values typed by hand.
        for seconds in [
            0u64,
            1,
            86_399,
            86_400,
            951_782_400,   // 2000-02-29, a leap day in a century year
            1_078_012_800, // 2004-02-29
            1_583_020_800, // 2020-03-01, the day after a leap day
            1_600_000_000,
            1_800_000_000,
            2_147_483_647, // the 32-bit boundary
            4_107_542_400,
        ] {
            let t = UNIX_EPOCH + Duration::from_secs(seconds);
            let formatted = format_iso8601(t);
            assert_eq!(
                parse_iso8601(&formatted),
                Some(t),
                "{formatted} did not round-trip"
            );
        }
    }

    #[test]
    fn parsing_known_instants_matches_their_epoch_seconds() {
        // A handful of absolute checks, so the round-trip test above cannot pass
        // by two mirrored bugs cancelling out.
        assert_eq!(parse_iso8601("1970-01-01T00:00:00Z"), Some(UNIX_EPOCH));
        assert_eq!(
            parse_iso8601("2020-09-13T12:26:40Z"),
            Some(UNIX_EPOCH + Duration::from_secs(1_600_000_000))
        );
        assert_eq!(
            parse_iso8601("2024-02-29T00:00:00Z"),
            Some(UNIX_EPOCH + Duration::from_secs(1_709_164_800))
        );
    }

    #[test]
    fn anything_not_in_our_own_format_is_rejected() {
        // The only strings this ever sees are ones Dibs wrote. Being lenient
        // would mean guessing at data of unknown provenance in a ranking input.
        for bad in [
            "",
            "not a timestamp",
            "2026-09-14",
            "2026-09-14T10:00:00",       // no Z
            "2026-09-14T10:00:00.000Z",  // fractional seconds
            "2026-09-14T10:00:00+01:00", // an offset
            "2026-13-01T00:00:00Z",      // month 13
            "2026-00-01T00:00:00Z",      // month 0
            "2026-09-32T00:00:00Z",      // day 32
            "2026-09-14T24:00:00Z",      // hour 24
            "2026-09-14T10:60:00Z",      // minute 60
            "1969-12-31T23:59:59Z",      // pre-epoch
            "xxxx-09-14T10:00:00Z",
        ] {
            assert_eq!(parse_iso8601(bad), None, "{bad:?} should not have parsed");
        }
    }

    /// Properties over generated timestamps, run by every `cargo test`. The `iso8601` fuzz target
    /// in `src-tauri/fuzz/` holds the same claims for longer.
    mod properties {
        use super::*;
        use proptest::prelude::*;

        proptest! {
            #[test]
            fn every_instant_the_store_writes_reads_back_as_itself(seconds in 0u64..253_402_300_800) {
                // Years 1970 to 9999, the range `iso8601` writes in its fixed width.
                let at = UNIX_EPOCH + Duration::from_secs(seconds);
                prop_assert_eq!(parse_iso8601(&crate::store::clips::iso8601(at)), Some(at));
            }

            #[test]
            fn the_factor_is_bounded_and_monotone_in_count_and_recency(
                count in 0u32..u32::MAX,
                age_days in 0u64..3_650,
                extra_age_days in 0u64..3_650,
            ) {
                let at = now() - Duration::from_secs(age_days * 86_400);
                let older_at = at - Duration::from_secs(extra_age_days * 86_400);
                let score = factor(Some(&Usage { count, last_used_at: at }), now());
                let more = factor(Some(&Usage { count: count + 1, last_used_at: at }), now());
                let older = factor(Some(&Usage { count, last_used_at: older_at }), now());

                prop_assert!((1.0..=FRECENCY_MAX).contains(&score));
                prop_assert!(more >= score, "count {count}: {more} < {score}");
                prop_assert!(older <= score, "age {age_days}+{extra_age_days}: {older} > {score}");
            }

            #[test]
            fn only_what_the_store_could_write_is_read(text in "[0-9+-]{4}-[0-9+-]{2}-[0-3+-][0-9]T[0-2+-][0-9]:[0-5+-][0-9]:[0-5+-][0-9]Z") {
                // Strict, as the doc says: anything read is something `iso8601` writes. (`:60`,
                // the one tolerated leap second, cannot be generated here.)
                if let Some(at) = parse_iso8601(&text) {
                    prop_assert_eq!(crate::store::clips::iso8601(at), text);
                }
            }
        }
    }
}
