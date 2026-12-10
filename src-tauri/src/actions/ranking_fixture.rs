//! The synthetic catalogue, and the one seeded generator over the ranking domain.
//!
//! Shared test support for two capabilities that must not grow a generator each:
//! DIBS-037's committed corpus (criterion 5 — *"the catalogue under test is
//! synthetic rather than the machine's installed applications"*) and DIBS-038's
//! property loop (criterion 4 — *"the generator is the same one DIBS-037's corpus
//! uses"*). Both say `shares`, and this module is the shared thing.
//!
//! ## Why synthetic, and not a `TempDir`
//!
//! [`apps::default_search_paths`] returns **five** machine-dependent roots —
//! `/Applications`, `/System/Applications`,
//! `/System/Library/CoreServices/Applications`, the lone
//! `/System/Library/CoreServices/Finder.app` bundle, and `~/Applications` when
//! `$HOME` is set — so a corpus ranked over the real catalogue measures whatever
//! happens to be installed, not the ranker. `apps::test_support::catalog` is the
//! existing answer and it is not this one: it writes real bundles into a `TempDir`,
//! which is *deterministic* and still the machine's filesystem. A disk full, a
//! sandbox that refuses `/var/folders`, or a different `TMPDIR` are all ways for a
//! ranking assertion to fail for a reason that has nothing to do with ranking.
//!
//! So [`SyntheticCatalogue`] holds no path, opens no file and never names a root.
//! There is nothing to stub out, because there is no filesystem in the type.
//!
//! ## Why this is not `#[cfg(test)]`
//!
//! The same reason [`crate::ai::fake`] gives, which this module is deliberately
//! modelled on: *"A `#[cfg(test)]` module is not visible to another module's tests
//! in the same crate unless it too is test-gated, and gating the whole chain would
//! mean the fixtures could not be reused by an integration test later."*
//!
//! Here that is not a future worry, it is the shape of the work. The two consumers
//! sit on **opposite sides of the crate boundary**:
//!
//! * DIBS-038's loop belongs inside `ranking.rs`'s own `#[cfg(test)] mod tests`,
//!   because it needs the module's private `Ranked` fields.
//! * DIBS-037's corpus belongs in `src-tauri/tests/`, which is a *separate crate*
//!   and can see only `pub` items — `src-tauri/tests/ipc_contract.rs:21-22` is the
//!   statement of what that directory is for.
//!
//! A `#[cfg(test)]` module satisfies the first and is invisible to the second. The
//! doc example on [`SyntheticCatalogue`] is the proof rather than the claim: a doc
//! test compiles as an external crate against `dibs_lib`, exactly as
//! `src-tauri/tests/` does, so if the reachability ever breaks `cargo test` says so.
//!
//! Nothing in production constructs anything here, and the module is `pub` so that
//! `dead_code` is not the thing keeping it honest — the two consumers are. Against
//! `AGENTS.md` §1.8: this is support code with named callers, not a deprecated path
//! kept "just in case".
//!
//! ## The seeded generator: seed, algorithm, counts
//!
//! A reproducibility claim has to say what it is reproducing, so:
//!
//! | | |
//! |---|---|
//! | seed | [`SEED`] = `0x2026_1005`, date-shaped like the fixed LCG at `calc.rs`'s `the_row_and_the_clipboard_never_disagree_about_the_number` |
//! | algorithm | SplitMix64 — [`SplitMix64`], four lines, 64 bits of state, **no new dependency** |
//! | output | [`GeneratedCandidate`], the six fields DIBS-038's *Fixtures required* table names |
//! | count | the caller's; [`SAMPLE_1000`] and [`SAMPLE_20_000`] are the two this module's own tests pin |
//! | proof | [`digest`] against [`DIGEST_1000`], a constant measured in a different process |
//!
//! No `proptest`, no `quickcheck`, no `rand` — DIBS-038 open question 1 asks "which
//! crate, or none" and this is *none*, for the reason `AGENTS.md` §5 gives: this
//! machine is memory-starved enough that `-j 2` is mandatory, and another build
//! unit is a real cost against shrinking we do not need. A failure here is
//! reproduced by its seed and its draw index, which is printed.
//!
//! SplitMix64 rather than another LCG because an LCG's high bits are the only ones
//! worth using and the low ones are visibly periodic, which matters when a draw is
//! `state % 4` for an [`ActionKind`]. (DIBS-038 attributes SplitMix64 to the nearest
//! competitor's `fuzz-test.swift`. That is **not** why it is here and the claim is
//! not checkable from this repository — see the hand-back report.)
//!
//! ## What a consumer still has to decide
//!
//! A generated [`ActionKind::Clip`] or [`ActionKind::App`] candidate is invisible in
//! a query-only context, because `super::is_candidate` consults
//! `ActionContext::supports` before anything is scored. That is correct behaviour
//! and it is a trap for a loop that generates all four kinds and then ranks them in
//! one context: the kinds the context does not support are filtered out before the
//! invariant under test is reached. Pick the context per kind, or assert only over
//! the kinds the context supports.

use super::apps;
use super::frecency::Usage;
use super::{Action, ActionContext, ActionError, ActionSource, Result};
use crate::contracts::{ActionKind, ActionResult, Clip, ClipKind, Permission};
use async_trait::async_trait;
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

// ─── The bounds, and where each comes from ───────────────────────────────────

/// The generator's seed.
///
/// Date-shaped (2026-10-05) to match the only other fixed generator in
/// `src-tauri/src/actions/` — the money-chain LCG seeded `0x2026_0923` inside
/// `calc.rs`'s `the_row_and_the_clipboard_never_disagree_about_the_number`. Two
/// seeds that look alike are two seeds a reader can tell apart from a hash.
pub const SEED: u64 = 0x2026_1005;

/// The longest query the generator draws.
///
/// Not a literal: it is the latch key cap, so a query this fixture can produce is a
/// query the product can store. One number, one home (`AGENTS.md` §2) — restating
/// `64` here is how the two drift.
pub const QUERY_MAX_CHARS: usize = crate::store::latch::MAX_QUERY_CHARS;

/// The longest title the generator draws, in **chars**.
///
/// DIBS-038's *Fixtures required* table: *"a title | 1 to 60 chars, including
/// one-emoji and CJK cases"*. Chars rather than bytes for the same reason
/// [`QUERY_MAX_CHARS`] is: a bound in bytes can cut a `日` in half.
pub const TITLE_MAX_CHARS: usize = 60;

/// The most keywords a generated candidate carries.
///
/// DIBS-038: *"keywords | 0 to 3, since `best_match` iterates title then keywords
/// then id"*.
pub const KEYWORDS_MAX: usize = 3;

/// The highest usage count drawn.
///
/// DIBS-038: *"usage | count 0 to 10,000"*. `frecency::factor` is
/// `ln(1 + count)`, so the interesting range is the first few and the top of it is
/// there to prove saturation rather than to be typical.
pub const USAGE_COUNT_MAX: u32 = 10_000;

/// The oldest age drawn, in days.
///
/// DIBS-038: *"age 0 to 400 days, which straddles both `FRECENCY_MAX` and the
/// 90-day latch cutoff"*.
pub const AGE_DAYS_MAX: i32 = 400;

/// The *most negative* age drawn, in days — a `last_used_at` in the **future**.
///
/// This bound is this module's addition to DIBS-038's table, and the reason is the
/// sentence DIBS-038 attaches to its own 400: *"`frecency::factor` clamps a negative
/// age … and a generator that never produced an out-of-range age would leave that
/// clamp untested by the loop as well as by the examples."*
///
/// An age of 400 days does not reach that clamp. The clamp is
/// `now.duration_since(last_used_at).unwrap_or(Duration::ZERO)`
/// (`src-tauri/src/actions/frecency.rs:147-149`), and `duration_since` only errors
/// when `last_used_at` is **after** `now` — which is a *negative* age, not a large
/// one. Seven days is a clock skew a real machine produces: an NTP correction, a
/// restore from backup, a user fixing their timezone, all named at
/// `frecency.rs:138-141`.
pub const AGE_DAYS_MIN: i32 = -7;

/// How many draws this module pins a digest for. See [`DIGEST_1000`].
///
/// 1,000 because T-04.1's criterion 2 names it, and because a digest over a
/// thousand tuples catches a one-tuple change as surely as one over a million while
/// staying something a human can regenerate in milliseconds.
pub const SAMPLE_1000: usize = 1_000;

/// The draw count the boundary-coverage test uses.
///
/// 20,000 because that is the loop bound DIBS-038 names for the property loop, so
/// the coverage assertion is made over the same number of draws the loop will take.
/// It is *not* an assertion that 20,000 is the right loop bound — DIBS-038 criterion
/// 6 makes that a measurement, and it belongs to T-04.3.
pub const SAMPLE_20_000: usize = 20_000;

/// The SHA-256 of [`digest`] over the first [`SAMPLE_1000`] draws from [`SEED`].
///
/// **Measured in a different process from the one that asserts it**, which is the
/// only part of "identical across two processes" that a single test run cannot
/// otherwise reach. A run inside one process proves the generator holds no hidden
/// state; this constant proves it holds no hidden *process* state — no address, no
/// `HashMap` iteration order, no clock.
///
/// If you changed the generator on purpose, this constant changes with it in the
/// same commit, and the commit message says what moved. If you did not, the
/// generator is not reproducible and that is the defect.
pub const DIGEST_1000: &str = "bcb9a9bdab0dad2c9e8a6b8ac0d8c47c12ff3f8e2e2888c4030a8c390aeac262";

/// The id namespace generated candidates live in.
///
/// `fixture`, deliberately **not** [`apps::NAMESPACE`]. A generated candidate
/// carries an arbitrary [`ActionKind`], and an `app.` id means "a bundle the
/// launcher found and will launch". [`SyntheticCatalogue::from_names`] is the other
/// way round: those rows *are* launcher rows and carry launcher ids.
pub const FIXTURE_NAMESPACE: &str = "fixture";

// ─── The one seeded generator ────────────────────────────────────────────────

/// SplitMix64. The only seeded generator over the ranking domain in
/// `src-tauri/src/actions/`.
///
/// Four lines and one `u64` of state. Every draw advances the state by a fixed
/// gamma and then mixes, so successive outputs are independent in every bit — which
/// is what lets `% 4` pick an [`ActionKind`] without the choice being periodic.
#[derive(Debug, Clone)]
pub struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    pub fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    /// The next 64 bits.
    ///
    /// Named `draw` rather than `next` on purpose: `next` would read as
    /// `Iterator::next` to every tool and every reader, and this is not an iterator
    /// — it is infinite and it is seeded.
    pub fn draw(&mut self) -> u64 {
        // The SplitMix64 constants. Not tunable: the mixer's avalanche properties
        // are a property of exactly these three numbers.
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// A draw in `0..bound`.
    ///
    /// Modulo, and the bias is stated rather than hidden: for a `bound` under a
    /// million the modulo bias is below `2^-44`, which no assertion in this project
    /// can see. Rejection sampling would make the draw sequence depend on the bound,
    /// so changing one field's range would shift every later field — and a fixture
    /// whose tuples move when an unrelated bound is edited is not reproducible in
    /// the way DIBS-038 criterion 4 means.
    pub fn below(&mut self, bound: u64) -> u64 {
        debug_assert!(bound > 0, "a draw below zero has no answer");
        self.draw() % bound.max(1)
    }

    /// A draw in `low..=high`.
    pub fn between(&mut self, low: i64, high: i64) -> i64 {
        debug_assert!(low <= high, "an inverted range has no answer");
        let span = high.saturating_sub(low).saturating_add(1).max(1) as u64;
        low + self.below(span) as i64
    }
}

/// One tuple of the ranking domain, as DIBS-038's *Fixtures required* table names it:
/// `(title, keywords, id, query, usage count, age)`, plus the [`ActionKind`] the
/// same table calls for.
///
/// `Eq` rather than only `Debug`, and no floats anywhere, which is what lets two
/// draw sequences be compared with one `assert_eq!` instead of field by field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GeneratedCandidate {
    /// Which draw this was, from zero. Printed on failure beside [`SEED`]: a seed
    /// alone reproduces the sequence, and the index is what finds the tuple in it.
    pub index: usize,
    pub title: String,
    pub keywords: Vec<String>,
    /// `fixture.<stem>-<index>`, and the stem is drawn **independently of the
    /// title** so that "a candidate matched only through its id" — DIBS-038's own
    /// example of an input nobody would think of — is reachable rather than
    /// theoretical.
    pub id: String,
    pub query: String,
    pub usage_count: u32,
    /// Days between this candidate's last use and `now`. **Signed**: a negative
    /// value is a `last_used_at` in the future, which is the input the clamp at
    /// `frecency.rs:147-149` exists for. See [`AGE_DAYS_MIN`].
    pub age_days: i32,
    pub kind: ActionKind,
}

impl GeneratedCandidate {
    /// The `last_used_at` this candidate's age means, relative to `now`.
    ///
    /// Saturating at [`UNIX_EPOCH`] rather than panicking, so a caller who passes a
    /// `now` inside the first 400 days of 1970 gets an old timestamp instead of an
    /// arithmetic overflow in a fixture.
    pub fn last_used_at(&self, now: SystemTime) -> SystemTime {
        let magnitude = Duration::from_secs(self.age_days.unsigned_abs() as u64 * 86_400);
        if self.age_days >= 0 {
            now.checked_sub(magnitude).unwrap_or(UNIX_EPOCH)
        } else {
            now.checked_add(magnitude).unwrap_or(now)
        }
    }

    /// This candidate's history, ready for `FrecencyStore::seed`.
    pub fn usage(&self, now: SystemTime) -> Usage {
        Usage {
            count: self.usage_count,
            last_used_at: self.last_used_at(now),
        }
    }

    /// One line that names every field, for [`digest`] and for a failure message.
    ///
    /// Tab-separated with the keywords joined by `|`, so the line is one field per
    /// column and a diff of two runs points at the field that moved rather than at
    /// the tuple.
    pub fn canonical_line(&self) -> String {
        format!(
            "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{:?}\n",
            self.index,
            self.title,
            self.keywords.join("|"),
            self.id,
            self.query,
            self.usage_count,
            self.age_days,
            self.kind,
        )
    }
}

/// The generator. One per sequence; two with the same seed are the same sequence.
#[derive(Debug, Clone)]
pub struct RankingGenerator {
    rng: SplitMix64,
    seed: u64,
    drawn: usize,
}

impl Default for RankingGenerator {
    fn default() -> Self {
        Self::new()
    }
}

impl RankingGenerator {
    /// The generator both specs mean: [`SEED`], from draw zero.
    pub fn new() -> Self {
        Self::with_seed(SEED)
    }

    /// The same generator from a different seed, for a test that wants to show a
    /// property holds over more than one sequence.
    pub fn with_seed(seed: u64) -> Self {
        Self {
            rng: SplitMix64::new(seed),
            seed,
            drawn: 0,
        }
    }

    /// The seed this sequence came from — what a failure must print.
    pub fn seed(&self) -> u64 {
        self.seed
    }

    /// How many tuples have been drawn.
    pub fn drawn(&self) -> usize {
        self.drawn
    }

    /// `n` tuples.
    pub fn take(&mut self, n: usize) -> Vec<GeneratedCandidate> {
        (0..n).map(|_| self.draw()).collect()
    }

    /// The next tuple.
    ///
    /// The first [`EDGE_DRAWS`]`.len()` draws are the fixed boundary table; every
    /// draw after that is seeded. See [`EDGE_DRAWS`] for why the boundaries are a
    /// table rather than something the random draws are trusted to reach.
    pub fn draw(&mut self) -> GeneratedCandidate {
        let index = self.drawn;
        self.drawn += 1;

        let (title, keyword_count, usage_count, age_days, kind, query_chars) =
            match EDGE_DRAWS.get(index) {
                Some(edge) => (
                    edge.title.to_owned(),
                    edge.keywords,
                    edge.usage_count,
                    edge.age_days,
                    edge.kind,
                    Some(edge.query_chars),
                ),
                None => (
                    self.draw_title(),
                    self.rng.below(KEYWORDS_MAX as u64 + 1) as usize,
                    self.rng.below(u64::from(USAGE_COUNT_MAX) + 1) as u32,
                    self.rng
                        .between(i64::from(AGE_DAYS_MIN), i64::from(AGE_DAYS_MAX)) as i32,
                    KINDS[self.rng.below(KINDS.len() as u64) as usize],
                    None,
                ),
            };

        let keywords: Vec<String> = (0..keyword_count)
            .map(|_| WORDS[self.rng.below(WORDS.len() as u64) as usize].to_owned())
            .collect();

        let stem = apps::slug(WORDS[self.rng.below(WORDS.len() as u64) as usize]);
        let id = format!("{FIXTURE_NAMESPACE}.{stem}-{index:05}");

        let query = match query_chars {
            Some(n) => self.query_of_length(n),
            None => self.draw_query(&title, &keywords, &stem),
        };

        GeneratedCandidate {
            index,
            title,
            keywords,
            id,
            query,
            usage_count,
            age_days,
            kind,
        }
    }

    /// A title in `1..=`[`TITLE_MAX_CHARS`] chars, across the four classes DIBS-038
    /// names: ASCII words, one emoji, CJK, and the mixture.
    fn draw_title(&mut self) -> String {
        let class = self.rng.below(4);
        let mut title = match class {
            0 => {
                let words = 1 + self.rng.below(3);
                let mut out = String::new();
                for _ in 0..words {
                    if !out.is_empty() {
                        out.push(' ');
                    }
                    out.push_str(WORDS[self.rng.below(WORDS.len() as u64) as usize]);
                }
                out
            }
            1 => EMOJI[self.rng.below(EMOJI.len() as u64) as usize].to_owned(),
            2 => {
                let runs = 1 + self.rng.below(3);
                (0..runs)
                    .map(|_| CJK[self.rng.below(CJK.len() as u64) as usize])
                    .collect()
            }
            _ => format!(
                "{} {}",
                WORDS[self.rng.below(WORDS.len() as u64) as usize],
                CJK[self.rng.below(CJK.len() as u64) as usize],
            ),
        };

        // Clamp in chars. `truncate` takes bytes and would panic mid-codepoint on
        // every CJK and emoji title, which is the whole reason the bound is stated
        // in chars.
        if title.chars().count() > TITLE_MAX_CHARS {
            title = title.chars().take(TITLE_MAX_CHARS).collect();
        }
        if title.is_empty() {
            title.push('a');
        }
        title
    }

    /// A query, from one of five sources.
    ///
    /// **Not uniform noise, and that is the point.** A generator whose queries were
    /// random letters would miss every candidate, and a loop over 20,000 misses
    /// cannot see DIBS-038 criterion 2 at all: with no `Matched` row in the set,
    /// "no `QueryFallback` precedes any `Matched`" is vacuously true — which
    /// `00-meta/authoring-rules.md` §1 calls a test that cannot fail. So four of the
    /// five sources are derived from the candidate and one is noise.
    fn draw_query(&mut self, title: &str, keywords: &[String], stem: &str) -> String {
        match self.rng.below(5) {
            // Empty. The palette's most common state, and the one input for which
            // nucleo returns `Some(0)` for every haystack.
            0 => String::new(),
            // A prefix of the title — the ordinary hit.
            1 => {
                let chars: Vec<char> = title.chars().collect();
                let take = 1 + self.rng.below(chars.len() as u64);
                chars.iter().take(take as usize).collect()
            }
            // The initials of the title's words: `vsc` for "Visual Studio Code",
            // which is DIBS-039's acronym half and the case T-04.2 seeds its corpus
            // with.
            2 => title
                .split_whitespace()
                .filter_map(|word| word.chars().next())
                .collect(),
            // A keyword, or the id stem when there are none — the two non-title
            // strings `best_match` searches, and the only way "matched only through
            // its id" is reached.
            3 => match keywords.first() {
                Some(keyword) => keyword.clone(),
                None => stem.to_owned(),
            },
            // Noise, in `0..=QUERY_MAX_CHARS` chars: the miss, which is what keeps
            // a `Query` candidate's `QueryFallback` tier reachable.
            _ => {
                let n = self.rng.below(QUERY_MAX_CHARS as u64 + 1) as usize;
                self.query_of_length(n)
            }
        }
    }

    /// Exactly `n` chars, drawn from the full alphabet the titles use.
    ///
    /// Exact rather than "up to", because the two query lengths that have to appear
    /// — `0` and [`QUERY_MAX_CHARS`] — are boundaries, and a boundary reached by
    /// chance is a boundary that is one seed away from not being reached.
    fn query_of_length(&mut self, n: usize) -> String {
        (0..n)
            .map(|_| {
                let pool = self.rng.below(3);
                match pool {
                    0 => ASCII_LETTERS[self.rng.below(ASCII_LETTERS.len() as u64) as usize],
                    1 => CJK[self.rng.below(CJK.len() as u64) as usize],
                    _ => EMOJI[self.rng.below(EMOJI.len() as u64) as usize]
                        .chars()
                        .next()
                        .unwrap_or('x'),
                }
            })
            .collect()
    }
}

/// One fixed boundary tuple.
struct EdgeDraw {
    query_chars: usize,
    title: &'static str,
    keywords: usize,
    usage_count: u32,
    age_days: i32,
    kind: ActionKind,
}

/// The boundary tuples every sequence opens with, before the seeded draws begin.
///
/// **Fixed, not hoped for.** A uniform query length over `0..=64` reaches `0` with
/// probability `1 - (64/65)^n`, which at 20,000 draws is a number no reader would
/// question — and it is still a lottery whose outcome depends on [`SEED`]. The
/// boundaries DIBS-038 and T-04.1 criterion 3 name are exactly the inputs that must
/// not be left to a draw: an empty query, a 64-char query, a one-char title, a
/// 60-char title, one emoji, CJK, zero keywords, three keywords, zero usage,
/// 10,000 usage, a 400-day age, a negative age, and all four [`ActionKind`]s.
///
/// Eight rows cover every one of them and each kind twice. The seeded draws then
/// run over the interior, which is what they are good at.
const EDGE_DRAWS: [EdgeDraw; 8] = [
    EdgeDraw {
        query_chars: 0,
        title: "A",
        keywords: 0,
        usage_count: 0,
        age_days: 0,
        kind: ActionKind::Query,
    },
    EdgeDraw {
        query_chars: QUERY_MAX_CHARS,
        title: "Sixty Characters Of Application Name Exactly For The Bounds.",
        keywords: KEYWORDS_MAX,
        usage_count: USAGE_COUNT_MAX,
        age_days: AGE_DAYS_MAX,
        kind: ActionKind::Query,
    },
    EdgeDraw {
        query_chars: 1,
        // One emoji, one grapheme, four bytes: the title that breaks any bound
        // expressed in bytes.
        title: "🐦",
        keywords: 0,
        usage_count: 1,
        age_days: AGE_DAYS_MIN,
        kind: ActionKind::App,
    },
    EdgeDraw {
        query_chars: QUERY_MAX_CHARS,
        title: "漢字検索",
        keywords: KEYWORDS_MAX,
        usage_count: USAGE_COUNT_MAX,
        age_days: AGE_DAYS_MAX,
        kind: ActionKind::Global,
    },
    EdgeDraw {
        query_chars: 0,
        // The case T-04.2's corpus is seeded with: `vsc` is the initials of a
        // three-word name, which is DIBS-039's acronym half.
        title: "Visual Studio Code",
        keywords: 2,
        usage_count: 0,
        age_days: -1,
        kind: ActionKind::Clip,
    },
    EdgeDraw {
        query_chars: 3,
        // The application whose absence this project has already paid for (DIBS-010).
        title: "Keychain Access",
        keywords: 1,
        usage_count: 5_000,
        // The latch cutoff, which the age range straddles.
        age_days: 90,
        kind: ActionKind::Global,
    },
    EdgeDraw {
        query_chars: QUERY_MAX_CHARS,
        title: "Zzzz",
        keywords: 0,
        usage_count: USAGE_COUNT_MAX,
        age_days: 0,
        kind: ActionKind::Clip,
    },
    EdgeDraw {
        query_chars: 2,
        title: "日本語",
        keywords: KEYWORDS_MAX,
        usage_count: 0,
        age_days: AGE_DAYS_MAX,
        kind: ActionKind::App,
    },
];

/// All four kinds, so a draw reaches [`ActionKind::Query`] — the only kind that can
/// be a `QueryFallback`, and therefore the only instrument DIBS-038 criterion 2 has.
const KINDS: [ActionKind; 4] = [
    ActionKind::Clip,
    ActionKind::Query,
    ActionKind::App,
    ActionKind::Global,
];

/// Words for titles, keywords and id stems.
///
/// Ordinary English, because the point of the fixture is the *ranker*, and a pool of
/// random letters would make every fuzzy score a near-tie and hide the thing under
/// test. Short and long, overlapping prefixes on purpose — `pretty`/`preview`,
/// `code`/`colour` — because an overlapping prefix is where a tiebreak shows.
const WORDS: [&str; 24] = [
    "pretty", "preview", "print", "code", "colour", "copy", "decode", "encode", "json", "markdown",
    "notes", "open", "paste", "reveal", "search", "settings", "studio", "terminal", "text",
    "trash", "upper", "visual", "window", "zip",
];

/// One-emoji titles. Four bytes each, one grapheme each.
const EMOJI: [&str; 4] = ["🐦", "📋", "🔍", "✨"];

/// CJK characters, for the class `clips.json`'s hostile fixtures cover for clips.
const CJK: [char; 8] = ['漢', '字', '検', '索', '日', '本', '語', '中'];

/// The ASCII pool a fixed-length query is built from.
const ASCII_LETTERS: [char; 26] = [
    'a', 'b', 'c', 'd', 'e', 'f', 'g', 'h', 'i', 'j', 'k', 'l', 'm', 'n', 'o', 'p', 'q', 'r', 's',
    't', 'u', 'v', 'w', 'x', 'y', 'z',
];

/// The SHA-256 of every tuple's [`GeneratedCandidate::canonical_line`], in order.
///
/// A digest rather than a committed golden file: the thing being pinned is that the
/// sequence did not move, and a 1,000-line fixture checked into the repository would
/// be a thousand lines of diff every time it legitimately did.
pub fn digest(candidates: &[GeneratedCandidate]) -> String {
    let mut hasher = Sha256::new();
    for candidate in candidates {
        hasher.update(candidate.canonical_line().as_bytes());
    }
    hex::encode(hasher.finalize())
}

// ─── The synthetic catalogue ─────────────────────────────────────────────────

/// Twelve application names, for T-04.1 criterion 1 and as the catalogue
/// DIBS-037's corpus starts from.
///
/// Eleven ship with macOS and one does not, which is deliberate: `Visual Studio
/// Code` is the target of `vsc`, the acronym case DIBS-039 is about and the one
/// T-04.2 seeds its corpus with. The ids these produce are the ids the **real**
/// launcher produces for the same names — [`apps::slug`] and [`apps::NAMESPACE`],
/// not a fixture spelling — so an expectation written against this catalogue still
/// means something against a real one.
pub const TWELVE_APPLICATIONS: [&str; 12] = [
    "Visual Studio Code",
    "Safari",
    "Finder",
    "Keychain Access",
    "Terminal",
    "System Settings",
    "Activity Monitor",
    "Mail",
    "Messages",
    "Notes",
    "Preview",
    "Disk Utility",
];

/// An [`ActionSource`] over rows that were never on a disk.
///
/// Holds no path, opens no file, names no search root. Its membership rule is
/// [`apps::AppCatalog`]'s, copied rather than relaxed: **nothing until something has
/// been typed**. `AGENTS.md` §1.5's corollary is why it is not a flag — *"a fake must
/// not accept what production refuses"*, and a catalogue that answered an empty
/// filter would let a corpus assert an ordering the real palette never shows.
///
/// # Reachable from an integration test
///
/// This example is the proof that `src-tauri/tests/` can consume this module: a doc
/// test compiles as an external crate against `dibs_lib`, exactly as an
/// integration test does, so a `#[cfg(test)]` gate anywhere in the chain would stop
/// it compiling.
///
/// ```
/// use dibs_lib::actions::ranking_fixture::{SyntheticCatalogue, TWELVE_APPLICATIONS};
/// use dibs_lib::actions::ActionSource;
///
/// let catalogue = SyntheticCatalogue::from_names(&TWELVE_APPLICATIONS);
/// assert_eq!(catalogue.len(), 12);
///
/// // The launcher's own ids, from the launcher's own `slug`.
/// assert!(catalogue.get("app.visual-studio-code").is_some());
///
/// // The membership rule is `AppCatalog`'s: nothing until something is typed.
/// assert!(catalogue.candidates("").is_empty());
/// assert_eq!(catalogue.candidates("vsc").len(), 12);
/// ```
pub struct SyntheticCatalogue {
    actions: Arc<Vec<Arc<dyn Action>>>,
}

impl SyntheticCatalogue {
    /// A catalogue over `names`, with the ids the real launcher would have given
    /// them.
    ///
    /// De-duplicated by id, first one wins — which is `discover`'s own rule
    /// (`src-tauri/src/actions/apps.rs`, `seen.insert`), so two names that slug to
    /// one id behave here the way two bundles of the same name behave there.
    ///
    /// **No filesystem.** Not a stubbed one, not a temporary one: there is no path
    /// in the type to read. `a_catalogue_from_twelve_names_reads_no_search_path` is
    /// the executable form of that claim, with its positive control.
    pub fn from_names(names: &[&str]) -> Self {
        let mut seen = HashSet::new();
        let actions: Vec<Arc<dyn Action>> = names
            .iter()
            .filter_map(|name| {
                let id = format!("{}.{}", apps::NAMESPACE, apps::slug(name));
                if !seen.insert(id.clone()) {
                    return None;
                }
                Some(Arc::new(FixtureRow {
                    id,
                    title: (*name).to_owned(),
                    keywords: Vec::new(),
                    kind: ActionKind::Global,
                }) as Arc<dyn Action>)
            })
            .collect();

        Self {
            actions: Arc::new(actions),
        }
    }

    /// A catalogue over generated tuples, so DIBS-037's corpus and DIBS-038's loop
    /// draw from one generator rather than two that agree today.
    ///
    /// De-duplicated by id for the same reason as [`Self::from_names`]. Within one
    /// [`RankingGenerator`]'s output ids are already unique — they carry the draw
    /// index — so this only bites a caller who concatenated two sequences.
    pub fn from_generated(candidates: &[GeneratedCandidate]) -> Self {
        let mut seen = HashSet::new();
        let actions: Vec<Arc<dyn Action>> = candidates
            .iter()
            .filter(|candidate| seen.insert(candidate.id.clone()))
            .map(|candidate| candidate_action(candidate))
            .collect();

        Self {
            actions: Arc::new(actions),
        }
    }

    pub fn len(&self) -> usize {
        self.actions.len()
    }

    pub fn is_empty(&self) -> bool {
        self.actions.is_empty()
    }

    /// Every row, filter or no filter — for a caller that wants the catalogue as a
    /// list rather than as a source.
    pub fn rows(&self) -> &[Arc<dyn Action>] {
        &self.actions
    }
}

impl ActionSource for SyntheticCatalogue {
    /// [`apps::AppCatalog`]'s rule, not a looser one. See the type's docs.
    fn candidates(&self, filter: &str) -> Arc<Vec<Arc<dyn Action>>> {
        if filter.trim().is_empty() {
            return super::no_candidates();
        }
        self.actions.clone()
    }

    fn get(&self, id: &str) -> Option<Arc<dyn Action>> {
        self.actions.iter().find(|a| a.id() == id).cloned()
    }

    // `grants` is the trait's default, `Grants::none()`. `AppCatalog` grants
    // `Shell` because its rows launch things; these rows cannot be run at all, so
    // granting anything would be a capability with nothing to spend it on.
}

/// One generated tuple as something [`super::ranking::rank_all`] can score.
///
/// Separate from [`Self`] so a caller can put generated candidates into a
/// [`super::Registry`] instead of into a source — which is how a property loop
/// reaches them without [`super::ranking::MAX_DISCOVERED_ROWS`] trimming the set it
/// is asserting over.
pub fn candidate_action(candidate: &GeneratedCandidate) -> Arc<dyn Action> {
    Arc::new(FixtureRow {
        id: candidate.id.clone(),
        title: candidate.title.clone(),
        keywords: candidate.keywords.clone(),
        kind: candidate.kind,
    })
}

/// A row that exists to be *ranked* and never to be run.
///
/// Owned `String` keywords, which is why this is not
/// `super::test_support::FakeAction`: that one holds `Vec<&'static str>` and a
/// generated keyword is not `'static`. (It is also `#[cfg(test)]`, so an integration
/// test could not see it either way.)
struct FixtureRow {
    id: String,
    title: String,
    keywords: Vec<String>,
    kind: ActionKind,
}

#[async_trait]
impl Action for FixtureRow {
    fn id(&self) -> &str {
        &self.id
    }

    fn title(&self) -> &str {
        &self.title
    }

    fn keywords(&self) -> Vec<&str> {
        self.keywords.iter().map(String::as_str).collect()
    }

    fn kind(&self) -> ActionKind {
        self.kind
    }

    fn needs(&self) -> &[Permission] {
        &[]
    }

    fn applies_to(&self, _clip: &Clip) -> bool {
        true
    }

    fn preferred_kinds(&self) -> &[ClipKind] {
        &[]
    }

    /// Refuses, naming itself.
    ///
    /// An error rather than an `Ok` that does nothing: a fixture row reaching a run
    /// path means a test wired a ranking fixture into execution, and that is a
    /// defect the test should hear about. `AGENTS.md` §1.1's rule in its
    /// non-UI form — a failure must not be something only a log knows.
    async fn run(&self, _ctx: &ActionContext) -> Result<ActionResult> {
        Err(ActionError::Failed(format!(
            "'{}' is a ranking fixture and has nothing to run; \
             it exists to be scored by `ranking`, not executed",
            self.id
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::frecency::{self, InMemoryFrecency};
    use crate::actions::ranking::{rank_all, MatchTier};
    use crate::actions::{Grants, Registry};

    /// The `now` every test here measures an age against. Far enough from
    /// `UNIX_EPOCH` that a 400-day age does not saturate.
    fn now() -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(1_800_000_000)
    }

    // ── criterion 1: the catalogue reads nothing ─────────────────────────

    #[test]
    fn a_catalogue_from_twelve_names_reads_no_search_path_and_writes_no_bundle() {
        // T-04.1 criterion 1, and the criterion is the *absence* of a filesystem
        // read: a `TempDir` passes a naive determinism test and still fails
        // DIBS-037 criterion 5, because a temporary directory is deterministic and
        // is still the machine's filesystem.
        let catalogue = SyntheticCatalogue::from_names(&TWELVE_APPLICATIONS);
        assert_eq!(catalogue.len(), 12, "twelve names, twelve rows");

        // The ids are the launcher's own, so an expectation written here still
        // means something against a real catalogue.
        assert!(
            catalogue.get("app.visual-studio-code").is_some(),
            "ids come from apps::slug and apps::NAMESPACE: {:?}",
            catalogue
                .rows()
                .iter()
                .map(|a| a.id().to_owned())
                .collect::<Vec<_>>()
        );

        // ── the absence, and its positive control ──
        //
        // An empty name list must give an empty catalogue. If construction
        // consulted `default_search_paths()` the answer would be whatever this
        // machine has installed instead. The control below is what makes the
        // empty answer evidence rather than a walk that found nothing: it proves
        // the roots this machine *does* have are not empty, so "zero rows from
        // zero names" is the construction's answer.
        assert!(
            SyntheticCatalogue::from_names(&[]).is_empty(),
            "an empty name list that produced rows would mean a root was read"
        );

        let roots = apps::default_search_paths();
        assert_eq!(roots.len(), 5, "the five roots DIBS-037 c.5 enumerates: {roots:?}");
        let installed = apps::discover(&roots);
        if installed.len() <= 12 {
            // The pattern `the_defaults_reach_finder_and_keychain_access_on_this_mac`
            // uses: a machine-dependent control skips loudly rather than being
            // hidden behind `#[ignore]`, because an `#[ignore]`d control is a
            // control nobody runs.
            eprintln!(
                "control skipped: this machine's five roots hold only {} applications, \
                 which cannot be told apart from the synthetic twelve",
                installed.len()
            );
            return;
        }
        assert!(
            installed.len() > 12,
            "positive control: the real roots must hold more than the synthetic \
             twelve, or 'twelve rows' proves nothing"
        );
        // And the synthetic catalogue is not merely *a* subset of the machine —
        // it is independent of it. Ranking it twice against the same inputs is
        // the determinism half; this is the synthetic half.
        assert_ne!(
            catalogue.len(),
            installed.len(),
            "the synthetic catalogue must not be the machine's"
        );
    }

    #[test]
    fn the_catalogue_module_names_no_filesystem_type() {
        // The other half of criterion 1 — "creates no `TempDir`" — is a claim about
        // this module's source, so it is asserted against this module's source.
        // Reading the file rather than trusting the absence of a compile error,
        // because `tempfile` is a dev-dependency and would compile here.
        let source = include_str!("ranking_fixture.rs");

        // The positive control: the read found this file and not an empty string.
        assert!(
            source.contains("pub struct SyntheticCatalogue"),
            "control: the source read did not reach this module"
        );

        // Scoped to the module's own code: everything above `mod tests`, with the
        // comment lines dropped. The test module below is excluded on purpose and
        // it is not a loophole — it names every forbidden token, because the
        // positive control for "no search root is read" *is* a real
        // `default_search_paths` walk, and this list is a literal array two
        // assertions down from here.
        // Split on the test module's own opening lines, anchored to column zero.
        // `#[cfg(test)]` alone is wrong and the control below caught it: the module
        // docs name the attribute four times while explaining why it is *not* used,
        // so splitting on the bare attribute cut the scope above the type.
        let before_tests = source
            .split("\n#[cfg(test)]\nmod tests {")
            .next()
            .expect("split always yields one part");
        assert!(
            before_tests.contains("impl ActionSource for SyntheticCatalogue"),
            "control: the scope cut above the type it is meant to cover"
        );
        assert!(
            before_tests.len() < source.len(),
            "control: the test module was not excluded, so this checks itself"
        );

        let code: String = before_tests
            .lines()
            .filter(|line| !line.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n");

        // The positive control for the *filter*: a token that is only ever in a
        // comment must be gone, and one that is only ever in code must remain.
        assert!(
            !code.contains("TempDir"),
            "control: 'TempDir' appears only in the module docs, so the comment \
             filter did not run"
        );
        assert!(code.contains("fn from_names"), "control: the filter ate the code");

        for forbidden in [
            "tempfile",
            "std::fs",
            "fs::read",
            "fs::write",
            "read_dir",
            "default_search_paths",
            "Path",
        ] {
            assert!(
                !code.contains(forbidden),
                "'{forbidden}' in the construction path: a catalogue that touches a \
                 filesystem fails DIBS-037 criterion 5 even when it is deterministic"
            );
        }
    }

    #[test]
    fn a_synthetic_catalogue_offers_nothing_until_something_is_typed() {
        // `AppCatalog`'s membership rule, copied rather than relaxed. A fake that
        // answered an empty filter would let a corpus assert an ordering the real
        // palette never shows (AGENTS.md §1.5's corollary).
        let catalogue = SyntheticCatalogue::from_names(&TWELVE_APPLICATIONS);
        assert!(catalogue.candidates("").is_empty());
        assert!(
            catalogue.candidates("   ").is_empty(),
            "whitespace is not something typed, the same way `supports` reads it"
        );
        assert_eq!(catalogue.candidates("vsc").len(), 12);
    }

    #[test]
    fn two_names_that_slug_to_one_id_keep_the_first() {
        // `discover`'s own first-one-wins rule. Not cosmetic: the id is the
        // frecency key, so two rows sharing one would pool a user's learning
        // across two different applications.
        let catalogue = SyntheticCatalogue::from_names(&["Disk Utility", "disk  utility!"]);
        assert_eq!(catalogue.len(), 1);
        assert_eq!(catalogue.rows()[0].title(), "Disk Utility");
    }

    // ── criterion 2: the sequence is reproducible ────────────────────────

    #[test]
    fn the_generator_is_reproducible_from_its_seed_in_one_process() {
        // T-04.1 criterion 2, first half.
        let first = RankingGenerator::new().take(SAMPLE_1000);
        let second = RankingGenerator::new().take(SAMPLE_1000);

        assert_eq!(first.len(), SAMPLE_1000);
        assert_eq!(
            first, second,
            "two generators from seed {SEED:#x} produced different sequences"
        );

        // Drawing in two batches must give the same sequence as drawing in one, or
        // the generator has state a caller can disturb by asking differently.
        let mut split = RankingGenerator::new();
        let mut batched = split.take(37);
        batched.extend(split.take(SAMPLE_1000 - 37));
        assert_eq!(first, batched, "the draw sequence depends on the batch size");
    }

    #[test]
    fn the_generator_is_reproducible_across_processes() {
        // T-04.1 criterion 2, second half — the one a single test run cannot reach
        // on its own. `DIGEST_1000` was measured in a different process, so this
        // assertion compares two processes' answers.
        let drawn = RankingGenerator::new().take(SAMPLE_1000);
        let measured = digest(&drawn);

        // Printed, so `cargo test <this> -- --nocapture` run twice can be diffed
        // rather than believed.
        println!("seed={SEED:#x} draws={SAMPLE_1000} digest={measured}");

        assert_eq!(
            measured, DIGEST_1000,
            "\nseed {SEED:#x}, {SAMPLE_1000} draws.\n\
             If you changed the generator deliberately, update DIGEST_1000 in the \
             same commit and say in the message what moved.\n\
             If you did not, the generator is not reproducible across processes, \
             which is the defect — not this constant."
        );
    }

    #[test]
    fn a_different_seed_is_a_different_sequence() {
        // The counterweight to the two tests above: they would both pass against a
        // generator that ignored its seed and returned a constant.
        let seeded = RankingGenerator::new().take(64);
        let other = RankingGenerator::with_seed(SEED ^ 1).take(64);
        assert_ne!(
            seeded, other,
            "the sequence does not depend on the seed, so 'seeded' means nothing"
        );
        assert_eq!(RankingGenerator::new().seed(), SEED);
    }

    #[test]
    fn every_draw_carries_its_index_and_a_registrable_id() {
        // The index is what a failure needs beside the seed, and the id has to
        // satisfy `Registry::register` or a property loop cannot put a generated
        // candidate anywhere.
        let drawn = RankingGenerator::new().take(SAMPLE_1000);
        let mut registry = Registry::new();
        for (position, candidate) in drawn.iter().enumerate() {
            assert_eq!(candidate.index, position);
            let (namespace, verb) = candidate
                .id
                .split_once('.')
                .unwrap_or_else(|| panic!("id '{}' is not namespace.verb", candidate.id));
            assert_eq!(namespace, FIXTURE_NAMESPACE);
            assert!(!verb.is_empty() && !verb.contains('.'), "verb '{verb}'");
            registry
                .register(candidate_action(candidate))
                .unwrap_or_else(|e| panic!("draw {} is not registrable: {e}", candidate.index));
        }
        assert_eq!(registry.len(), SAMPLE_1000, "ids are not unique");
    }

    // ── criterion 3: the declared bounds are reached ─────────────────────

    #[test]
    fn twenty_thousand_draws_reach_every_declared_bound() {
        // T-04.1 criterion 3. Every bound, not only the three the criterion names,
        // because a generator that reaches the two it is checked on and misses the
        // others is a generator whose table is a wish.
        let drawn = RankingGenerator::new().take(SAMPLE_20_000);
        assert_eq!(drawn.len(), SAMPLE_20_000);

        let query_chars: Vec<usize> = drawn.iter().map(|c| c.query.chars().count()).collect();
        let title_chars: Vec<usize> = drawn.iter().map(|c| c.title.chars().count()).collect();

        // The two query boundaries the criterion names.
        assert!(
            query_chars.contains(&0),
            "no empty query in {SAMPLE_20_000} draws (seed {SEED:#x})"
        );
        assert!(
            query_chars.contains(&QUERY_MAX_CHARS),
            "no {QUERY_MAX_CHARS}-char query in {SAMPLE_20_000} draws (seed {SEED:#x})"
        );
        // …and nothing past them, since a query longer than the latch cap is one
        // the product would truncate.
        assert!(
            query_chars.iter().all(|n| *n <= QUERY_MAX_CHARS),
            "a query longer than the latch cap {QUERY_MAX_CHARS}"
        );

        // Titles: 1 to 60 chars, never zero — a zero-length title is not an input
        // the ranker can receive, since `bundle_at` refuses an empty name.
        assert!(title_chars.iter().all(|n| *n >= 1 && *n <= TITLE_MAX_CHARS));
        assert!(
            drawn.iter().any(|c| c.title.chars().count() == 1),
            "no one-char title"
        );
        assert!(
            drawn
                .iter()
                .any(|c| c.title.chars().count() == TITLE_MAX_CHARS),
            "no {TITLE_MAX_CHARS}-char title"
        );
        assert!(
            drawn.iter().any(|c| EMOJI.contains(&c.title.as_str())),
            "no one-emoji title, which DIBS-038 names explicitly"
        );
        assert!(
            drawn.iter().any(|c| c.title.chars().any(|ch| CJK.contains(&ch))),
            "no CJK title"
        );

        // Keywords: 0 to 3, both ends present.
        assert!(drawn.iter().all(|c| c.keywords.len() <= KEYWORDS_MAX));
        assert!(drawn.iter().any(|c| c.keywords.is_empty()));
        assert!(drawn.iter().any(|c| c.keywords.len() == KEYWORDS_MAX));

        // Usage: 0 to 10,000, both ends present.
        assert!(drawn.iter().all(|c| c.usage_count <= USAGE_COUNT_MAX));
        assert!(drawn.iter().any(|c| c.usage_count == 0));
        assert!(drawn.iter().any(|c| c.usage_count == USAGE_COUNT_MAX));

        // Age: the 400-day end DIBS-038 names, and the negative end its *reason*
        // names. See the refusal recorded on `AGE_DAYS_MIN`: an age above 400 days
        // would be outside DIBS-038's declared table and would still not reach the
        // clamp, because the clamp is on a future timestamp.
        assert!(drawn
            .iter()
            .all(|c| c.age_days >= AGE_DAYS_MIN && c.age_days <= AGE_DAYS_MAX));
        assert!(
            drawn.iter().any(|c| c.age_days == AGE_DAYS_MAX),
            "no {AGE_DAYS_MAX}-day age"
        );
        assert!(
            drawn.iter().any(|c| c.age_days < 0),
            "no negative age, so the clamp at frecency.rs:147-149 is unreached"
        );

        // All four kinds, including the one that is unreachable in production.
        for kind in KINDS {
            assert!(
                drawn.iter().any(|c| c.kind == kind),
                "no {kind:?} candidate in {SAMPLE_20_000} draws"
            );
        }
    }

    #[test]
    fn a_negative_age_is_a_future_timestamp_and_the_clamp_absorbs_it() {
        // Why `AGE_DAYS_MIN` is negative rather than larger than 400. The clamp
        // under test is `duration_since(...).unwrap_or(ZERO)` at
        // `frecency.rs:147-149`, which only fires for a `last_used_at` after `now`.
        let drawn = RankingGenerator::new().take(SAMPLE_20_000);
        let future = drawn
            .iter()
            .find(|c| c.age_days < 0)
            .expect("the edge table guarantees one");

        assert!(future.last_used_at(now()) > now(), "a negative age is the future");

        // The clamp's observable effect: a future timestamp scores as if the use
        // were just now, rather than amplifying without bound.
        let as_if_fresh = GeneratedCandidate {
            age_days: 0,
            ..future.clone()
        };
        assert_eq!(
            frecency::factor(Some(&future.usage(now())), now()),
            frecency::factor(Some(&as_if_fresh.usage(now())), now()),
            "an unclamped 0.5^negative would make the future row score higher"
        );

        // And the 400-day end, for contrast: old, but not clamped.
        let ancient = drawn
            .iter()
            .find(|c| c.age_days == AGE_DAYS_MAX && c.usage_count > 0)
            .expect("the edge table guarantees one");
        let factor = frecency::factor(Some(&ancient.usage(now())), now());
        assert!(
            factor > 1.0 && factor < 1.01,
            "a {AGE_DAYS_MAX}-day-old use should have decayed to almost nothing: {factor}"
        );
    }

    // ── criterion 4: one generator over this domain ──────────────────────

    #[test]
    fn this_is_the_only_seeded_generator_over_the_ranking_domain() {
        // T-04.1 criterion 4, in the form that is true and falsifiable rather than
        // the form it was written in.
        //
        // The criterion as written — "exactly one seeded generator type in
        // `src-tauri/src/actions/`" — is already false, and was before this module
        // existed: `calc.rs`'s
        // `the_row_and_the_clipboard_never_disagree_about_the_number` runs 40,000
        // money chains off a fixed LCG seeded `0x2026_0923`. Asserting the literal
        // count would put a bounty on deleting that test, which is the cheapest way
        // to make it pass and makes the product worse.
        //
        // So the assertion is DIBS-038 criterion 4's actual reason — "two generators
        // over the same domain is two things to keep in step" — scoped to the
        // domain: the ranking tuple. `calc.rs`'s is over arithmetic, and is named
        // here as the one permitted exception so that a *third* generator cannot
        // arrive quietly.
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/actions");
        let mut files: Vec<std::path::PathBuf> = std::fs::read_dir(&dir)
            .unwrap_or_else(|e| panic!("cannot read {}: {e}", dir.display()))
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|e| e == "rs"))
            .collect();
        files.sort();

        // The positive control. If the read silently found nothing, every assertion
        // below would pass over an empty set.
        assert!(
            files.len() > 8,
            "control: only {} .rs files under {} — the enumeration failed",
            files.len(),
            dir.display()
        );
        assert!(
            files.iter().any(|p| p.ends_with("ranking_fixture.rs")),
            "control: the enumeration did not find this module"
        );

        // A seeded generator is a `wrapping_mul` over a `u64` state advanced per
        // draw. That is what both this module's SplitMix64 and `calc.rs`'s LCG are,
        // and it is the shape a third one would have.
        let mut carriers: Vec<String> = Vec::new();
        for path in &files {
            let source = std::fs::read_to_string(path)
                .unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()));
            let code: String = source
                .lines()
                .filter(|line| {
                    let trimmed = line.trim_start();
                    !trimmed.starts_with("//")
                })
                .collect::<Vec<_>>()
                .join("\n");
            if code.contains("wrapping_mul") {
                carriers.push(
                    path.file_name()
                        .expect("a file has a name")
                        .to_string_lossy()
                        .into_owned(),
                );
            }
        }

        assert_eq!(
            carriers,
            vec!["calc.rs".to_owned(), "ranking_fixture.rs".to_owned()],
            "a seeded generator arrived in src-tauri/src/actions/ that is neither \
             this module's nor calc.rs's money-chain LCG. If it is over the ranking \
             tuple, it is the second one DIBS-038 criterion 4 forbids — use \
             RankingGenerator. If it is over some other domain, add it here with \
             its domain named."
        );
    }

    #[test]
    fn one_generator_feeds_both_a_catalogue_and_a_ranked_set() {
        // The `shares` edge made executable: the same draw sequence becomes
        // DIBS-037's synthetic catalogue and DIBS-038's ranked set, with no second
        // generator between them.
        let drawn = RankingGenerator::new().take(256);

        // DIBS-037's side: a catalogue, ranked as a discovered source.
        let catalogue = SyntheticCatalogue::from_generated(&drawn);
        assert_eq!(catalogue.len(), 256);

        let registry = Registry::new();
        let frecency_store = InMemoryFrecency::new();
        for candidate in &drawn {
            frecency_store.seed(&candidate.id, None, candidate.usage(now()));
        }
        let ctx = ActionContext::global()
            .with_query("co")
            .with_grants(Grants::everything());

        let ranked = rank_all(
            &registry,
            &catalogue,
            &ctx,
            "co",
            &frecency_store,
            now(),
        );

        // Ranked twice, same answer — the determinism half of DIBS-037 criterion 5,
        // over a catalogue that never touched a disk.
        let again = rank_all(
            &registry,
            &catalogue,
            &ctx,
            "co",
            &frecency_store,
            now(),
        );
        let ids = |rows: &[crate::actions::ranking::Ranked]| -> Vec<String> {
            rows.iter().map(|r| r.action.id().to_owned()).collect()
        };
        assert_eq!(ids(&ranked), ids(&again), "the same catalogue ranked differently");

        // And the set is not empty, or the determinism claim is over nothing.
        assert!(
            !ranked.is_empty(),
            "no generated candidate matched 'co', so this asserts nothing"
        );
        // Every row is a real `Matched` — a discovered source cannot produce a
        // `QueryFallback`, because `MAX_DISCOVERED_ROWS` and the tier are
        // independent and `rank_all` only keeps a fallback for an `ActionKind::Query`
        // the *context* supports.
        assert!(
            ranked.iter().all(|r| r.tier == MatchTier::Matched
                || r.action.kind() == ActionKind::Query),
            "a non-Query candidate survived a fuzzy miss"
        );
    }

    #[test]
    fn a_fixture_row_refuses_to_run() {
        // It exists to be scored. An `Ok` here would let a test assert a verb
        // "works" against a row with no behaviour at all.
        let candidate = RankingGenerator::new().take(1).remove(0);
        let action = candidate_action(&candidate);
        let result = crate::actions::test_support::block_on(
            action.run(&ActionContext::global().with_grants(Grants::everything())),
        );
        assert!(matches!(result, Err(ActionError::Failed(_))), "{result:?}");
    }

    #[test]
    fn the_edge_table_covers_what_it_claims_to() {
        // The table is load-bearing: criterion 3's boundaries are reached because
        // these eight rows reach them, not because 20,000 draws probably do. If a
        // row is edited, this is what says which boundary left the set.
        let edges = RankingGenerator::new().take(EDGE_DRAWS.len());

        assert_eq!(
            EDGE_DRAWS[1].title.chars().count(),
            TITLE_MAX_CHARS,
            "the 60-char edge title is not 60 chars"
        );
        assert!(edges.iter().any(|c| c.query.is_empty()));
        assert!(edges
            .iter()
            .any(|c| c.query.chars().count() == QUERY_MAX_CHARS));
        assert!(edges.iter().any(|c| c.age_days < 0));
        assert!(edges.iter().any(|c| c.age_days == AGE_DAYS_MAX));
        assert!(edges.iter().any(|c| c.usage_count == USAGE_COUNT_MAX));
        assert!(edges.iter().any(|c| c.usage_count == 0));
        assert!(edges.iter().any(|c| c.keywords.len() == KEYWORDS_MAX));
        assert!(edges.iter().any(|c| c.keywords.is_empty()));
        for kind in KINDS {
            assert!(
                edges.iter().any(|c| c.kind == kind),
                "the edge table misses {kind:?}"
            );
        }
    }
}
