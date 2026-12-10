//! Query latching — the exact query you typed remembers what you chose.
//!
//! ## Why the key is the literal query
//!
//! Alfred calls this "Top Result Keyword Latching", Raycast keys its frecency by
//! query, and Tuna describes it as remembering the query you used. All three bind the
//! learned choice to **the exact string the user typed**, and that is the load-bearing
//! decision rather than an implementation detail: it is what makes the second visit to
//! a query put the right row first, and it is why two or three selections are enough
//! to retrain — the evidence for one query is only ever a handful of rows, so a new
//! habit is not competing with a lifetime of global counts.
//!
//! A fuzzy, stemmed or token-based key was rejected. It looks more capable and is
//! worse: it merges the evidence for `ca` into `cal`, so the one thing a user is
//! entitled to rely on — *the same keystrokes give the same answer* — stops holding,
//! and there is no way for them to tell which of their habits taught it what. The
//! escape hatch ([`clear`]) also stops being meaningful once a row is the blurred sum
//! of a dozen queries.
//!
//! ## What this returns is a tiebreak, not a score
//!
//! [`LatchedTarget`] carries an **ordinal `rank`** and no score, and that shape is a
//! direct response to the same bug sitting open in three competitors:
//!
//! | | |
//! |---|---|
//! | Sol #315 | typing `cal` surfaces an app called "Cap" above Calendar and Calculator. `compareRankedItems` in `src/stores/ui.store.tsx` compares "has this ever been selected" *before* match score, so one historical pick outranks every exact prefix match forever. |
//! | Cerebro #313 | open since May 2017. Identical: "I type `syn` and the first result is Nextcloud… while actual Synaptic goes second." |
//! | Kunkun #131 | the maintainer's own scoring, self-described as "simplistic". Still open. |
//!
//! The lesson is that **naive learning is worse than no learning**, and it is why
//! Raycast publishes a ladder — exact alias, alias prefix, title fuzzy,
//! subtitle/keywords, and frecency *last* — rather than one blended number.
//!
//! So this module deliberately does not hand the caller anything addable. There is no
//! float on the wire: a caller decides its match tiers first and then, *within* a
//! tier, prefers the row with the lower `rank`. A row absent from the list has no
//! opinion attached to it — it is not a zero to be subtracted, because "unranked"
//! must not be arithmetically comparable to "ranked".
//! `a_single_past_choice_cannot_outrank_a_better_textual_match` is what keeps that
//! contract from quietly becoming a score again.
//!
//! ## The containment rule
//!
//! A *longer* query may inherit a shorter one's preference; a *shorter* query must
//! never inherit a longer one's. Alfred's own example: picking Calculator after typing
//! `c` retrains `c`, while `ca` still gives Calendar. Tuna states it as "single-letter
//! choices stay single-letter".
//!
//! Implemented as prefix containment — the eligible keys for query `q` are the
//! non-empty prefixes of `q`, and a more specific key always outranks a less specific
//! one regardless of how heavily the shorter one was used. Substring containment was
//! rejected: it would let a latch on `c` fire for `xyzc`, which is not the user typing
//! more of the same thing, it is a different search.
//!
//! ## What this is not
//!
//! Not [`crate::actions::frecency`]. That table is keyed `(action_id, clip_kind)` and
//! answers "what does this user do to JSON"; this one is keyed `(query, target)` and
//! answers "what does this user mean by `cal`". They share a decay curve on purpose
//! (see [`weight`]) and nothing else. Folding them into one table was considered and
//! dropped: it would need a nullable query column, and every read would have to
//! remember which rows to ignore — the kind of shared table where one caller's bug
//! silently reorders the other's panel.

use super::{Result, Store};
use rusqlite::params;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use ts_rs::TS;

/// Timestamps come from SQLite, not from Rust — the convention `conversations`
/// established and `notes` documents. One clock for every row, so two writes cannot
/// disagree about "now" because they crossed a process boundary in between.
const NOW: &str = "strftime('%Y-%m-%dT%H:%M:%fZ','now')";

/// The longest query that can carry a latch.
///
/// A search field accepts a paste, and a paste can be a megabyte. A latch keyed on a
/// megabyte of text is a row that will never be matched again, so [`normalise`]
/// truncates instead: two queries sharing a 64-character prefix collapse into one
/// latch, which for hand-typed queries is unreachable and for a pasted essay is the
/// desired outcome. Chars, not bytes, so the key cannot be cut mid-character.
pub const MAX_QUERY_CHARS: usize = 64;

/// How long a latch survives without being used.
///
/// Ninety days, chosen against the decay curve rather than by feel: at 90 days
/// `0.5^(90/14)` is about 0.011, so the row carries roughly 1% of the weight of a
/// single fresh choice and cannot change an ordering any more. Past that point it is
/// storage and a slower prefix lookup, nothing else.
pub const MAX_AGE_DAYS: u32 = 90;

/// The hard row cap, enforced after the age cutoff.
///
/// A backstop, not the primary bound — the cutoff above is what normally holds the
/// table down. A heavy user latching ten distinct queries a day fills roughly 900
/// rows inside the 90-day window, so 2,000 is about double the realistic ceiling and
/// still well under a hundred kilobytes. What it actually protects against is a script
/// or a stuck key recording thousands of one-off queries in a burst.
pub const MAX_ROWS: u32 = 2_000;

/// What a latched choice points at.
///
/// A target is `(kind, id)` rather than an id alone because the id spaces are not
/// shared — a clip id is a uuid, an app id is a bundle identifier, an action id is a
/// dotted name — and the ranker has to compare candidates *across* kinds to decide
/// what goes first in a mixed list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub enum LatchTargetKind {
    Clip,
    Note,
    App,
    Action,
    /// A saved AI conversation.
    ///
    /// "how do i ever get back to that specific Ask AI?" — the answer is that a
    /// conversation is a *thing in the list* like a clip or a note, so it is findable by
    /// typing a word from it, and therefore latchable like anything else the list holds.
    Chat,
}

impl LatchTargetKind {
    /// Every variant, so a test can assert the wire and column representations agree
    /// for all of them rather than for the ones someone remembered.
    pub const ALL: &'static [LatchTargetKind] = &[
        LatchTargetKind::Clip,
        LatchTargetKind::Note,
        LatchTargetKind::App,
        LatchTargetKind::Action,
        LatchTargetKind::Chat,
    ];

    /// The value stored in `query_latches.target_kind`. Must match the serde
    /// representation, which
    /// `the_wire_name_of_a_kind_is_the_one_stored_in_the_column` asserts — if they
    /// diverged, the front end would record under `clip` and read back nothing.
    pub fn as_str(&self) -> &'static str {
        match self {
            LatchTargetKind::Clip => "clip",
            LatchTargetKind::Note => "note",
            LatchTargetKind::App => "app",
            LatchTargetKind::Action => "action",
            LatchTargetKind::Chat => "chat",
        }
    }

    /// The inverse, for reading a row back.
    ///
    /// `None` for anything else, and the caller skips the row. A database written by a
    /// newer version of Dibs (or edited by hand) can hold a kind this binary does not know, and
    /// guessing at one would boost an arbitrary row in a list the user is looking at.
    pub fn from_wire(s: &str) -> Option<LatchTargetKind> {
        LatchTargetKind::ALL.iter().copied().find(|k| k.as_str() == s)
    }
}

/// One learned preference, in preference order.
///
/// **`rank` is a within-tier tiebreak.** Rank 1 is the row this query has most
/// recently and most often resolved to. The caller decides its match tiers first —
/// exact alias, prefix, fuzzy title, and so on — and only then uses `rank` to order
/// rows that landed in the *same* tier. Using it across tiers reproduces Sol #315
/// exactly: one historical pick jumping ahead of a better textual match, forever.
///
/// There is deliberately no score here. The decay arithmetic ([`weight`]) decides the
/// order and is then discarded, because a float on the wire is an invitation to add it
/// to a fuzzy score — and that addition is the bug, not the fix. `choiceCount` and
/// `lastChosenAt` are the evidence, for a UI that wants to explain itself or offer
/// [`clear`]; they are not weights either.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct LatchedTarget {
    /// 1 is the most-preferred target for this query. Dense, so consecutive rows
    /// differ by one and no gap can be read as a distance.
    pub rank: u32,
    /// The query this preference was learned under, normalised. Equal to the query
    /// asked about when [`LatchedTarget::exact`] is true, and one of its prefixes
    /// otherwise — which is what a UI needs to say "learned from `c`" and to point
    /// [`clear`] at the right key.
    pub latched_query: String,
    pub kind: LatchTargetKind,
    pub target_id: String,
    pub choice_count: u32,
    pub last_chosen_at: String,
    /// Whether this was learned on the query asked about rather than inherited from a
    /// shorter one. Sent rather than derived, because deriving it in the webview means
    /// reimplementing [`normalise`] there and drifting from it the first time the rule
    /// changes.
    pub exact: bool,
}

/// The stored form of a query: trimmed and lowercased.
///
/// Trimmed because a trailing space is a keystroke the user did not mean as content,
/// and lowercased because `Cal` and `cal` are the same intent — without this, holding
/// shift once would produce a second, empty-history latch and the feature would look
/// broken exactly when the user typed carefully.
///
/// Internal whitespace is **not** collapsed. `git  log` with two spaces is a different
/// query from `git log`, and quietly equating them would make the key something other
/// than what the user typed, which is the whole premise of this module.
pub fn normalise(query: &str) -> String {
    query
        .trim()
        .to_lowercase()
        .chars()
        .take(MAX_QUERY_CHARS)
        .collect()
}

/// Every non-empty prefix of a normalised query, shortest first.
///
/// These are the keys a query may inherit from, and enumerating them is the whole of
/// the containment rule: `cal` may read `c`, `ca` and `cal`, and nothing may read
/// anything longer than itself. Split on char boundaries so a multi-byte character is
/// never cut in half — a prefix of half a `🧲` is not a string.
fn prefixes(query: &str) -> Vec<String> {
    query
        .char_indices()
        .map(|(i, c)| query[..i + c.len_utf8()].to_owned())
        .collect()
}

/// The decayed weight of one latched choice. Internal to the ordering — see
/// [`LatchedTarget`] for why it does not reach the wire.
///
/// ```text
/// weight = ln(1 + choice_count) · 0.5^(age_days / HALF_LIFE_DAYS)
/// ```
///
/// The curve and the half-life are [`crate::actions::frecency`]'s, imported rather
/// than restated: two decay constants in one app would mean the ⌘K panel and the query
/// latch disagreeing about what "recent" means, and whichever one a user noticed would
/// look like the broken one.
///
/// Two deliberate differences from [`crate::actions::frecency::factor`], because that
/// function returns a *multiplier* into a product and this one does not:
///
/// * **No `1.0 +` floor.** A latch with no history is absent from the table, not
///   neutral, so there is nothing that needs to multiply out to 1.
/// * **No cap.** `FRECENCY_MAX` exists so frecency can break a tie but never overrule
///   what the user typed. Here specificity already decides between keys and the caller
///   decides the match tier, so a cap would only compress the one comparison this
///   value is for: two targets latched under the *same* query.
///
/// Age is clamped at zero for the reason frecency documents: clocks go backwards (NTP,
/// a restored backup, a timezone fix) and `0.5^negative` grows without bound, so one
/// bad row could pin a target to the top of the list permanently.
pub fn weight(choice_count: u32, age_days: f64) -> f64 {
    let age_days = age_days.max(0.0);
    let decay = 0.5f64.powf(age_days / crate::actions::frecency::HALF_LIFE_DAYS);
    (1.0 + f64::from(choice_count)).ln() * decay
}

/// Record that `query` led to `(kind, target_id)` being chosen.
///
/// `Ok(false)` when there was nothing to learn — an empty query or an empty id — so a
/// caller is not told a latch was created where none was. An empty query is
/// unlatchable on purpose, twice over: it is the state the list opens in, where the
/// design shows what the user *kept* in recency order, and it is a prefix of every
/// other query, so one accidental ↵ on an empty field would boost that row for every
/// search the user ever runs.
pub fn record(store: &Store, query: &str, kind: LatchTargetKind, target_id: &str) -> Result<bool> {
    let key = normalise(query);
    if key.is_empty() || target_id.is_empty() {
        return Ok(false);
    }

    {
        // One upsert rather than select-then-insert-or-update: the triple is the
        // primary key, so SQLite does it atomically and two selections in the same
        // millisecond cannot lose a count.
        //
        // `MAX(chosen_at, excluded.chosen_at)` for the reason `SqliteFrecency::record`
        // gives: a clock correction between two selections must not make a habit the
        // user is actively forming look three weeks stale.
        store.conn().execute(
            &format!(
                "INSERT INTO query_latches (query, target_kind, target_id, choice_count, chosen_at)
                 VALUES (?1, ?2, ?3, 1, {NOW})
                 ON CONFLICT(query, target_kind, target_id) DO UPDATE SET
                     choice_count = choice_count + 1,
                     chosen_at    = MAX(chosen_at, excluded.chosen_at)"
            ),
            params![key, kind.as_str(), target_id],
        )?;
    }
    // The guard above is scoped: `prune` locks the same mutex, and `Store`'s mutex is
    // not reentrant, so holding the connection across this call would deadlock the app
    // on the first selection.

    // Bounds are enforced on write rather than on a timer or at startup, because a
    // selection is human-rate — a person choosing a row, not the 200 ms capture poller
    // — so two indexed statements per selection cost nothing measurable, and there is
    // no background task to forget to schedule.
    //
    // A prune failure is logged and swallowed. The choice *was* recorded; turning
    // housekeeping into a failed selection would report an error for an operation that
    // worked, and the bound is re-checked on the very next selection anyway.
    if let Err(e) = prune(store) {
        tracing::warn!("could not prune query_latches: {e}");
    }

    Ok(true)
}

/// The learned preferences relevant to `query`, most preferred first.
///
/// Everything the caller needs to order rows is in the result, so ranking a list costs
/// one call rather than one per candidate — the same argument `FrecencyStore::usage`
/// makes: a lookup per row is a design that only looks fine on an empty database.
///
/// Ordering is **specificity first, then recency-weighted frequency.** That order is
/// the containment rule: a latch on `ca` beats a latch on `c` for the query `ca` no
/// matter how often `c` was used, because the longer key is the more precise statement
/// of what the user meant. Sorting by weight alone would give Calculator for `ca` as
/// soon as it had been picked once more than Calendar — the exact behaviour Alfred's
/// documented example rules out.
pub fn latched_for(store: &Store, query: &str, limit: u32) -> Result<Vec<LatchedTarget>> {
    let asked = normalise(query);
    let keys = prefixes(&asked);
    if keys.is_empty() || limit == 0 {
        return Ok(Vec::new());
    }

    // Eligible keys are enumerated in Rust and bound as parameters rather than matched
    // with `?1 LIKE query || '%'`. The performance argument is the small one — an `IN`
    // list of at most [`MAX_QUERY_CHARS`] entries is that many point lookups on the
    // primary key, where LIKE is a full scan. The correctness argument is the real one:
    // in `LIKE`, the *pattern* is the stored query, so a latch on `50%` would fire for
    // every query beginning `50`, and `a_b` would fire for `axb`.
    let padded = "?,".repeat(keys.len());
    let placeholders = padded.trim_end_matches(',');

    // Age comes from SQLite's own clock, in the same statement that reads the row, so
    // "now" here is the same "now" the timestamps were written against.
    let sql = format!(
        "SELECT query, target_kind, target_id, choice_count, chosen_at,
                julianday('now') - julianday(chosen_at)
           FROM query_latches
          WHERE query IN ({placeholders})"
    );

    let conn = store.conn();
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(keys.iter()), |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, i64>(3)?,
            row.get::<_, String>(4)?,
            row.get::<_, Option<f64>>(5)?,
        ))
    })?;

    // One entry per target, not per row: `cal` may have latched an app that `c` also
    // latched, and returning it twice would make the caller's dedupe decide the
    // ordering — which is how the same list ends up ordered differently in two
    // surfaces.
    let mut best: HashMap<(LatchTargetKind, String), Scored> = HashMap::new();

    for row in rows {
        let (latched_query, kind, target_id, choice_count, last_chosen_at, age_days) = row?;

        // A kind this binary does not know, or a timestamp SQLite cannot read: skip
        // the row rather than substituting a default. Defaulting an unreadable
        // timestamp to zero age would make a corrupt row the top result — the worst
        // available response to bad data, and the reason `SqliteFrecency::usage` skips
        // too.
        let Some(kind) = LatchTargetKind::from_wire(&kind) else {
            continue;
        };
        let Some(age_days) = age_days else {
            continue;
        };

        let choice_count = choice_count.clamp(0, i64::from(u32::MAX)) as u32;
        let candidate = Scored {
            specificity: latched_query.chars().count(),
            weight: weight(choice_count, age_days),
            exact: latched_query == asked,
            latched_query,
            kind,
            target_id: target_id.clone(),
            choice_count,
            last_chosen_at,
        };

        match best.entry((kind, target_id)) {
            std::collections::hash_map::Entry::Occupied(mut held) => {
                if candidate.beats(held.get()) {
                    held.insert(candidate);
                }
            }
            std::collections::hash_map::Entry::Vacant(slot) => {
                slot.insert(candidate);
            }
        }
    }

    let mut scored: Vec<Scored> = best.into_values().collect();
    // The final tiebreak is the target itself, so an ordering never depends on hash
    // iteration order. Two rows that tie on both specificity and weight would
    // otherwise swap places between calls, and a list that reorders itself when
    // nothing changed reads as a bug even when the top row is right.
    scored.sort_by(|a, b| {
        b.specificity
            .cmp(&a.specificity)
            .then(b.weight.total_cmp(&a.weight))
            .then(a.kind.as_str().cmp(b.kind.as_str()))
            .then(a.target_id.cmp(&b.target_id))
    });

    Ok(scored
        .into_iter()
        .take(limit as usize)
        .enumerate()
        .map(|(i, s)| LatchedTarget {
            rank: i as u32 + 1,
            latched_query: s.latched_query,
            kind: s.kind,
            target_id: s.target_id,
            choice_count: s.choice_count,
            last_chosen_at: s.last_chosen_at,
            exact: s.exact,
        })
        .collect())
}

/// A candidate mid-ranking: the public fields plus the two numbers that decide the
/// order and are then thrown away.
struct Scored {
    specificity: usize,
    weight: f64,
    latched_query: String,
    kind: LatchTargetKind,
    target_id: String,
    choice_count: u32,
    last_chosen_at: String,
    exact: bool,
}

impl Scored {
    /// Which of two rows for the *same target* to keep: the more specific key, then
    /// the heavier one. A target latched under both `c` and `cal` should be reported as
    /// what `cal` learned, because that is the answer to the query being asked.
    fn beats(&self, other: &Scored) -> bool {
        match self.specificity.cmp(&other.specificity) {
            std::cmp::Ordering::Greater => true,
            std::cmp::Ordering::Less => false,
            std::cmp::Ordering::Equal => self.weight > other.weight,
        }
    }
}

/// Forget everything `query` learned. Returns how many rows went.
///
/// The escape hatch, and it is not optional: Raycast ships "Reset Ranking" per row
/// because one mis-aimed ↵ teaches the wrong answer, and a learned ranking with no way
/// to unlearn it is a permanent wrong answer the user cannot explain or fix.
///
/// Scoped to the exact normalised query, deliberately **not** to its prefixes. A user
/// who mis-selected on `cal` is complaining about `cal`; deleting what `c` and `ca`
/// learned as well would silently destroy habits they never mentioned, and there would
/// be no way to tell that had happened.
pub fn clear(store: &Store, query: &str) -> Result<u32> {
    let key = normalise(query);
    if key.is_empty() {
        return Ok(0);
    }
    let removed = store
        .conn()
        .execute("DELETE FROM query_latches WHERE query = ?1", params![key])?;
    Ok(removed as u32)
}

/// Enforce both bounds. Returns how many rows went.
///
/// Age first, then the row cap — the order clips.rs's eviction uses, for the same
/// reason: the age cutoff is a single indexed comparison and usually removes the rows
/// the cap would have, so running it first leaves the cap the least work.
pub fn prune(store: &Store) -> Result<u32> {
    let conn = store.conn();

    // `MAX_AGE_DAYS` is a constant in this file, not user input, so formatting it into
    // the modifier is safe — SQLite has no parameter form for a date modifier.
    let mut removed = conn.execute(
        &format!(
            "DELETE FROM query_latches
              WHERE chosen_at < strftime('%Y-%m-%dT%H:%M:%fZ','now','-{MAX_AGE_DAYS} days')"
        ),
        [],
    )?;

    // `LIMIT -1 OFFSET n` is SQLite's "everything after the first n", as in
    // `clips::evict`. Newest first, so the offset skips exactly the rows being kept.
    //
    // Stalest-first rather than lowest-weight-first, and the reason is the curve
    // itself: an exponential decay in age outruns a logarithm in count within days, so
    // the oldest row is almost always the least valuable one — and ordering by
    // `chosen_at` is an index scan where ordering by weight would mean computing a
    // logarithm for every row in the table. `rowid DESC` breaks ties so a burst of
    // rows written in one millisecond prunes deterministically.
    removed += conn.execute(
        "DELETE FROM query_latches
          WHERE rowid IN (
              SELECT rowid FROM query_latches
               ORDER BY chosen_at DESC, rowid DESC
               LIMIT -1 OFFSET ?1
          )",
        params![MAX_ROWS],
    )?;

    Ok(removed as u32)
}

/// How many latches exist. For the About panel and for tests.
pub fn count(store: &Store) -> Result<u32> {
    let n: i64 = store
        .conn()
        .query_row("SELECT COUNT(*) FROM query_latches", [], |row| row.get(0))?;
    Ok(n.max(0) as u32)
}

#[cfg(test)]
mod tests {
    use super::LatchTargetKind::{Action, App, Clip, Note};
    use super::*;

    fn store() -> Store {
        Store::open_in_memory().expect("in-memory store")
    }

    /// Force a latch's `chosen_at` to `days` ago.
    ///
    /// The helper `notes` and `conversations` both need, for the same reason:
    /// `strftime`'s finest resolution is a millisecond and two writes in one test land
    /// inside one, so asserting an order against the wall clock would be asserting how
    /// fast the machine is.
    ///
    /// Relative to SQLite's own `'now'` rather than to a literal date, because a
    /// hardcoded date silently changes meaning as the calendar moves — a decay
    /// assertion written against `2026-09-01` measures sixteen days this month and
    /// three hundred and eighty next year.
    fn backdate(store: &Store, query: &str, kind: LatchTargetKind, target_id: &str, days: u32) {
        let affected = store
            .conn()
            .execute(
                &format!(
                    "UPDATE query_latches
                        SET chosen_at = strftime('%Y-%m-%dT%H:%M:%fZ','now','-{days} days')
                      WHERE query = ?1 AND target_kind = ?2 AND target_id = ?3"
                ),
                params![query, kind.as_str(), target_id],
            )
            .unwrap();
        assert_eq!(affected, 1, "backdating must have found the row");
    }

    /// Write a latch with a chosen history, so a test can describe a past instead of
    /// replaying it one call at a time — `InMemoryFrecency::seed`'s argument.
    fn seed(
        store: &Store,
        query: &str,
        kind: LatchTargetKind,
        target_id: &str,
        choice_count: u32,
        days_ago: u32,
    ) {
        store
            .conn()
            .execute(
                &format!(
                    "INSERT INTO query_latches (query, target_kind, target_id, choice_count, chosen_at)
                     VALUES (?1, ?2, ?3, ?4,
                             strftime('%Y-%m-%dT%H:%M:%fZ','now','-{days_ago} days'))"
                ),
                params![query, kind.as_str(), target_id, choice_count],
            )
            .unwrap();
    }

    /// The ids in preference order — what a caller would use to reorder a tier.
    fn ids(latched: &[LatchedTarget]) -> Vec<&str> {
        latched.iter().map(|l| l.target_id.as_str()).collect()
    }

    fn top(store: &Store, query: &str) -> Option<String> {
        latched_for(store, query, 10)
            .unwrap()
            .first()
            .map(|l| l.target_id.clone())
    }

    // ── the key ──────────────────────────────────────────────────────────

    #[test]
    fn the_same_query_typed_differently_is_one_latch() {
        // Without normalising, holding shift once would create a second latch with no
        // history — so the feature would look broken exactly when the user typed
        // carefully.
        let s = store();
        assert!(record(&s, "  Cal ", App, "com.apple.iCal").unwrap());
        record(&s, "cal", App, "com.apple.iCal").unwrap();

        assert_eq!(count(&s).unwrap(), 1, "one latch, not three");
        assert_eq!(latched_for(&s, "CAL", 10).unwrap()[0].choice_count, 2);
    }

    #[test]
    fn internal_whitespace_is_part_of_the_query() {
        // `git  log` is not `git log`. Collapsing them would make the key something
        // other than what the user typed, which is the premise of the whole module.
        let s = store();
        record(&s, "git log", Action, "vcs.log").unwrap();

        assert!(latched_for(&s, "git  log", 10).unwrap().is_empty());
    }

    #[test]
    fn choosing_the_same_target_twice_sharpens_one_latch_rather_than_adding_a_row() {
        let s = store();
        record(&s, "cal", App, "com.apple.Calculator").unwrap();
        record(&s, "cal", App, "com.apple.Calculator").unwrap();
        record(&s, "cal", App, "com.apple.Calculator").unwrap();

        let latched = latched_for(&s, "cal", 10).unwrap();
        assert_eq!(latched.len(), 1);
        assert_eq!(latched[0].choice_count, 3);
    }

    #[test]
    fn an_empty_query_is_never_latched() {
        // The list opens on an empty query showing what the user kept, in recency
        // order. An empty key is also a prefix of every query, so one accidental ↵ on
        // an empty field would boost that row for every search forever.
        let s = store();

        assert!(!record(&s, "", App, "com.apple.Calculator").unwrap());
        assert!(!record(&s, "   ", App, "com.apple.Calculator").unwrap());
        assert_eq!(count(&s).unwrap(), 0);
        assert!(latched_for(&s, "", 10).unwrap().is_empty());
        assert!(latched_for(&s, "c", 10).unwrap().is_empty());
    }

    #[test]
    fn a_target_with_no_id_is_not_latched() {
        // A caller bug, not user input: a row keyed on an empty id can never be
        // matched back to anything on screen, so it is only ever noise in the table.
        let s = store();
        assert!(!record(&s, "cal", App, "").unwrap());
        assert_eq!(count(&s).unwrap(), 0);
    }

    // ── the containment rule ─────────────────────────────────────────────

    #[test]
    fn picking_calculator_after_typing_c_leaves_ca_giving_calendar() {
        // Alfred's own documented example, transcribed: retraining `c` must not
        // retrain `ca`. Tuna states the same rule as "single-letter choices stay
        // single-letter". This is the assertion the feature exists to satisfy.
        let s = store();
        record(&s, "ca", App, "Calendar").unwrap();
        record(&s, "c", App, "Calculator").unwrap();

        assert_eq!(top(&s, "c").as_deref(), Some("Calculator"));
        assert_eq!(top(&s, "ca").as_deref(), Some("Calendar"));
    }

    #[test]
    fn a_longer_query_inherits_a_shorter_ones_preference() {
        // The half of containment that has to work, or typing one more character
        // would throw away everything the query had learned — which reads as the
        // ranking randomly forgetting itself.
        let s = store();
        record(&s, "cal", App, "Calendar").unwrap();

        let latched = latched_for(&s, "calend", 10).unwrap();
        assert_eq!(ids(&latched), ["Calendar"]);
        assert_eq!(latched[0].latched_query, "cal");
        assert!(
            !latched[0].exact,
            "inherited, so a UI can say where it came from"
        );
    }

    #[test]
    fn a_shorter_query_never_inherits_a_longer_ones_preference() {
        // The other half, and the one that is easy to get wrong: `c` must know nothing
        // about what `calendar` learned. Otherwise the first character you type is
        // decided by the longest thing you ever typed.
        let s = store();
        record(&s, "calendar", App, "Calendar").unwrap();

        assert!(latched_for(&s, "c", 10).unwrap().is_empty());
        assert!(latched_for(&s, "cale", 10).unwrap().is_empty());
        assert_eq!(top(&s, "calendar").as_deref(), Some("Calendar"));
    }

    #[test]
    fn a_latch_applies_to_a_prefix_extension_not_to_any_query_containing_it() {
        // Containment is prefix containment. Substring containment would let a latch
        // on `c` fire for `xyzc`, which is not the user typing more of the same thing
        // — it is a different search with a coincidental character in it.
        let s = store();
        record(&s, "cal", App, "Calendar").unwrap();

        assert!(latched_for(&s, "xcal", 10).unwrap().is_empty());
        assert!(latched_for(&s, "my cal", 10).unwrap().is_empty());
        assert_eq!(top(&s, "calx").as_deref(), Some("Calendar"));
    }

    #[test]
    fn the_more_specific_latch_wins_however_often_the_shorter_one_was_chosen() {
        // Specificity before weight. Sorting by weight alone would hand `ca` to
        // Calculator as soon as it had one more pick than Calendar, which is exactly
        // the behaviour Alfred's example rules out.
        let s = store();
        seed(&s, "c", App, "Calculator", 500, 0);
        seed(&s, "ca", App, "Calendar", 1, 0);

        assert_eq!(ids(&latched_for(&s, "ca", 10).unwrap()), ["Calendar", "Calculator"]);
    }

    #[test]
    fn a_target_latched_under_two_keys_is_reported_once_under_the_longer_one() {
        // Returning it twice would leave the caller's dedupe deciding the order, which
        // is how one list ends up ordered differently in two surfaces.
        let s = store();
        seed(&s, "c", App, "Calendar", 9, 0);
        seed(&s, "cal", App, "Calendar", 1, 0);

        let latched = latched_for(&s, "cal", 10).unwrap();
        assert_eq!(latched.len(), 1);
        assert_eq!(latched[0].latched_query, "cal");
        assert_eq!(latched[0].choice_count, 1);
        assert!(latched[0].exact);
    }

    // ── recency and frequency, within one key ────────────────────────────

    #[test]
    fn a_choice_from_today_outranks_a_choice_from_three_weeks_ago() {
        // The requirement that makes this frecency rather than a counter. Three weeks
        // is 1.5 half-lives, so four choices then decay to less than two choices now —
        // the arithmetic is in `weight`, and this is the consequence.
        let s = store();
        seed(&s, "dep", Action, "deploy.staging", 4, 21);
        seed(&s, "dep", Action, "deploy.prod", 1, 0);

        assert_eq!(
            ids(&latched_for(&s, "dep", 10).unwrap()),
            ["deploy.prod", "deploy.staging"]
        );
    }

    #[test]
    fn more_choices_win_when_the_recency_is_equal() {
        let s = store();
        seed(&s, "dep", Action, "deploy.staging", 1, 2);
        seed(&s, "dep", Action, "deploy.prod", 5, 2);

        assert_eq!(
            ids(&latched_for(&s, "dep", 10).unwrap()),
            ["deploy.prod", "deploy.staging"]
        );
    }

    #[test]
    fn two_selections_are_enough_to_retrain_a_query() {
        // "Retrains within two or three selections" is the property that makes latching
        // feel like the app is paying attention rather than holding a grudge. A user who
        // picked A twice a week ago and has now picked B twice should get B.
        let s = store();
        seed(&s, "ed", App, "Emacs", 2, 7);

        record(&s, "ed", App, "Zed").unwrap();
        record(&s, "ed", App, "Zed").unwrap();

        assert_eq!(ids(&latched_for(&s, "ed", 10).unwrap()), ["Zed", "Emacs"]);
    }

    #[test]
    fn recording_an_older_choice_does_not_move_a_latch_backwards() {
        // A clock correction between two selections must not make a habit the user is
        // actively forming look three weeks stale. `SqliteFrecency::record` takes the
        // same precaution against the same cause.
        let s = store();
        record(&s, "ed", App, "Zed").unwrap();
        backdate(&s, "ed", App, "Zed", 30);
        let stale = latched_for(&s, "ed", 10).unwrap()[0].last_chosen_at.clone();

        record(&s, "ed", App, "Zed").unwrap();

        let fresh = latched_for(&s, "ed", 10).unwrap()[0].last_chosen_at.clone();
        assert!(fresh > stale, "{fresh} should be newer than {stale}");
    }

    // ── targets across kinds ─────────────────────────────────────────────

    #[test]
    fn the_same_id_in_two_kinds_is_two_targets() {
        // The four id spaces are not shared, so `(kind, id)` is the identity. If kind
        // were dropped, a note and a clip that happened to share an id would merge
        // into one latch and the wrong one of them would be boosted.
        let s = store();
        record(&s, "todo", Note, "shared-id").unwrap();
        record(&s, "todo", Clip, "shared-id").unwrap();

        let latched = latched_for(&s, "todo", 10).unwrap();
        assert_eq!(latched.len(), 2);
        assert_eq!(latched.iter().filter(|l| l.choice_count == 1).count(), 2);
    }

    #[test]
    fn all_four_kinds_can_be_latched_and_come_back_intact() {
        // A ranker has to compare across kinds to order a mixed list, so every kind
        // has to survive the round trip through the column.
        let s = store();
        for (i, kind) in LatchTargetKind::ALL.iter().enumerate() {
            record(&s, "x", *kind, &format!("target-{i}")).unwrap();
        }

        let latched = latched_for(&s, "x", 10).unwrap();
        assert_eq!(latched.len(), LatchTargetKind::ALL.len());
        for kind in LatchTargetKind::ALL {
            assert!(
                latched.iter().any(|l| l.kind == *kind),
                "{kind:?} did not come back"
            );
        }
    }

    #[test]
    fn the_wire_name_of_a_kind_is_the_one_stored_in_the_column() {
        // If `as_str` and the serde representation diverged, the front end would
        // record under `clip` and read back nothing — a feature that silently does not
        // work, with no error anywhere.
        for kind in LatchTargetKind::ALL {
            let json = serde_json::to_string(kind).unwrap();
            assert_eq!(json, format!("\"{}\"", kind.as_str()));
            assert_eq!(LatchTargetKind::from_wire(kind.as_str()), Some(*kind));
        }
        assert_eq!(LatchTargetKind::from_wire("stack"), None);
    }

    // ── the shape of the answer ──────────────────────────────────────────

    #[test]
    fn a_single_past_choice_cannot_outrank_a_better_textual_match() {
        // The bug this return shape exists to prevent, and it is open in three
        // shipping competitors:
        //
        //   Sol #315        — typing `cal` puts an app called "Cap" above Calendar,
        //                     because `compareRankedItems` compares "has this ever been
        //                     selected" before match score.
        //   Cerebro #313    — open since May 2017. `syn` returns Nextcloud above
        //                     Synaptic.
        //   Kunkun #131     — the maintainer's own scoring, self-described as
        //                     "simplistic". Still open.
        //
        // Naive learning is worse than no learning, so this module hands the caller
        // nothing it can add to a match score: the only number is an ordinal rank, and
        // an ordinal is meaningless except when comparing two rows that are already in
        // the same tier. This test pins that contract in the store, because the tiering
        // itself lives in the caller and nothing else stops the next person wiring a
        // weight straight into a total.
        let heavy = store();
        seed(&heavy, "cal", App, "Cap", 500, 0);
        let light = store();
        seed(&light, "cal", App, "Cap", 1, 30);

        let heavy = latched_for(&heavy, "cal", 10).unwrap();
        let light = latched_for(&light, "cal", 10).unwrap();

        // Five hundred picks today and one pick a month ago produce the *same* rank, so
        // there is no magnitude that could carry a row over a better textual match.
        assert_eq!(heavy[0].rank, 1);
        assert_eq!(light[0].rank, 1);

        // And no float reaches the wire at all: every number in the payload is an
        // integer. The moment someone reintroduces a `weight: f64`, this fails.
        let payload = serde_json::to_value(&heavy[0]).unwrap();
        for (field, value) in payload.as_object().unwrap() {
            if let Some(number) = value.as_number() {
                assert!(
                    number.is_u64(),
                    "`{field}` is {number}, a blendable score — rank is a within-tier \
                     tiebreak and the payload must not carry anything addable"
                );
            }
        }

        // A target nobody latched is absent rather than ranked last, so "unranked"
        // cannot be arithmetically compared with "ranked" either.
        assert!(!heavy.iter().any(|l| l.target_id == "Calendar"));
    }

    #[test]
    fn rank_is_a_dense_ordinal_starting_at_one() {
        // Dense, so no gap between two ranks can be read as a distance — a gap is the
        // beginning of treating the ordinal as a score.
        let s = store();
        seed(&s, "d", Action, "one", 9, 0);
        seed(&s, "d", Action, "two", 5, 0);
        seed(&s, "d", Action, "three", 1, 0);

        let ranks: Vec<u32> = latched_for(&s, "d", 10).unwrap().iter().map(|l| l.rank).collect();
        assert_eq!(ranks, [1, 2, 3]);
    }

    #[test]
    fn the_limit_bounds_what_comes_back() {
        let s = store();
        for i in 0..10 {
            seed(&s, "d", Action, &format!("a{i}"), 10 - i, 0);
        }

        assert_eq!(latched_for(&s, "d", 3).unwrap().len(), 3);
        assert!(latched_for(&s, "d", 0).unwrap().is_empty());
        // Still the strongest three, not an arbitrary three.
        assert_eq!(ids(&latched_for(&s, "d", 3).unwrap()), ["a0", "a1", "a2"]);
    }

    #[test]
    fn the_order_is_stable_across_calls() {
        // A list that reorders itself when nothing changed reads as a bug even when the
        // top row is right, and a `HashMap` in the middle of the ranking is how that
        // happens.
        let s = store();
        for i in 0..12 {
            seed(&s, "d", Action, &format!("tie{i}"), 3, 1);
        }

        let first = latched_for(&s, "d", 20).unwrap();
        for _ in 0..5 {
            assert_eq!(ids(&latched_for(&s, "d", 20).unwrap()), ids(&first));
        }
    }

    // ── the escape hatch ─────────────────────────────────────────────────

    #[test]
    fn clearing_one_query_leaves_the_shorter_queries_it_inherits_from_alone() {
        // A user who mis-selected on `cal` is complaining about `cal`. Deleting what
        // `c` learned as well would destroy habits they never mentioned, with nothing
        // to tell them it had happened.
        let s = store();
        record(&s, "c", App, "Calculator").unwrap();
        record(&s, "cal", App, "Wrong").unwrap();

        assert_eq!(clear(&s, "cal").unwrap(), 1);

        assert!(!latched_for(&s, "cal", 10).unwrap().iter().any(|l| l.exact));
        assert_eq!(top(&s, "c").as_deref(), Some("Calculator"));
        assert_eq!(top(&s, "cal").as_deref(), Some("Calculator"), "still inherits");
    }

    #[test]
    fn clearing_takes_every_target_the_query_learned() {
        let s = store();
        record(&s, "cal", App, "Calendar").unwrap();
        record(&s, "cal", App, "Calculator").unwrap();
        record(&s, "cal", Clip, "some-clip").unwrap();

        assert_eq!(clear(&s, "cal").unwrap(), 3);
        assert_eq!(count(&s).unwrap(), 0);
    }

    #[test]
    fn clearing_a_query_nobody_latched_is_not_an_error() {
        // The UI offers the reset on any row; whether that row has a latch is not
        // something it should have to know first.
        let s = store();
        assert_eq!(clear(&s, "never typed").unwrap(), 0);
        assert_eq!(clear(&s, "").unwrap(), 0);
    }

    #[test]
    fn clearing_normalises_the_query_it_was_given() {
        // The reset is invoked with whatever is in the search field, which may carry
        // the capitals and the trailing space the latch was normalised out of.
        let s = store();
        record(&s, "cal", App, "Calendar").unwrap();

        assert_eq!(clear(&s, " CAL ").unwrap(), 1);
    }

    // ── the bounds ───────────────────────────────────────────────────────

    #[test]
    fn a_latch_nobody_has_used_for_ninety_days_is_pruned() {
        // At `MAX_AGE_DAYS` the row carries about 1% of the weight of one fresh choice
        // and cannot change an ordering, so it is storage and a slower lookup.
        let s = store();
        seed(&s, "ancient", App, "Forgotten", 40, MAX_AGE_DAYS + 1);
        seed(&s, "recent", App, "Current", 1, 1);

        assert_eq!(prune(&s).unwrap(), 1);

        assert!(latched_for(&s, "ancient", 10).unwrap().is_empty());
        assert_eq!(top(&s, "recent").as_deref(), Some("Current"));
    }

    #[test]
    fn recording_a_choice_enforces_the_bounds() {
        // The bound has to be enforced somewhere with no scheduler, and a selection is
        // human-rate. If `record` stopped pruning, the table would grow forever and
        // nothing would say so.
        let s = store();
        seed(&s, "ancient", App, "Forgotten", 1, MAX_AGE_DAYS + 5);

        record(&s, "new", App, "Something").unwrap();

        assert_eq!(count(&s).unwrap(), 1);
        assert!(latched_for(&s, "ancient", 10).unwrap().is_empty());
    }

    #[test]
    fn the_table_is_capped_and_drops_the_stalest_row_first() {
        // The backstop against a script or a stuck key, not the primary bound. The
        // stale row here is deliberately inside the age cutoff, so this measures the
        // cap rather than the cutoff.
        let s = store();
        seed(&s, "stalest", App, "Oldest", 50, MAX_AGE_DAYS - 10);
        for i in 1..MAX_ROWS {
            seed(&s, &format!("q{i}"), App, "target", 1, 0);
        }
        assert_eq!(count(&s).unwrap(), MAX_ROWS);

        record(&s, "one more", App, "target").unwrap();

        assert_eq!(count(&s).unwrap(), MAX_ROWS, "the cap must hold");
        assert!(
            latched_for(&s, "stalest", 10).unwrap().is_empty(),
            "the stalest row is the one that should have gone"
        );
        assert_eq!(top(&s, "one more").as_deref(), Some("target"));
    }

    #[test]
    fn a_pasted_essay_in_the_search_field_cannot_create_an_unbounded_key() {
        // A search field accepts a paste, and a paste can be a megabyte. The key is
        // truncated rather than rejected, so the latch still works for the visible
        // beginning of what was pasted.
        let s = store();
        let essay = "x".repeat(MAX_QUERY_CHARS * 100);
        record(&s, &essay, Clip, "some-clip").unwrap();

        let stored: String = s
            .conn()
            .query_row("SELECT query FROM query_latches", [], |r| r.get(0))
            .unwrap();
        assert_eq!(stored.chars().count(), MAX_QUERY_CHARS);
        assert_eq!(top(&s, &essay).as_deref(), Some("some-clip"));
    }

    #[test]
    fn a_multibyte_query_is_truncated_and_split_without_panicking() {
        // `chars().take()` cannot cut a character in half, and neither can
        // `prefixes` — the byte-indexed version of either panics on exactly this
        // input.
        let s = store();
        let query = "🧲".repeat(MAX_QUERY_CHARS * 2);
        record(&s, &query, Clip, "magnet").unwrap();

        assert_eq!(top(&s, &query).as_deref(), Some("magnet"));
        assert_eq!(prefixes("aé🧲").len(), 3);
        assert_eq!(prefixes("aé🧲")[1], "aé");
    }

    // ── bad data ─────────────────────────────────────────────────────────

    #[test]
    fn a_row_with_an_unreadable_timestamp_is_skipped_not_treated_as_fresh() {
        // Defaulting it to zero age would make a corrupt row the top result — the
        // worst available response to bad data. `SqliteFrecency::usage` skips for the
        // same reason.
        let s = store();
        s.conn()
            .execute(
                "INSERT INTO query_latches (query, target_kind, target_id, choice_count, chosen_at)
                 VALUES ('cal', 'app', 'Corrupt', 99, 'not a timestamp'),
                        ('cal', 'app', 'Fine', 1, '2026-09-14T10:00:00.000Z')",
                [],
            )
            .unwrap();

        assert_eq!(ids(&latched_for(&s, "cal", 10).unwrap()), ["Fine"]);
    }

    #[test]
    fn a_row_with_a_kind_this_binary_does_not_know_is_skipped() {
        // A database written by a newer version of Dibs, or edited by hand. Guessing at the
        // kind would boost an arbitrary row in a list the user is looking at.
        let s = store();
        s.conn()
            .execute(
                &format!(
                    "INSERT INTO query_latches (query, target_kind, target_id, choice_count, chosen_at)
                     VALUES ('cal', 'stack', 'Future', 9, {NOW}),
                            ('cal', 'app', 'Known', 1, {NOW})"
                ),
                [],
            )
            .unwrap();

        assert_eq!(ids(&latched_for(&s, "cal", 10).unwrap()), ["Known"]);
    }

    #[test]
    fn a_query_containing_like_metacharacters_matches_only_itself() {
        // The bug avoided by binding prefixes instead of writing `?1 LIKE query || '%'`:
        // in a LIKE the *pattern* is the stored query, so a latch on `50%` would fire
        // for every query beginning `50`, and `a_b` for `axb`.
        let s = store();
        record(&s, "50%", Clip, "percent").unwrap();
        record(&s, "a_b", Clip, "underscore").unwrap();

        assert_eq!(top(&s, "50%").as_deref(), Some("percent"));
        assert!(latched_for(&s, "500", 10).unwrap().is_empty());
        assert!(latched_for(&s, "axb", 10).unwrap().is_empty());
    }

    // ── persistence ──────────────────────────────────────────────────────

    #[test]
    fn a_latch_survives_a_reopen_of_the_database() {
        // "Persistent" is half the feature: a ranking that resets when the app
        // restarts has learned nothing a user can notice.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("dibs.db");

        {
            let s = Store::open(&path).unwrap();
            record(&s, "cal", App, "Calendar").unwrap();
            record(&s, "cal", App, "Calendar").unwrap();
        }

        let reopened = Store::open(&path).unwrap();
        let latched = latched_for(&reopened, "cal", 10).unwrap();

        assert_eq!(ids(&latched), ["Calendar"]);
        assert_eq!(latched[0].choice_count, 2);
    }

    // ── the curve ────────────────────────────────────────────────────────

    #[test]
    fn a_latch_loses_exactly_half_its_weight_every_half_life() {
        // The constant asserted against the curve, so changing frecency's
        // `HALF_LIFE_DAYS` cannot silently change the shape of latch decay too without
        // a test noticing.
        let half_life = crate::actions::frecency::HALF_LIFE_DAYS;
        let fresh = weight(10, 0.0);

        assert!((weight(10, half_life) - fresh / 2.0).abs() < 1e-9);
        assert!((weight(10, half_life * 2.0) - fresh / 4.0).abs() < 1e-9);
    }

    #[test]
    fn weight_is_monotone_in_count_and_in_recency() {
        // The ranking must not reward you for using something less, or for using it
        // longer ago.
        let by_count: Vec<f64> = [1u32, 2, 5, 50, 500].iter().map(|c| weight(*c, 1.0)).collect();
        for pair in by_count.windows(2) {
            assert!(pair[1] > pair[0], "not monotone in count: {by_count:?}");
        }

        let by_age: Vec<f64> = [0.0f64, 1.0, 7.0, 30.0, 90.0]
            .iter()
            .map(|d| weight(5, *d))
            .collect();
        for pair in by_age.windows(2) {
            assert!(pair[1] < pair[0], "not monotone in age: {by_age:?}");
        }
    }

    #[test]
    fn a_future_timestamp_does_not_amplify_a_latch() {
        // Clocks go backwards — NTP, a restored backup, a timezone fix — and
        // `0.5^negative` grows without bound, so one bad row could pin a target to the
        // top of the list permanently.
        assert_eq!(weight(5, -365.0), weight(5, 0.0));
    }

    #[test]
    fn a_latch_at_the_age_cutoff_is_worth_about_a_hundredth_of_a_fresh_one() {
        // The number `MAX_AGE_DAYS` was chosen against. If the half-life moved far
        // enough that a ninety-day-old row still mattered, the cutoff would be
        // throwing away rows that could still change an ordering.
        let ratio = weight(1, f64::from(MAX_AGE_DAYS)) / weight(1, 0.0);
        assert!(ratio < 0.02, "{ratio} is too much to discard");
    }

    mod properties {
        use super::*;
        use proptest::prelude::*;

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(96))]

            #[test]
            fn every_normalised_query_is_rebuilt_by_its_increasing_unicode_prefixes(query in any::<String>()) {
                let key = normalise(&query);
                let parts = prefixes(&key);
                if key.is_empty() {
                    prop_assert!(parts.is_empty());
                } else {
                    prop_assert_eq!(parts.last(), Some(&key));
                    prop_assert!(parts.iter().all(|prefix| !prefix.is_empty() && key.starts_with(prefix)));
                    prop_assert!(parts.windows(2).all(|pair| pair[0].chars().count() < pair[1].chars().count()));
                }
                prop_assert!(key.chars().count() <= MAX_QUERY_CHARS);
            }

            #[test]
            fn an_exact_latch_beats_any_more_frequent_shorter_prefix(
                query in "[a-z]{2,16}",
                split in 1usize..16,
                shorter_count in 1u32..u32::MAX,
            ) {
                let split = split.min(query.len() - 1);
                let shorter = &query[..split];
                let s = store();
                seed(&s, shorter, App, "shorter", shorter_count, 0);
                seed(&s, &query, App, "exact", 1, 0);

                let learned = latched_for(&s, &query, 10).unwrap();
                prop_assert_eq!(ids(&learned).first().copied(), Some("exact"));
                prop_assert!(learned[0].exact);
                prop_assert_eq!(&learned[0].latched_query, &query);
            }

            #[test]
            fn latch_weight_never_rewards_fewer_or_older_choices(
                count in 0u32..u32::MAX,
                age in 0.0f64..3_650.0,
                extra_age in 0.0f64..3_650.0,
            ) {
                let current = weight(count, age);
                prop_assert!(weight(count + 1, age) >= current);
                prop_assert!(weight(count, age + extra_age) <= current);
            }
        }
    }
}
