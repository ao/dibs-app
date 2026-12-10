//! Clipboard search: what is indexed, the four modes, and how old databases catch up.
//!
//! Three defects lived here, and all three had the same shape — a search that
//! looks like it works.
//!
//! 1. **Anything past 4 KiB was unfindable.** `list_clips` filtered on
//!    `clips.preview_text`, which `capture::pipeline::preview_text` caps at
//!    [`crate::contracts::PREVIEW_TEXT_MAX_BYTES`] (4096). A word 5 KiB into a
//!    copied document could not be found, and the failure was invisible: it
//!    reads exactly like "Dibs lost my clip".
//! 2. **The FTS index was maintained and never queried.** Migration 1 built
//!    `clips_fts` over the preview column with three triggers and nothing ever
//!    said `MATCH`, so every insert paid for an index and every keystroke did a
//!    full-table `LIKE '%…%'` scan, which no index can serve.
//! 3. **`clipboard.searchMode` was declared and never read.** Four modes in the
//!    schema, a matcher in the renderer, and nothing on this side of the wire.
//!
//! ## What is indexed, and what that costs
//!
//! `clip_search` (migration 5, reshaped by 6) is an FTS5 table over **the clip's
//! name followed by its full plain text**, capped at [`SEARCH_TEXT_MAX_BYTES`],
//! with `tokenize = 'trigram'`.
//!
//! The name comes first, and it is not decoration. It lives in
//! `meta.`[`clips::META_LABEL_KEY`], not in any column search used to touch, so the
//! first version of this module indexed the text and nothing else — and naming a
//! clip "prod deploy token" then typing "prod deploy" returned **zero rows**. That
//! is worse than the defect this module was written to fix: the renderer used to
//! catch it (`results.ts` matches `clipLabel` separately), so making this side
//! authoritative *removed* a working feature while leaving the name on screen,
//! looking indexed. One field, one separator, and every mode gets it with no second
//! query path — see [`indexed_body`].
//!
//! Three choices about the index itself, each with a bill attached:
//!
//! | Choice | Why | What it costs |
//! |---|---|---|
//! | full text, not the preview | the 5 KiB word is the defect | index grows with the text, not with the row count |
//! | `trigram`, not `unicode61` | `unicode61` indexes *words*, so `oobar` stops finding `foobar` — a recall regression against the `LIKE` this replaces | a trigram index is ~3–5x the text it indexes; `unicode61` is ~0.5x |
//! | content stored (not `content=''`) | fuzzy and regex have to *read* the text, and a contentless table cannot give it back | one capped copy of the text per clip |
//!
//! Measured on this machine (SQLite 3.51): 4.9 MB of prose over 20,000 rows
//! indexes in 0.4 s and occupies 23 MB; a single 259 KB document indexes in
//! ~0.1 s. So the per-clip write cost at the cap is ~10 ms — inside the capture
//! poller's 200 ms budget — and the storage cost is the reason for the cap: the
//! design targets a million rows, and an uncapped trigram index over a 50 MB
//! log paste would be a quarter-gigabyte of index for one clip.
//!
//! Beyond [`SEARCH_TEXT_MAX_BYTES`] the tail is **not** searchable. That is a
//! real limit, stated rather than hidden: the flavour still holds every byte, so
//! the clip pastes in full, and 128 KiB is 32x what was searchable before.
//!
//! ## The mode arrives with the query
//!
//! [`search`] takes `mode` as an argument, and so does `ipc::commands::list_clips`:
//! **a request describes itself.** The command used to read `clipboard.searchMode`
//! off the settings store instead, and that out-of-band read made a race available
//! that neither side's tests could see. The in-panel mode chip writes the setting
//! *optimistically* — the renderer's own state flips at once and the refetch is
//! scheduled 60 ms later — so a `set_setting` that had not committed yet meant this
//! module answered the new query in the **old** mode; and the `settings:changed`
//! that followed carried a value the renderer already held, so no state changed and
//! nothing refetched again. The user was left looking at results from the mode they
//! had just switched away from, with no further event coming. The same read is why
//! the renderer's fetch was once able to stop depending on the mode at all and
//! nothing noticed.
//!
//! So there is no `SearchMode::from_settings`: a caller that does not name a mode
//! cannot compile, and one that names a mode this build does not know is refused by
//! [`SearchMode::parse`] rather than quietly answered in `fuzzy`.
//!
//! ## Which modes use the index
//!
//! | Mode | How it runs | Uses the index |
//! |---|---|---|
//! | `exact` | trigram `MATCH` — a phrase of trigrams is a substring match | yes |
//! | `mixed` | `exact` via the index, unioned with a bounded subsequence scan | partly |
//! | `fuzzy` | bounded scan, subsequence matcher | no — see below |
//! | `regex` | bounded scan, compiled `regex::Regex` | no — see below |
//!
//! Fuzzy and regex cannot use an inverted index, and no amount of schema fixes
//! that: a subsequence (`ret fn` in `retry function`) has no contiguous key to
//! look up, and a regular expression is not a term. What they get instead is a
//! **bound**: [`SCAN_MAX_ROWS`] rows or [`SCAN_MAX_BYTES`] of text, whichever
//! comes first, walked in the order the list will draw them so pinned clips are
//! always examined and the newest are examined next. That is strictly better
//! than the status quo, which fetched 5,000 unfiltered rows over IPC
//! (`useClips.MAX_FETCH`) and matched them in the renderer.
//!
//! ## Secrets
//!
//! `clips::set_secret` hides a clip by replacing `preview_text` with the clip's
//! name. This module is the second half of that promise: a clip's row in
//! `clip_search` holds its name and nothing else while it is hidden — which is also
//! why indexing the name costs the secrets story nothing. It is the *body* that is
//! withheld, and the name was always the part a hidden clip is supposed to be found
//! by. **A search that can find a hidden clip's contents is a security regression,
//! not a search feature**, so the *hiding* direction is enforced by a trigger
//! (`clip_search_secret`, migration 5) rather than by this module remembering to
//! call something — any write that sets `meta.secret` scrubs the index, whoever
//! made it. Only the *revealing* direction is application code, because it needs
//! the flavour on disk and SQL cannot read a file.
//!
//! The backfill below applies the same rule, which is not optional: a backfill
//! that re-derived a hidden clip's body from its flavour would put the secret
//! back in the index months after the user hid it.

use super::clips::{self, CLIP_COLUMNS};
use super::normalize::{self, Accents};
use super::{Result, Store, StoreError};
use crate::contracts::Clip;
use crate::settings::Settings;
use regex::{Regex, RegexBuilder};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::HashSet;

// Rows a read stepped through, for the tests that assert a page costs a page.
// `EXPLAIN` cannot see this: a plan that reads off an index in order looks the same
// whether the code stops after `limit` rows or steps to the end of a run of ties —
// which under `numberOfCopies` is the whole history (the verifier measured 3.7 s to
// open the panel over a million clips).
#[cfg(test)]
thread_local! {
    static ROWS_STEPPED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    // Sorted index reads made, for the tests that assert which read answered: both are
    // exact, so no result can tell them apart.
    static SORTED_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[inline]
fn stepped() {
    #[cfg(test)]
    ROWS_STEPPED.with(|c| c.set(c.get() + 1));
}

#[inline]
fn sorted_read() {
    #[cfg(test)]
    SORTED_READS.with(|c| c.set(c.get() + 1));
}
use std::time::{Duration, Instant};

/// The most text one clip contributes to the index.
///
/// 128 KiB: 32x [`crate::contracts::PREVIEW_TEXT_MAX_BYTES`], 2x
/// [`crate::contracts::INLINE_BLOB_MAX_BYTES`] (so a text flavour that lives in
/// SQLite is always indexed whole), and about 20,000 words — larger than any
/// document a person copies to paste somewhere else. The cap exists because the
/// index is ~3–5x the text: without it, one `cat huge.log | pbcopy` decides how
/// big the database is.
pub const SEARCH_TEXT_MAX_BYTES: usize = 128 * 1024;

/// Shortest query the trigram index can answer at all. FTS5's trigram tokenizer
/// produces no tokens for one or two characters, so a shorter query silently
/// matches nothing — which is why [`search`] routes it to the scan instead.
const TRIGRAM_MIN_CHARS: usize = 3;

/// Rows a scanning mode (fuzzy, regex, or a 1–2 character exact query) will
/// examine before it stops.
///
/// 4x what the renderer used to fetch, so no mode loses recall in this change.
/// The bound is what makes an unindexable query safe on a million-row history:
/// the scan walks in display order, so what it does examine is what the user was
/// most likely looking at.
const SCAN_MAX_ROWS: usize = 20_000;

/// Text a scanning mode will read before it stops. Binds first on a history of
/// long clips, where 20,000 rows could be gigabytes.
const SCAN_MAX_BYTES: usize = 16 * 1024 * 1024;

/// Rows the backfill reads per statement. Small enough that a step honours its
/// deadline promptly, large enough that the per-statement overhead disappears.
const BACKFILL_CHUNK: usize = 64;

/// How much of the backfill a [`search`] call is allowed to do on its way in.
///
/// Deliberately tiny. This is the safety net for a build whose startup never
/// calls [`backfill_step`] — the index converges by being used — and it rides on
/// a keystroke, so 3 ms is the whole budget. See [`BACKFILL_BACKGROUND`] for the
/// budget a background task should use.
pub const BACKFILL_NUDGE: BackfillBudget = BackfillBudget {
    max_rows: 64,
    max_bytes: 512 * 1024,
    time: Duration::from_millis(3),
};

/// The budget for a background backfill task: big enough to finish a large
/// history in a few dozen steps, short enough that each step releases the
/// connection to the capture poller and the panel.
pub const BACKFILL_BACKGROUND: BackfillBudget = BackfillBudget {
    max_rows: 2_000,
    max_bytes: 8 * 1024 * 1024,
    time: Duration::from_millis(250),
};

/// Compiled-program ceiling for a user-typed regular expression.
///
/// `regex` is a finite-automata engine with no backtracking, so the pattern that
/// hangs every other search box — `(a+)+$` — is linear here and needs no
/// timeout. What is left to bound is *compilation*: a pattern like `a{1000}{1000}`
/// expands to an enormous program, and this is the limit that turns that into a
/// message instead of a memory spike.
const REGEX_SIZE_LIMIT: usize = 1 << 20;

/// The four values `clipboard.searchMode` may hold, paired with the string the
/// setting stores.
///
/// One table, because the schema entry (`settings/schema.rs`) and the parser have
/// to offer the same set: a mode the settings UI can select and this file cannot
/// parse is the "setting that lies" this work exists to remove.
/// `the_modes_this_file_parses_are_exactly_the_modes_the_schema_offers` is what
/// keeps them together.
static MODES: &[(&str, SearchMode)] = &[
    ("exact", SearchMode::Exact),
    ("fuzzy", SearchMode::Fuzzy),
    ("regex", SearchMode::Regex),
    ("mixed", SearchMode::Mixed),
];

/// How a query is interpreted. Mirrors `src/surfaces/clipboard/search.ts`'s
/// `SearchMode`, because the renderer highlights what this narrowed: a mode that
/// meant something different on each side would paint no spans on rows it had
/// just been handed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchMode {
    /// Every literal occurrence, case-insensitively. Substring, not word —
    /// `oobar` finds `foobar`, exactly as the `LIKE` this replaces did.
    Exact,
    /// The letters in order, not necessarily adjacent: `ret fn` finds
    /// `retry function`. Whitespace in the query is ignored.
    Fuzzy,
    /// A regular expression. Bounded by construction — see [`REGEX_SIZE_LIMIT`].
    Regex,
    /// The phrase if you typed one, otherwise the letters. Maccy's own "mixed".
    Mixed,
}

impl SearchMode {
    /// The mode a request names, or a message its caller can act on.
    ///
    /// **`Err`, never a fallback**, and that is the whole reason this is a function
    /// rather than a `match` at the call site. The mode is an argument of
    /// `ipc::commands::list_clips` now (see this module's header), so a value this
    /// build cannot parse means the caller and this build disagree about what the
    /// four modes *are* — and answering in `fuzzy` anyway would return a page of
    /// results from a mode nobody asked for, which is §1.1 with an answer attached:
    /// the panel looks like it is searching and is searching for something else.
    /// The predecessor of this function read the setting itself and fell back, and
    /// that is exactly what let the two sides disagree about which mode a query ran
    /// in.
    ///
    /// The message names the offending value *and* the modes that work, both taken
    /// from [`MODES`], so it can never advertise a mode this file cannot parse.
    pub fn parse(value: &str) -> std::result::Result<Self, String> {
        MODES
            .iter()
            .find(|(name, _)| *name == value)
            .map(|(_, mode)| *mode)
            .ok_or_else(|| {
                let known: Vec<&str> = MODES.iter().map(|(name, _)| *name).collect();
                format!(
                    "unknown search mode {value:?}; expected one of {}",
                    known.join(", ")
                )
            })
    }
}

static SORT_WIRE_VALUES: &[(&str, SortBy)] = &[
    ("lastCopiedAt", SortBy::LastCopiedAt),
    ("firstCopiedAt", SortBy::FirstCopiedAt),
    ("numberOfCopies", SortBy::NumberOfCopies),
];

/// The order the list draws, from `clipboard.sortBy` (spec §7.3).
///
/// An enum rather than the column string, because the same choice has to be
/// expressed twice — as SQL for the paths SQLite orders, and as a comparator for
/// the paths that merge two sources and therefore sort in Rust. Two spellings of
/// one setting is how a list ends up ordered differently in two modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortBy {
    FirstCopiedAt,
    LastCopiedAt,
    NumberOfCopies,
}

impl SortBy {
    pub fn parse(value: &str) -> std::result::Result<Self, String> {
        SORT_WIRE_VALUES
            .iter()
            .find(|(name, _)| *name == value)
            .map(|(_, sort)| *sort)
            .ok_or_else(|| {
                let known: Vec<&str> = SORT_WIRE_VALUES.iter().map(|(name, _)| *name).collect();
                format!("unknown clip sort {value:?}; expected one of {}", known.join(", "))
            })
    }

    pub fn from_settings(settings: &Settings) -> Self {
        settings
            .get_str("clipboard.sortBy")
            .as_deref()
            .and_then(|value| Self::parse(value).ok())
            .unwrap_or(Self::FirstCopiedAt)
    }

    /// The column to `ORDER BY … DESC`. Interpolated, never bound: SQLite will
    /// not bind a column name, which is also why this is a closed enum.
    fn column(self) -> &'static str {
        match self {
            Self::FirstCopiedAt => "c.first_copied_at",
            Self::LastCopiedAt => "c.last_copied_at",
            Self::NumberOfCopies => "c.copy_count",
        }
    }

    /// Descending order, matching [`Self::column`].
    ///
    /// Timestamps compare as strings, which is only chronological because every
    /// one of them is written fixed-width by `clips::iso8601` — the same
    /// invariant every comparison in `clips.rs` rests on.
    fn newest_first(self, a: &Clip, b: &Clip) -> std::cmp::Ordering {
        match self {
            Self::FirstCopiedAt => b.first_copied_at.cmp(&a.first_copied_at),
            Self::LastCopiedAt => b.last_copied_at.cmp(&a.last_copied_at),
            Self::NumberOfCopies => b.copy_count.cmp(&a.copy_count),
        }
    }

    /// The whole order the list promises: pins first, then this sort descending,
    /// then the id descending — uuidv7, so "newest first" and not merely stable.
    /// One definition, because every read that stops early has to know what it is
    /// stopping short of.
    fn display_order(self, a: &Clip, b: &Clip) -> std::cmp::Ordering {
        b.pinned
            .cmp(&a.pinned)
            .then_with(|| self.newest_first(a, b))
            .then_with(|| b.id.cmp(&a.id))
    }

}

/// Why a search produced nothing usable.
#[derive(Debug, thiserror::Error)]
pub enum SearchError {
    /// A regular expression this engine will not compile. Carried separately from
    /// a storage failure because it is the *user's* text and has to reach them:
    /// a malformed pattern that returned zero rows would be indistinguishable
    /// from an empty history.
    #[error("{0}")]
    Pattern(String),
    #[error(transparent)]
    Store(#[from] StoreError),
}

impl From<rusqlite::Error> for SearchError {
    fn from(err: rusqlite::Error) -> Self {
        // Through `StoreError::from`, so a search that meets damage marks it as any query does.
        Self::Store(StoreError::from(err))
    }
}

/// Search the history — the whole of `list_clips`.
///
/// An empty query lists everything; a non-empty one is interpreted by `mode`.
/// Either way the order is **pinned first, then `clipboard.sortBy` descending**,
/// which is the guarantee the surface is built on and the one thing every path
/// through here has to agree about.
///
/// Sorting happens in Rust rather than being left to each statement's `ORDER BY`,
/// because `exact` and `mixed` merge two sources (the index, and the rows the
/// index does not cover yet) and concatenating them would leak *which source
/// found a row* into the order the user sees.
pub fn search(
    store: &Store,
    mode: SearchMode,
    query: &str,
    sort: SortBy,
    limit: u32,
) -> std::result::Result<Vec<Clip>, SearchError> {
    let trimmed = query.trim();
    let limit = limit as usize;

    // Before the query, and outside the connection lock it takes: rows this step
    // indexes are searchable in this very call. Failure is logged, not
    // propagated — a stalled backfill must not break the search that noticed it.
    if let Err(err) = backfill_step(store, &BACKFILL_NUDGE) {
        tracing::warn!("search index backfill step failed: {err}");
    }

    let conn = store.conn();

    if trimmed.is_empty() {
        return Ok(list_all(&conn, sort, limit)?);
    }

    // A malformed pattern fails here, before any row is read, so the message the
    // user gets is about their pattern rather than about the database.
    let matcher = match mode {
        SearchMode::Regex => Matcher::pattern(trimmed)?,
        SearchMode::Fuzzy | SearchMode::Mixed => Matcher::subsequence(trimmed),
        SearchMode::Exact => Matcher::substring(trimmed),
    };

    let mut hits = Hits::default();

    // **The query goes through the same width-and-compose fold the body did, and
    // this is the whole of a regression it repairs.**
    //
    // `index()` writes `for_index(body)`, so the stored text is width-folded and
    // composed. The query was handed to `fts_phrase` RAW, so the fold applied on
    // the write side only — and a full-width or halfwidth-katakana query stopped
    // finding its own clip, which it HAD found before this module existed,
    // because the bare trigram index then held the raw body. Measured on a live
    // `trigram remove_diacritics 1`: body `ｍａｒｍａｌａｄｅ jar` stores as
    // `marmalade jar`, and query `ｍａｒｍａｌａｄｅ` returned **0** rows where the
    // pre-change index returned 1. `exact` answered 0 while `fuzzy` answered 1 —
    // the four modes disagreeing about membership, which is the defect
    // `DIBS-M54` is named after and this task's criterion 4 exists to remove.
    //
    // This module's own header table already claimed width and compose apply to
    // "write and query". It was describing the design and not the code.
    //
    // `for_index` and not a second function: the comparison is only sound if the
    // needle went through *exactly* the transformation the haystack did, and the
    // way to guarantee that is to call the same function. An ASCII query returns
    // early, so it costs a branch.
    //
    // **Only for the two modes that read the index**, which the suite taught me
    // rather than the other way round: computed for every mode, it ran on the regex
    // path too and turned `the_regex_path_narrows_on_accents_and_calls_the_fold_zero_times`
    // red. Criterion 6 pins that counter to 0 and is right to.
    let folded = matches!(mode, SearchMode::Exact | SearchMode::Mixed).then(|| normalize::for_index(trimmed));

    // **Whether the index can answer is a question about the folded query, as the
    // index's tokenizer will read it** — not about what was typed. There are three ways
    // the two differ, and in each `exact`, which reads only the index once a query is
    // long enough, failed a clip that contained exactly what was typed: for the first two,
    // once it was past the rows `ordered_indexed_hits` reads in order (about 2,200 at
    // 100,000 clips), because a phrase the index sees as two characters matches nothing;
    // for the third, at once, with a storage error. The `search` fuzz target found the
    // third; measuring the tokenizer to fix it found the other two:
    // - the fold shortens it: halfwidth `ｶﾞｷ` is three characters typed and `ガキ`,
    //   two, folded — and a trigram tokenizer makes no token from two;
    // - the tokenizer drops a combining mark the fold keeps (`index_can_answer`), so
    //   `q` + U+0301 + `x` is three characters here and two there;
    // - a NUL: FTS5 reads its query as a C string, so the phrase ends at it, unclosed,
    //   and the statement fails "unterminated string" — a search *error*.
    // Each goes to the scan, which reads the text itself.
    let indexable = folded.as_deref().is_some_and(index_can_answer);

    // The index, for the modes whose semantics a trigram phrase reproduces
    // exactly. This is the path that scales: no clip text is read at all.
    if let Some(folded) = folded.as_deref().filter(|_| indexable) {

        // **The index's diacritic fold is symmetric and this product's is not.**
        //
        // `clip_search`'s tokenizer strips diacritics from the query as well as from
        // the body, so on its own it answers `café` with every row that says `cafe`.
        // `D14`'s P1 is one-way — type it without accents to find both spellings,
        // type the accent to find exactly that — so a query that carries an accent
        // gets a second pass over the rows the index chose, matching with the accent
        // intact. An ASCII query gets no second pass, which keeps the recall half.
        //
        // It is a narrowing of the index's own answer and never a widening, so it
        // cannot make a row unfindable that was findable before: an accented query
        // previously reached only its own exact spelling, a subset of this.
        //
        // Built from `folded`, not from `trimmed`: the rows it narrows are the rows
        // the index chose for the folded needle and their `body` column is folded
        // text, so a needle folded differently would reject every one of them — a
        // narrowing that empties the result instead of narrowing it.
        let narrow = match normalize::accents(trimmed) {
            Accents::Fold => None,
            Accents::Keep => Some(Matcher::substring(folded)),
        };

        indexed_hits(&conn, folded, sort, limit, &mut hits, narrow.as_ref())?;

        if !backfill_is_complete(&conn)? {
            unindexed_hits(&conn, trimmed, sort, limit, &mut hits)?;
        }
    }

    // The scan: fuzzy and regex always, exact only when the query is too short
    // for a trigram, mixed as its fuzzy half.
    if !matches!(mode, SearchMode::Exact) || !indexable {
        scan_hits(&conn, &matcher, sort, limit, &mut hits)?;
    }

    let mut clips = hits.into_clips();
    // The id breaks ties: SQL left them unordered, and a search box that
    // reshuffles equal rows between keystrokes looks like a bug in the search.
    clips.sort_by(|a, b| sort.display_order(a, b));
    clips.truncate(limit);

    for clip in &mut clips {
        clip.flavors = clips::load_flavors(&conn, &clip.id).unwrap_or_default();
    }
    Ok(clips)
}

/// The statements this module prepares, as `(name, sql)`.
///
/// Public so that `EXPLAIN QUERY PLAN` can be run against **these strings** and
/// not against a copy of them. The plan is the one depth claim that is about
/// SQLite rather than about one machine — a temp b-tree in `list_all` costs a
/// full sort of the history on every panel open, at any clip count, on any
/// laptop — so it is the one worth asserting. A harness holding its own
/// transcription would stop describing this module the first time one of these
/// `ORDER BY`s changed, and would keep passing while it did.
///
/// `sort` is a parameter because most of them interpolate [`SortBy::column`], so
/// there is no single plan to check: `clipboard.sortBy` chooses which index, if
/// any, the order could have come from. The two `indexed_hits_newest*` statements
/// exist only for `firstCopiedAt` and ignore it; `indexed_hits_sorted` is the one
/// that still sorts, and is named so that the harness says which path did.
pub fn statement_sql(sort: SortBy) -> Vec<(&'static str, String)> {
    vec![
        ("list_all", list_all_sql(sort)),
        ("indexed_hits_newest", newest_indexed_sql()),
        ("indexed_hits_newest_horizon", NEWEST_HORIZON_SQL.to_string()),
        ("indexed_hits_sorted", indexed_hits_sql(sort)),
        ("unindexed_hits", unindexed_hits_sql(sort)),
        ("scan_hits", scan_hits_sql(sort)),
    ]
}

/// Everything, newest first, pinned above unpinned — the empty-query list.
///
/// The whole display order, id included, so the `LIMIT` is a page and the page is
/// exact. `idx_clips_pinned_copy_count` carries the id and serves it outright; the two
/// time indexes do not, and SQLite sorts the run of same-second ties at the page's
/// edge as it reaches it (migration 8 says why the id is in one index and not three).
/// Without the id term the index gave a run of ties oldest first, and the page edge
/// kept the wrong end of it.
fn list_all_sql(sort: SortBy) -> String {
    format!(
        "SELECT {CLIP_COLUMNS}
           FROM clips c
          WHERE c.deleted_at IS NULL
          ORDER BY c.pinned DESC, {} DESC, c.id DESC
          LIMIT ?1",
        sort.column()
    )
}

fn list_all(conn: &Connection, sort: SortBy, limit: usize) -> Result<Vec<Clip>> {
    let mut out: Vec<Clip> = Vec::new();
    let sql = list_all_sql(sort);
    let mut stmt = conn.prepare(&sql)?;
    let mut rows = stmt.query([limit as i64])?;
    while let Some(row) = rows.next()? {
        stepped();
        out.push(clips::row_to_clip(row)?);
    }
    for clip in &mut out {
        clip.flavors = clips::load_flavors(conn, &clip.id).unwrap_or_default();
    }
    Ok(out)
}

/// The index path: a trigram phrase, which FTS5 answers as a substring match.
///
/// Two ways to read it, and which one is decided by whether display order can come
/// out of the index itself.
///
/// **Newest first, off the front of the index** — the default `firstCopiedAt` order,
/// for a query with no accent to narrow on. FTS5 hands matches back in rowid order
/// and a clip's rowid is assigned when it is first copied, so for this one sort the
/// index's own order is display order: [`newest_indexed_hits`] reads the newest
/// unpinned matches and stops once it can prove it has the right `limit`, and
/// [`pinned_indexed_hits`] reads the pins it could not have passed. Measured by
/// `examples/depth_probe.rs` (debug) at the panel's first page of 200, a 3-character
/// query over 1,000,000 clips costs 8.0 ms; sorting every match cost 149 ms at a page
/// of 50 and grew with each clip that matched. The
/// coincidence it relies on is checked, never assumed; when it cannot be proved
/// cheaply the walk hands over to the sorted read below, so that read's cost is the
/// floor and no query is slower than it was.
///
/// **Sorted** — every other case: `lastCopiedAt` and `numberOfCopies`, whose order a
/// rowid says nothing about (a clip copied last year and again today belongs at the
/// top), and an accented query, whose narrowing pass rejects rows after the index chose
/// them and so cannot know from the front of the index when it has `limit`. Read in
/// display order first ([`ordered_indexed_hits`], bounded like the scan), which a query
/// common enough to be costly answers within a few hundred rows; only a query the
/// bound cannot finish goes to the statement as it always was, every match joined to
/// its row and the order imposed afterwards, so it costs the match count.
fn indexed_hits(
    conn: &Connection,
    query: &str,
    sort: SortBy,
    limit: usize,
    hits: &mut Hits,
    narrow: Option<&Matcher>,
) -> Result<()> {
    match index_read(sort, narrow) {
        IndexRead::NewestFirst => match newest_indexed_hits(conn, query, limit, hits)? {
            Walk::Complete => Ok(()),
            Walk::Settled => pinned_indexed_hits(conn, query, sort, limit, hits),
            Walk::Unproven => sorted_indexed_hits(conn, query, sort, limit, hits, None),
        },
        IndexRead::Sorted => {
            if ordered_indexed_hits(conn, query, sort, limit, hits, narrow)? {
                Ok(())
            } else {
                sorted_indexed_hits(conn, query, sort, limit, hits, narrow)
            }
        }
    }
}

/// Which of [`indexed_hits`]'s two reads a search gets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IndexRead {
    /// [`newest_indexed_hits`] + [`pinned_indexed_hits`]: no sort, stops early.
    NewestFirst,
    /// [`ordered_indexed_hits`], and [`sorted_indexed_hits`] when its bound runs out.
    Sorted,
}

/// The decision, kept apart from the reads so that it is asserted on its own
/// (`only_the_default_order_without_an_accent_is_read_newest_first_off_the_index`):
/// every result test passes whichever read runs, because both are exact, so without
/// this nothing would notice the walk being unplugged and every keystroke going back
/// to sorting every match.
///
/// Both conditions, and the sort one is not a formality: without it every sort was
/// answered from the front of the index, and `lastCopiedAt` returned the
/// earliest-first-copied matches under a last-copied heading
/// (`every_other_sort_still_returns_its_own_top_matches_when_there_are_more_than_the_limit`).
fn index_read(sort: SortBy, narrow: Option<&Matcher>) -> IndexRead {
    if narrow.is_none() && sort == SortBy::FirstCopiedAt {
        IndexRead::NewestFirst
    } else {
        IndexRead::Sorted
    }
}

/// The sorted index statement.
///
/// The table is named rather than aliased on purpose — `alias MATCH ?` is not
/// valid SQLite, and the `MATCH` operator has to name the table it queries.
///
/// `narrow`, when present, is the second half of the one-way diacritic fold: the
/// tokenizer has already thrown the query's accents away, so this re-reads each
/// chosen row's body with them intact. The body comes from the index's own content
/// column, which is the text [`normalize::for_index`] wrote, so the comparison is
/// between two strings the same fold produced.
///
/// `c.id DESC` is the third key here, and only here. DIBS-084 criterion 6 keeps the
/// tiebreak out of `list_all`'s SQL because there it would cost the index its order;
/// this statement sorts anyway, and without the key the `LIMIT` chose arbitrarily
/// among rows tied at the edge of the page — under `numberOfCopies`, where nearly
/// every clip ties at 1, an arbitrary page — before Rust's tiebreak could see them
/// (`a_sorted_search_breaks_ties_at_the_edge_of_the_page_the_way_the_list_does`).
fn indexed_hits_sql(sort: SortBy) -> String {
    format!(
        "SELECT {CLIP_COLUMNS}, clip_search.body
           FROM clip_search JOIN clips c ON c.rowid = clip_search.rowid
          WHERE clip_search MATCH ?2 AND c.deleted_at IS NULL
          ORDER BY c.pinned DESC, {} DESC, c.id DESC
          LIMIT ?1",
        sort.column()
    )
}

fn sorted_indexed_hits(
    conn: &Connection,
    query: &str,
    sort: SortBy,
    limit: usize,
    hits: &mut Hits,
    narrow: Option<&Matcher>,
) -> Result<()> {
    sorted_read();
    let sql = indexed_hits_sql(sort);
    let mut stmt = conn.prepare(&sql)?;
    // A narrowed read counts its own survivors instead of letting SQL stop it: the
    // `LIMIT` came before the narrowing, so it kept the top `limit` of the rows the
    // index chose with the accents thrown away, and narrowing those could leave fewer
    // than `limit` — none, when the unaccented spelling was copied more recently —
    // while matching rows sat below the cut. The sort is of every match either way.
    let sql_limit = if narrow.is_some() { -1 } else { limit as i64 };
    let mut rows = stmt.query(params![sql_limit, fts_phrase(query)])?;
    let mut kept = 0;
    while kept < limit {
        let Some(row) = rows.next()? else { break };
        if let Some(matcher) = narrow {
            let body: String = row.get(CLIP_COLUMN_COUNT)?;
            if !matcher.matches(&body) {
                continue;
            }
        }
        hits.push(clips::row_to_clip(row)?);
        kept += 1;
    }
    Ok(())
}

/// [`IndexRead::Sorted`]'s first read: the history in display order — the scan's
/// statement, one `pinned = ?1` range of `idx_clips_pinned_<sort>` at a time, id
/// included — with each indexed body matched against the query, until `limit` have
/// matched or the history ends. `false`, keeping nothing, when its [`Budget`] —
/// [`ordered_read_rows`], and the scan's bytes — runs out first; the sorted statement
/// answers then.
///
/// Exact, because it asks the sorted statement's question in the sorted statement's
/// order: the body is the text the index tokenized, `query` arrived folded by
/// [`normalize::for_index`], and [`Matcher::substring`] folds case and diacritics as the
/// tokenizer does — the reasoning [`pinned_indexed_hits`] already rests on. `narrow`,
/// for an accented query, is that substring with its accents kept, which only a row the
/// index matched can pass. A row the backfill has not reached is skipped: the index
/// does not hold it, and `unindexed_hits` matches it the way it always has.
///
/// Needed because `lastCopiedAt` and `numberOfCopies` get nothing from the front of the
/// index, and the sorted statement costs every match: "the" at a million clips took
/// 661 ms that way (the verifier, debug). A query with that many matches fills a page
/// within the first few hundred rows. A sparse one spends the budget and then pays the
/// sorted read, which is cheap for the same reason the query was sparse.
fn ordered_indexed_hits(
    conn: &Connection,
    query: &str,
    sort: SortBy,
    limit: usize,
    hits: &mut Hits,
    narrow: Option<&Matcher>,
) -> Result<bool> {
    let unaccented;
    let matcher = match narrow {
        Some(narrow) => narrow,
        None => {
            unaccented = Matcher::substring(query);
            &unaccented
        }
    };
    let history: i64 = conn.query_row("SELECT COALESCE(MAX(rowid), 0) FROM clips", [], |r| r.get(0))?;
    let mut budget = Budget::of_rows(ordered_read_rows(limit, history));
    let mut stmt = conn.prepare(&scan_hits_sql(sort))?;
    let mut found: Vec<Clip> = Vec::new();
    for pinned in [1, 0] {
        let mut rows = stmt.query([pinned])?;
        while found.len() < limit {
            let Some(row) = rows.next()? else { break };
            stepped();
            let body: String = row.get(CLIP_COLUMN_COUNT)?;
            if !budget.take(body.len()) {
                return Ok(false);
            }
            let indexed: bool = row.get(CLIP_COLUMN_COUNT + 2)?;
            if indexed && matcher.matches(&body) {
                found.push(clips::row_to_clip(row)?);
            }
        }
    }
    for clip in found {
        hits.push(clip);
    }
    Ok(true)
}

/// How many rows [`ordered_indexed_hits`] reads before it hands over: about
/// √(`limit` × the history), and never more than the scan's [`SCAN_MAX_ROWS`].
///
/// Past that many rows without `limit` matches, a query matches fewer than one row in
/// √(history ÷ `limit`), so the sorted read has fewer than about this many matches to
/// sort — and a sorted match costs about what a row read in order does (2.3 µs and
/// 2.75 µs at a million clips, debug: "the" sorted in 661 ms, and the bound read in
/// 55 ms). So neither read costs much more than the other: the worst is about twice
/// this many rows, 14,000 at a million clips and 4,500 at 100,000. Spending the scan's
/// whole 20,000 rows first cost a sparse query that much at any depth: a 60-character
/// phrase under `lastCopiedAt` took 67 ms at 100,000 clips, against 6.5 ms sorted.
///
/// The history is the greatest rowid, which counts clips since removed and so errs
/// long — a `COUNT(*)` reads a whole index, 33 ms at a million clips.
fn ordered_read_rows(limit: usize, history: i64) -> usize {
    let rows = ((limit as f64) * (history.max(0) as f64)).sqrt() as usize;
    rows.max(limit).min(SCAN_MAX_ROWS)
}

/// Every match in rowid order, newest first, read lazily so the walk can stop.
///
/// `ORDER BY clip_search.rowid DESC` is consumed by FTS5 itself, so no row is sorted
/// and none is read past the point the caller stops stepping. Two columns follow
/// `CLIP_COLUMNS`: the rowid, for the span and the horizon, and the pin.
///
/// Pinned rows are read too and set aside rather than ranked: a walk that reaches the
/// end has then seen every pin the query matches, and [`pinned_indexed_hits`] — a read
/// of every pinned clip's body — is skipped. Filtering them out here instead cost a
/// sparse phrase a third of its time at 100,000 clips and 602 pins.
///
/// A clip in the delete window is not a match (DIBS-M55) — its index entry stays so a
/// restore is findable at once, so the join refuses it instead, for nothing: the row is
/// read for its columns anyway. [`NEWEST_HORIZON_SQL`] asks the same of the clips below
/// the walk.
fn newest_indexed_sql() -> String {
    format!(
        "SELECT {CLIP_COLUMNS}, c.rowid, c.pinned
           FROM clip_search JOIN clips c ON c.rowid = clip_search.rowid
          WHERE clip_search MATCH ?1 AND c.deleted_at IS NULL
          ORDER BY clip_search.rowid DESC"
    )
}

/// How the walk ended, which decides what the index path still has to read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Walk {
    /// The cursor ran out inside the walk: every match, pins included, is in hand.
    Complete,
    /// `limit` unpinned matches, proved to be the newest. Pins older than the walk
    /// are unseen, so [`pinned_indexed_hits`] still runs.
    Settled,
    /// Not proved — the query is too sparse for the proof to be cheap, or the
    /// history is out of copy order. Nothing was kept; [`sorted_indexed_hits`]
    /// answers, exactly, at the cost every query paid before the walk existed.
    Unproven,
}

/// Whether any unpinned clip BELOW the walk's lowest rowid outranks the weakest clip
/// the walk kept — i.e. whether this history's rowids stop running in display order
/// somewhere the walk did not look.
///
/// "Outranks" is the order `search` sorts by: a later `first_copied_at`, or the same
/// one and a greater id. Both halves, because copy times have one-second resolution
/// and a tie is decided by the id; a check on the time alone let a tied clip with the
/// greater id lose its place to one with the lesser
/// (`a_clip_tied_to_the_second_with_the_walks_last_place_still_wins_it_on_its_id`).
///
/// Two `EXISTS` rather than one row-value comparison, so that each stays an index
/// range: the first reads `idx_clips_pinned_first_copied` and nothing else (the rowid
/// is in the index entry); the second is an equality on the same index and touches
/// the table only for clips copied in exactly that second. For a history the capture
/// path wrote, both ranges hold only rows the walk already spanned, so the answer is
/// no and the walk stands.
///
/// Live clips only, as the walk is (DIBS-M55): the exact question, since a held clip is
/// never a match. It was left unfiltered at first — a superset, so still sound — but since
/// migration 9 the index holds live rows only, and a statement that does not state the
/// predicate cannot read it at all.
const NEWEST_HORIZON_SQL: &str = "SELECT EXISTS (
       SELECT 1 FROM clips
        WHERE pinned = 0 AND deleted_at IS NULL AND first_copied_at > ?1 AND rowid < ?2)
    OR EXISTS (
       SELECT 1 FROM clips
        WHERE pinned = 0 AND deleted_at IS NULL AND first_copied_at = ?1 AND rowid < ?2
          AND id > ?3)";

/// The least the walk may reach below the newest clip and still settle its answer
/// with the horizon check: the scan's own bound ([`SCAN_MAX_ROWS`]), so at the
/// panel's first page no path reads more of the history per keystroke than another.
const NEWEST_SPAN_MIN_ROWS: i64 = SCAN_MAX_ROWS as i64;

/// Rows of span per place on the page — so the walk settles whenever at least one
/// clip in this many, among the newest, matches.
const NEWEST_SPAN_ROWS_PER_PLACE: i64 = 100;

/// How far below the newest clip the walk may reach for `limit` places.
///
/// The check reads every clip newer than the walk's weakest match, matching or not,
/// so its cost is set by how SPARSE the query is: fifty matches among the newest 300
/// clips is a 300-entry range, fifty spread across a million-clip history is most of
/// the index. Past the span the walk gives up proving and hands the query to the
/// sorted statement, which costs every match, joined and sorted.
///
/// It grows with `limit` because a fixed span did not survive the limit the panel
/// actually asks for. At `MAX_FETCH` (5,000) a 20,000-row span settled only for a
/// query matching a quarter of the history, so the verifier measured a 3-character
/// "the" at 1.2 s over a million clips (debug) — the sorted read. A hundred rows per
/// place keeps the threshold at one clip in a hundred at every page size; what the
/// wider span costs is a range of the covering index `idx_clips_pinned_first_copied`
/// (a few bytes an entry) and never more than `limit` matched rows, against the
/// sorted read's every match.
fn newest_span(limit: usize) -> i64 {
    NEWEST_SPAN_MIN_ROWS.max(NEWEST_SPAN_ROWS_PER_PLACE.saturating_mul(limit as i64))
}

/// The newest `limit` unpinned matches, read off the front of the index — when that
/// can be proved cheaply.
///
/// The walk takes matches newest-rowid-first until it has `limit`. That is the right
/// answer when rowid order is copy order past the point it stopped — and that is
/// **checked**, because two things break it: a clock that was wrong when a clip was
/// copied, and sync, whose merge keeps the earliest `first_copied_at` across Macs
/// (`sync/merge.rs`). A walk that trusted it would put the newest-*inserted* matches
/// under a newest-*copied* order and nothing on screen would say so.
///
/// It ends in one of the three [`Walk`]s:
///
/// 1. **Complete** — the index ran out. Every match is in hand; nothing can be hidden.
/// 2. **Settled** — `limit` within [`newest_span`] of the newest clip, and
///    [`NEWEST_HORIZON_SQL`] says nothing below them ranks higher. The common case
///    for any query worth typing, and it costs the span, not the history.
/// 3. **Unproven** — the query is sparse, or the check found a clip out of order.
///    The walk keeps nothing and the caller asks the sorted statement instead.
///
/// The third case used to keep reading this cursor to the end and let every match
/// compete for a place, which is exact but reads FTS5 in DESCENDING rowid order, and
/// for a phrase of sixty common trigrams that is slower than the ascending read the
/// sorted statement makes: measured at 1,000,000 clips, the 60-character phrase took
/// 40.7 ms that way against 32.0 ms before the walk existed. Handing over costs at
/// most the span already walked, and makes the sorted statement's cost the floor.
fn newest_indexed_hits(
    conn: &Connection,
    query: &str,
    limit: usize,
    hits: &mut Hits,
) -> Result<Walk> {
    if limit == 0 {
        return Ok(Walk::Complete);
    }
    let newest_rowid: i64 =
        conn.query_row("SELECT COALESCE(MAX(rowid), 0) FROM clips", [], |r| r.get(0))?;

    let span = newest_span(limit);

    let mut stmt = conn.prepare(&newest_indexed_sql())?;
    let mut rows = stmt.query([fts_phrase(query)])?;
    let mut kept: Vec<Clip> = Vec::with_capacity(limit);
    // Every pinned match the cursor passes. Unbounded by `limit` on purpose: which
    // pins make the page is the final sort's decision, and a pin is only here if the
    // query matched it.
    let mut pins: Vec<Clip> = Vec::new();

    let walk = loop {
        let Some(row) = rows.next()? else { break Walk::Complete };
        if row.get::<_, bool>(CLIP_COLUMN_COUNT + 1)? {
            pins.push(clips::row_to_clip(row)?);
            continue;
        }
        // Descending, so this row is the lowest the walk has reached.
        let rowid: i64 = row.get(CLIP_COLUMN_COUNT)?;
        if newest_rowid - rowid > span {
            break Walk::Unproven;
        }
        kept.push(clips::row_to_clip(row)?);
        if kept.len() == limit {
            // The weakest kept clip in the order `search` sorts by, so the check asks
            // about exactly the place a hidden clip would take.
            let weakest = kept
                .iter()
                .min_by(|a, b| rank_of(a).cmp(&rank_of(b)))
                .map(|c| (c.first_copied_at.clone(), c.id.clone()))
                .unwrap_or_default();
            let hidden: bool = conn.query_row(
                NEWEST_HORIZON_SQL,
                params![weakest.0, rowid, weakest.1],
                |r| r.get(0),
            )?;
            break if hidden { Walk::Unproven } else { Walk::Settled };
        }
    };

    if walk != Walk::Unproven {
        for clip in kept.into_iter().chain(pins) {
            hits.push(clip);
        }
    }
    Ok(walk)
}

/// A clip's place in `firstCopiedAt` order among unpinned clips: the copy time, then
/// the id, greater meaning newer for both — the two keys `search`'s final sort uses
/// after the pin, so the walk and the sort cannot disagree about who is weakest.
fn rank_of(clip: &Clip) -> (&str, &str) {
    (clip.first_copied_at.as_str(), clip.id.as_str())
}

/// Every pinned clip the query matches, up to `limit`, in display order — run only
/// when the walk settled early, since a walk that read to the end kept every pin it
/// passed.
///
/// Needed then because the walk stops after `limit` unpinned matches, and a pin
/// copied before all of them must still be returned (DIBS-084 criterion 5).
/// Not asked of the index: FTS5 cannot be constrained by a predicate on `clips`
/// before it enumerates, so "matches that are also pinned" walks every match —
/// DIBS-084 measured 34 ms at 200,000. Read instead the way the scan reads, one
/// `pinned = 1` range of the composite index, with [`Matcher::substring`] over the
/// same folded body the index tokenized: `query` arrived folded by
/// [`normalize::for_index`], and the matcher folds case and diacritics exactly as the
/// tokenizer does (`normalize::the_rust_fold_strips_exactly_what_the_index_tokenizer_strips`).
///
/// It costs the pin count, unbounded on purpose: a budget here would make a pin
/// unfindable by being the twenty-thousand-and-first, which is the silent shape this
/// path exists to avoid. DIBS-084's open question 3 — what a 50,000-pin history should
/// do — is still open, and this is where its answer goes.
fn pinned_indexed_hits(
    conn: &Connection,
    query: &str,
    sort: SortBy,
    limit: usize,
    hits: &mut Hits,
) -> Result<()> {
    let matcher = Matcher::substring(query);
    let mut stmt = conn.prepare(&scan_hits_sql(sort))?;
    let mut rows = stmt.query([1])?;
    let mut found = 0;
    // In display order, id included (`scan_hits_sql`), so the first `limit` matches
    // are the page and the read stops there.
    while found < limit {
        let Some(row) = rows.next()? else { break };
        stepped();
        let body: String = row.get(CLIP_COLUMN_COUNT)?;
        if matcher.matches(&body) {
            hits.push(clips::row_to_clip(row)?);
            found += 1;
        }
    }
    Ok(())
}

/// Rows the backfill has not reached, matched the way they were matched before
/// this change: `LIKE '%…%'` over the truncated preview — plus the clip's name,
/// which the renderer used to match and this side now owns. Without that second
/// term, naming a clip would make it unfindable for as long as the backfill took,
/// which is the same regression as never indexing names at all, just with an end
/// date.
fn unindexed_hits_sql(sort: SortBy) -> String {
    format!(
        "SELECT {CLIP_COLUMNS}
           FROM clips c LEFT JOIN clip_search s ON s.rowid = c.rowid
          WHERE s.rowid IS NULL AND c.deleted_at IS NULL
            AND (c.preview_text LIKE ?2 ESCAPE '\\'
                 -- `json_valid` first: `json_extract` raises on a malformed
                 -- document, and one clip with damaged metadata must not make
                 -- every search fail.
                 OR (json_valid(c.meta_json)
                     AND IFNULL(json_extract(c.meta_json, '$.{}'), '') LIKE ?2 ESCAPE '\\')
                 OR IFNULL(c.pin_alias, '') LIKE ?2 ESCAPE '\\')
          ORDER BY c.pinned DESC, {} DESC, c.id DESC
          LIMIT ?1",
        clips::META_LABEL_KEY,
        sort.column()
    )
}

fn unindexed_hits(
    conn: &Connection,
    query: &str,
    sort: SortBy,
    limit: usize,
    hits: &mut Hits,
) -> Result<()> {
    let sql = unindexed_hits_sql(sort);
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(params![limit as i64, like_pattern(query)], clips::row_to_clip)?;
    for clip in rows {
        hits.push(clip?);
    }
    Ok(())
}

/// The bounded scan, for what no inverted index can answer.
///
/// Two statements, pinned then unpinned, rather than one `ORDER BY c.pinned DESC,
/// …`: when this was written that composite order matched no index, so SQLite
/// would have sorted the entire table into a temp b-tree before returning the
/// first row — and a scan that has to materialise a million rows before it can
/// stop early has not been bounded at all. Since migration 8 each execution is
/// one `pinned = ?1` range of `idx_clips_pinned_<sort>`, so rows arrive lazily in
/// the order they are drawn and the budget can end the walk whenever it likes.
/// (The `pinned = 1` execution used to be the exception: the partial
/// `idx_clips_pinned` won the plan once a real `1` was bound, and the pins were
/// sorted. `the_scan_and_the_backfill_fallback_walk_the_history_in_the_order_it_is_drawn`
/// reads the plan with real values bound for that reason.)
///
/// The body comes from the index's own content table, falling back to the preview
/// for rows the backfill has not reached — which is why a scanning mode also
/// works during the migration, just with less text to look at. The last column
/// says which it was, for [`ordered_indexed_hits`], which stands in for the index.
fn scan_hits_sql(sort: SortBy) -> String {
    format!(
        "SELECT {CLIP_COLUMNS}, COALESCE(s.body, c.preview_text), c.preview_text, s.rowid IS NOT NULL
           FROM clips c LEFT JOIN clip_search s ON s.rowid = c.rowid
          WHERE c.pinned = ?1 AND c.deleted_at IS NULL
          ORDER BY {} DESC, c.id DESC",
        sort.column()
    )
}

fn scan_hits(
    conn: &Connection,
    matcher: &Matcher,
    sort: SortBy,
    limit: usize,
    hits: &mut Hits,
) -> Result<()> {
    let mut budget = Budget::new();
    let sql = scan_hits_sql(sort);

    let mut stmt = conn.prepare(&sql)?;
    let mut found = 0;
    for pinned in [1, 0] {
        if found >= limit || budget.exhausted() {
            break;
        }
        let mut rows = stmt.query([pinned])?;
        while let Some(row) = rows.next()? {
            stepped();
            let body: String = row.get(CLIP_COLUMN_COUNT)?;
            // The RAW preview as well as the indexed body, and the reason is a
            // regression this repairs rather than a belt-and-braces.
            //
            // `s.body` is `normalize::for_index(body)` — width-folded and composed.
            // `Matcher::Pattern` folds nothing, by design and by its own doc: a regex
            // is the mode a user picks when they want the literal characters. So
            // against a folded haystack a literal the fold rewrote stopped matching
            // its own clip, and the snapshot measured it going to **zero**:
            // `NFD-cafe` queried `cafe` in `regex` was 1 and became 0; `FULLWIDTH`
            // queried with its own full-width spelling was 1 and became 0. A regex
            // that finds nothing where it used to find its own clip is strictly
            // worse, so the fold may not be the only haystack.
            //
            // A union and not a swap: matching the folded body as well keeps the
            // reach past the 4 KiB preview cap that the index bought, and matching
            // the raw preview restores every case the fold rewrote. The residual
            // limit, named rather than discovered: for a clip LONGER than the preview
            // cap, a pattern whose literal the fold rewrites still only meets folded
            // text beyond 4 KiB. Fixing that needs a raw full-text column, which is a
            // migration this change does not schedule.
            let raw: String = row.get(CLIP_COLUMN_COUNT + 1)?;
            if !budget.take(body.len()) {
                break;
            }
            if matcher.matches(&body) || (raw != body && matcher.matches(&raw)) {
                hits.push(clips::row_to_clip(row)?);
                found += 1;
                if found >= limit {
                    break;
                }
            }
        }
    }
    Ok(())
}

/// How many columns `CLIP_COLUMNS` names, so the scan can address the one it
/// appends. Asserted against a real row by
/// `the_scan_reads_the_body_column_it_thinks_it_appended`, because a column added
/// to `CLIP_COLUMNS` without touching this number would silently read the
/// preview as the body.
const CLIP_COLUMN_COUNT: usize = 12;

/// Rows and bytes a scan may spend. Two limits because either one alone has a
/// pathological case: 20,000 short clips is nothing, and 20,000 128 KiB
/// documents is 2.5 GB.
struct Budget {
    rows_left: usize,
    bytes_left: usize,
}

impl Budget {
    fn new() -> Self {
        Self::of_rows(SCAN_MAX_ROWS)
    }

    fn of_rows(rows: usize) -> Self {
        Self {
            rows_left: rows,
            bytes_left: SCAN_MAX_BYTES,
        }
    }

    /// Charge one row of `bytes`, or refuse when the budget is spent.
    fn take(&mut self, bytes: usize) -> bool {
        if self.exhausted() {
            return false;
        }
        self.rows_left -= 1;
        self.bytes_left = self.bytes_left.saturating_sub(bytes);
        true
    }

    fn exhausted(&self) -> bool {
        self.rows_left == 0 || self.bytes_left == 0
    }
}

/// Clips found so far, deduplicated by id.
///
/// Needed because `exact` and `mixed` read from two sources that overlap: a clip
/// can be both in the index and — after a rowid reuse, or mid-backfill — found by
/// the fallback. Without this the same clip renders twice, which reads as
/// duplicated history rather than as a merge artefact.
#[derive(Default)]
struct Hits {
    clips: Vec<Clip>,
    seen: HashSet<String>,
}

impl Hits {
    fn push(&mut self, clip: Clip) {
        if self.seen.insert(clip.id.clone()) {
            self.clips.push(clip);
        }
    }

    fn into_clips(self) -> Vec<Clip> {
        self.clips
    }
}

/// A compiled query, for the modes that examine text row by row.
///
/// Every variant that folds carries the [`Accents`] half it was built with, so
/// [`Self::matches`] folds the body the same way the needle was folded. A needle
/// folded one way and a haystack folded the other is the shape of a search that
/// finds nothing and looks broken.
enum Matcher {
    /// Case-insensitive substring. For a query too short to trigram, and for the
    /// narrowing pass over the rows the index chose.
    Substring { needle: String, accents: Accents },
    /// The query's characters in order, whitespace dropped.
    Subsequence { needle: Vec<char>, accents: Accents },
    /// A compiled pattern. **Folds nothing** — `regex`'s own case folding happens
    /// inside the DFA at match time, and a pattern's accents are the user's text,
    /// so [`normalize::for_index`] is never called on this path.
    Pattern(Regex),
}

impl Matcher {
    fn substring(query: &str) -> Self {
        let accents = normalize::accents(query);
        Self::Substring {
            needle: normalize::fold(query, accents),
            accents,
        }
    }

    fn subsequence(query: &str) -> Self {
        let accents = normalize::accents(query);
        Self::Subsequence {
            needle: normalize::fold_chars(query, accents)
                .filter(|c| !c.is_whitespace())
                .collect(),
            accents,
        }
    }

    fn pattern(query: &str) -> std::result::Result<Self, SearchError> {
        RegexBuilder::new(query)
            // `gi` in the renderer's `new RegExp(query, 'gi')`; the `g` is about
            // iteration, which does not apply to a yes/no filter.
            .case_insensitive(true)
            .size_limit(REGEX_SIZE_LIMIT)
            .dfa_size_limit(REGEX_SIZE_LIMIT)
            .build()
            .map(Self::Pattern)
            // The crate's own message, prefixed rather than replaced: it names
            // the offending position, which is the only part that helps someone
            // fix a half-typed pattern.
            .map_err(|err| SearchError::Pattern(format!("invalid regular expression: {err}")))
    }

    fn matches(&self, body: &str) -> bool {
        match self {
            // Folded by [`normalize`], not by the renderer's length-preserving
            // fold: that one exists to keep highlight spans aligned, and a
            // yes/no answer has no spans. The difference makes this side
            // *more* permissive, which is the safe direction — the renderer
            // filters again before it draws. `DIBS-040` criterion 6 cites this
            // block as the one divergence that is documented and documented as
            // safe because of its direction; what changed under it is only
            // *which* function folds, which is the whole of this task.
            Self::Substring { needle, accents } => {
                normalize::fold(body, *accents).contains(needle.as_str())
            }
            Self::Subsequence { needle, accents } => is_subsequence(needle, body, *accents),
            Self::Pattern(re) => re.is_match(body),
        }
    }
}

/// Whether `needle`'s characters appear in `body` in order.
///
/// One pass, no allocation of a folded copy: a 128 KiB body per row times a
/// 20,000-row budget is the wrong place to allocate, which is why
/// [`normalize::fold_chars`] hands back an iterator rather than a `String`.
fn is_subsequence(needle: &[char], body: &str, accents: Accents) -> bool {
    if needle.is_empty() {
        return true;
    }
    let mut want = 0;
    for ch in normalize::fold_chars(body, accents) {
        if ch == needle[want] {
            want += 1;
            if want == needle.len() {
                return true;
            }
        }
    }
    false
}

/// A user's query as an FTS5 phrase.
///
/// Quoted, with inner quotes doubled, so every character the user typed is data:
/// unquoted, `AND`, `OR`, `NOT`, `*`, `(` and `:` are FTS5 *syntax*, and a search
/// for `a OR b` would silently become a boolean query — or a syntax error on
/// `100% (net)`. With the trigram tokenizer a quoted phrase of N characters
/// becomes N-2 consecutive trigrams, and consecutive trigrams are exactly a
/// substring match.
fn fts_phrase(query: &str) -> String {
    format!("\"{}\"", query.replace('"', "\"\""))
}

/// Whether the trigram index can answer a query that folds to `folded`: at least
/// [`TRIGRAM_MIN_CHARS`] characters its tokenizer keeps, and no NUL.
///
/// The characters it does not keep are the combining marks `remove_diacritics 1`
/// drops (`normalize::dropped_by_index`). Counting them would send a query the index
/// sees as two characters to the index, which answers it with no rows at all.
fn index_can_answer(folded: &str) -> bool {
    !folded.contains('\0')
        && folded.chars().filter(|c| !normalize::dropped_by_index(*c)).count() >= TRIGRAM_MIN_CHARS
}

/// A query as a `LIKE` pattern with the metacharacters escaped, so `100%` and
/// `a_b` match literally instead of turning into wildcards. Preserved from the
/// filter this replaces, because the fallback has to behave exactly as the old
/// path did for the rows it still covers.
fn like_pattern(query: &str) -> String {
    let escaped = query
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_");
    format!("%{escaped}%")
}

// ── maintaining the index ────────────────────────────────────────────────────

/// Put `body` in the index for `rowid`, replacing whatever was there.
///
/// Delete-then-insert rather than `UPDATE`: an FTS5 row is an inverted index
/// entry, and the terms of the old body have to be *removed* or the clip stays
/// findable by text it no longer contains. That is the same reasoning the
/// `notes_fts_update` trigger carries in `migrations.rs`, and for a secret it is
/// the difference between hidden and visible.
///
/// Takes a `&Connection` (a `Transaction` derefs to one) so the caller can make
/// the index write part of the same transaction as the row write. A clip whose
/// row committed and whose index entry did not is a clip nobody can find.
///
/// It does not touch the clip's cost (`store::cost`), of which the body is a part: a caller that
/// re-indexes a stored clip refreshes it ([`reindex`] and [`backfill_step`] do), and
/// `clips::insert` computes it from [`prepare`] before the row exists.
pub fn index(conn: &Connection, rowid: i64, body: &str) -> rusqlite::Result<()> {
    index_prepared(conn, rowid, &prepare(body))
}

/// The body as the index stores it — folded, then cut to [`SEARCH_TEXT_MAX_BYTES`] — whose
/// length is what the clip's cost charges for its index entry.
///
/// **Fold first, truncate second**, and the order is worth more than it looks. Full-width text
/// is three bytes a character and its width-neutral form is one, so truncating first would
/// spend the whole 128 KiB cap on a third of the characters that fit — a Japanese user's clip
/// would be a third as searchable as an English one of the same length on screen.
pub(crate) fn prepare(body: &str) -> String {
    let folded = normalize::for_index(body);
    clips::truncate_on_char_boundary(&folded, SEARCH_TEXT_MAX_BYTES).to_owned()
}

/// [`index`] for a body already [`prepare`]d.
pub(super) fn index_prepared(conn: &Connection, rowid: i64, body: &str) -> rusqlite::Result<()> {
    conn.execute("DELETE FROM clip_search WHERE rowid = ?1", params![rowid])?;
    conn.execute(
        "INSERT INTO clip_search (rowid, body) VALUES (?1, ?2)",
        params![rowid, body],
    )?;
    Ok(())
}

/// One clip's searchable text: **its name, then its content**.
///
/// The name is what the user chose, so it is the string they are most likely to
/// type — and for a named credential ("prod deploy token") it is very often the
/// *only* string they could type, because the content is a random token. A row that
/// draws a name it cannot be found by is the shape of bug where the feature still
/// appears to work.
///
/// One field rather than two FTS5 columns, and a newline rather than a space, and
/// both choices are about what a query is allowed to match across. A single-line
/// search box cannot produce a newline, and Rust's `regex` does not let `.` cross
/// one, so `exact` and `regex` cannot accidentally match a phrase that is half name
/// and half content. `fuzzy` can, because a subsequence crosses anything — it is
/// then more permissive here than in the renderer, which matches the two
/// separately, and that is the safe direction: this side narrows, the renderer
/// highlights, and a row it cannot paint a span on still draws its own preview.
pub(super) fn indexed_body(label: Option<&str>, text: &str) -> String {
    match label {
        Some(label) if !label.trim().is_empty() && !text.is_empty() => {
            format!("{label}\n{text}")
        }
        Some(label) if !label.trim().is_empty() => label.to_owned(),
        _ => text.to_owned(),
    }
}

/// Re-derive one clip's whole index entry from the row as it now stands.
///
/// For every write that changes what a clip should be findable by without changing
/// the text itself — [`clips::set_label`], [`clips::set_alias`], revealing a secret.
/// Each of those could have patched the index in its own way; a single derivation
/// is what stops one of them disagreeing about a secret, which is the disagreement
/// that leaks a token.
///
/// A clip that is no longer there is not an error, on the same reasoning as
/// `clips::get`: by the time a rename commits, eviction may have removed the row.
pub(super) fn reindex(conn: &Connection, id: &str) -> Result<()> {
    let row = conn
        .query_row(
            "SELECT rowid, preview_text, meta_json, pin_alias FROM clips WHERE id = ?1",
            [id],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, Option<String>>(3)?,
                ))
            },
        )
        .optional()?;

    let Some((rowid, preview_text, meta_json, pin_alias)) = row else {
        return Ok(());
    };
    let body = body_for_stored_clip(conn, id, &preview_text, &meta_json, pin_alias.as_deref());
    index(conn, rowid, &body)?;
    // The body is part of what the clip costs the byte budget, and so are the name and the
    // preview the caller has just written.
    super::cost::refresh(conn, id)?;
    Ok(())
}

/// What a clip that is already in the database contributes to the index.
///
/// **A hidden clip contributes its name and nothing else.** Not its preview, which
/// is *usually* the same string — `set_secret` writes the name there — but is stale
/// the moment the clip is renamed while hidden. Taking the name from `meta` instead
/// means a renamed secret is findable by the name the row actually draws, and the
/// contents stay out either way.
///
/// A clip with no text flavour, or one whose blob will not read, falls back to its
/// preview: an image's synthesized description ("PNG image 800×600") is what makes
/// it findable at all, and one unreadable blob should cost that clip's depth of
/// search rather than the whole operation.
fn body_for_stored_clip(
    conn: &Connection,
    id: &str,
    preview_text: &str,
    meta_json: &str,
    pin_alias: Option<&str>,
) -> String {
    let label = clips::search_label(meta_json, pin_alias);

    if !clips::may_index_contents(meta_json) {
        return indexed_body(label.as_deref(), "");
    }

    // The head `insert` indexed, never the whole file (`clips::plain_text_head_on`): this runs
    // inside the caller's transaction, on the connection capture waits for.
    let text = match clips::plain_text_head_on(conn, id) {
        Ok(Some(text)) if !text.trim().is_empty() => text,
        Ok(_) => preview_text.to_owned(),
        Err(err) => {
            tracing::warn!("could not read text of clip {id} to index it: {err}");
            preview_text.to_owned()
        }
    };
    // The text `recall::ocr` read out of an image, after its description — the same rule
    // `clips::insert` indexes by, so a backfill and a rename find what a capture found.
    let text = crate::recall::with_ocr_text(text, meta_json);
    indexed_body(label.as_deref(), &text)
}

// ── catching up an existing database ─────────────────────────────────────────

/// One step's allowance. Three bounds, because a step runs either on a
/// background thread (where bytes matter) or on the way into a search (where
/// only the clock does).
#[derive(Debug, Clone, Copy)]
pub struct BackfillBudget {
    pub max_rows: usize,
    pub max_bytes: usize,
    pub time: Duration,
}

/// What a step did, so a caller can loop until `done` and log something true.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BackfillProgress {
    pub indexed: usize,
    pub done: bool,
}

/// Index a bounded slice of the clips that existed before migration 5, newest
/// first.
///
/// **Why incremental rather than one statement in the migration.** Building this
/// index is ~12 MB of text per second on a warm machine, and a populated history
/// is tens to hundreds of megabytes of text: a backfill inside migration 5 would
/// be a launch that hangs for ten seconds after an update, with no window on
/// screen to explain itself. So migration 5 records a cursor — one row, one
/// `MAX(rowid)` lookup, microseconds — and the work happens afterwards in slices.
///
/// **Why newest first.** The clip a user searches for is overwhelmingly one they
/// copied recently, so walking `rowid` downward makes the visible part of the
/// history whole first. Until a row is reached, `search` still finds it the old
/// way (see [`unindexed_hits`]), so no clip is ever *less* findable than it was
/// before this change.
///
/// Idempotent: a step re-entered after a crash re-indexes at most the rows in
/// flight, and [`index`] replaces rather than appends.
pub fn backfill_step(store: &Store, budget: &BackfillBudget) -> Result<BackfillProgress> {
    let started = Instant::now();

    // Cheap check first, on a plain read: once the backfill is done this function
    // is called on every keystroke forever and must cost one row lookup, not a
    // transaction.
    {
        let conn = store.conn();
        if backfill_is_complete(&conn)? {
            return Ok(BackfillProgress {
                indexed: 0,
                done: true,
            });
        }
    }

    let mut guard = store.conn();
    let tx = guard.transaction()?;

    let mut next: i64 = tx.query_row(
        "SELECT next_rowid FROM clip_search_backfill WHERE id = 1",
        [],
        |r| r.get(0),
    )?;

    let mut indexed = 0;
    let mut bytes = 0;
    let mut finished = false;

    while indexed < budget.max_rows && bytes < budget.max_bytes && started.elapsed() < budget.time {
        let chunk = pending_chunk(&tx, next, BACKFILL_CHUNK)?;
        if chunk.is_empty() {
            finished = true;
            break;
        }

        for pending in chunk {
            let body = backfill_body(&tx, &pending);
            bytes += body.len();
            index(&tx, pending.rowid, &body)?;
            // A clip upgraded before it was indexed cost no index entry (migration 9); now it
            // has one.
            super::cost::refresh_rowid(&tx, pending.rowid)?;
            // Exclusive bound: everything below this rowid is still owed.
            next = pending.rowid;
            indexed += 1;

            if indexed >= budget.max_rows
                || bytes >= budget.max_bytes
                || started.elapsed() >= budget.time
            {
                break;
            }
        }
    }

    tx.execute(
        "UPDATE clip_search_backfill
            SET next_rowid = ?1, done = ?2
          WHERE id = 1",
        params![if finished { 0 } else { next }, i64::from(finished)],
    )?;
    tx.commit()?;

    if indexed > 0 {
        tracing::debug!("search index backfill: {indexed} clips, done={finished}");
    }
    Ok(BackfillProgress { indexed, done: finished })
}

/// Whether every clip is in the index, so `search` can skip the fallback query
/// and a background task can stop.
pub fn backfill_is_complete(conn: &Connection) -> Result<bool> {
    let done: Option<i64> = conn
        .query_row(
            "SELECT done FROM clip_search_backfill WHERE id = 1",
            [],
            |r| r.get(0),
        )
        .ok();
    // A missing row means a database that never had anything to backfill.
    Ok(done.unwrap_or(1) != 0)
}

/// A clip the backfill still owes an index entry.
struct Pending {
    rowid: i64,
    id: String,
    preview_text: String,
    meta_json: String,
    pin_alias: Option<String>,
}

fn pending_chunk(conn: &Connection, below: i64, chunk: usize) -> Result<Vec<Pending>> {
    let mut stmt = conn.prepare(
        "SELECT rowid, id, preview_text, meta_json, pin_alias
           FROM clips
          WHERE rowid < ?1
          ORDER BY rowid DESC
          LIMIT ?2",
    )?;
    let rows = stmt.query_map(params![below, chunk as i64], |row| {
        Ok(Pending {
            rowid: row.get(0)?,
            id: row.get(1)?,
            preview_text: row.get(2)?,
            meta_json: row.get(3)?,
            pin_alias: row.get(4)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<Pending>>>()?)
}

/// The backfill's body for one clip — the same derivation every other write path
/// uses, deliberately: a backfill that computed its own would be the one place a
/// hidden clip's contents could come back, weeks after the user hid it, and nobody
/// would connect it to hiding.
fn backfill_body(conn: &Connection, pending: &Pending) -> String {
    body_for_stored_clip(
        conn,
        &pending.id,
        &pending.preview_text,
        &pending.meta_json,
        pending.pin_alias.as_deref(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::{ClipKind, ClipSource, PREVIEW_TEXT_MAX_BYTES};
    use crate::store::clips::{
        insert, new_id, set_alias, set_label, set_pinned, set_secret, FlavorBytes, NewClip,
        NewFlavor,
    };

    fn store() -> Store {
        Store::open_in_memory().unwrap()
    }

    /// A text clip whose preview is truncated exactly as the capture pipeline
    /// truncates it, so a fixture longer than the preview cap behaves like a real
    /// long clip instead of a row with an impossibly long preview.
    fn text_clip(hash: &str, text: &str, at: &str) -> NewClip {
        NewClip {
            id: new_id(),
            kind: ClipKind::Text,
            hash: hash.into(),
            preview_text: clips::truncate_on_char_boundary(text, PREVIEW_TEXT_MAX_BYTES).to_owned(),
            source: ClipSource {
                bundle_id: Some("com.apple.Safari".into()),
                app_name: Some("Safari".into()),
            },
            meta: serde_json::json!({}),
            flavors: vec![NewFlavor {
                uti: crate::capture::classify::UTI_TEXT.into(),
                bytes: FlavorBytes::Inline(text.as_bytes().to_vec()),
            }],
            copied_at: at.into(),
        }
    }

    fn add(s: &Store, hash: &str, text: &str) -> String {
        let clip = text_clip(hash, text, "2026-09-17T10:00:00Z");
        insert(s, &clip).unwrap();
        clip.id
    }

    /// A document with `needle` buried `at` bytes in — past the preview cap, so
    /// only an index over the full text can find it.
    fn document(needle: &str, at: usize) -> String {
        let mut text = String::with_capacity(at + needle.len() + 32);
        while text.len() < at {
            text.push_str("filler words about nothing in particular ");
        }
        text.push_str(needle);
        text.push_str(" and the document continues afterwards");
        text
    }

    fn found(s: &Store, mode: SearchMode, query: &str) -> Vec<String> {
        search(s, mode, query, SortBy::FirstCopiedAt, 50)
            .unwrap()
            .into_iter()
            .map(|c| c.id)
            .collect()
    }

    // ── what the index cannot see ────────────────────────────────────────

    /// A history in which `text` is the oldest of 201 clips, so a search must read past the
    /// ~√(limit × history) rows `ordered_indexed_hits` takes in order — here about a hundred —
    /// before it answers from the index's `MATCH`, as every search in a real history does.
    fn behind_two_hundred_newer_clips(text: &str) -> (Store, String) {
        let s = store();
        let id = add(&s, "planted", text);
        for n in 0..200 {
            add(&s, &format!("filler-{n}"), &format!("filler clip number {n}"));
        }
        (s, id)
    }

    #[test]
    fn a_query_the_fold_shortens_below_a_trigram_is_still_found_exactly() {
        // Halfwidth `ｶﾞｷ` is three characters as typed and `ガキ`, two, once folded, and the
        // trigram index matches no row for a phrase of two. `exact` judged the length on what
        // was typed and asked the index, so past the rows it reads in order it found nothing —
        // a one-clip store hides that, because the in-order read reaches every row.
        let (s, id) = behind_two_hundred_newer_clips("ﾃｽﾄ ｶﾞｷ ﾉｰﾄ");
        for mode in [SearchMode::Exact, SearchMode::Mixed, SearchMode::Fuzzy] {
            assert_eq!(found(&s, mode, "ｶﾞｷ"), vec![id.clone()], "{mode:?}");
        }
    }

    #[test]
    fn a_query_whose_marks_the_index_drops_is_found_by_reading_the_text() {
        // The tokenizer drops U+0301 when it composes with nothing (`normalize::dropped_by_index`),
        // so `q` + U+0301 + `x` is three characters to Rust and the two-character phrase `qx`
        // to the index, which matches no row.
        let (s, id) = behind_two_hundred_newer_clips("the q\u{301}x mark");
        assert_eq!(found(&s, SearchMode::Exact, "q\u{301}x"), vec![id]);
    }

    #[test]
    fn a_query_with_a_nul_in_it_searches_rather_than_failing() {
        // Found by the `search` fuzz target. FTS5 reads its query as a C string, so the
        // phrase ended at the NUL, unclosed, and `exact` and `mixed` returned the storage
        // error "unterminated string" instead of results. A NUL arrives in the search field
        // by paste, and a clip can hold one.
        let s = store();
        let id = add(&s, "nul", "bytes a\0b\0c from a terminal");
        for mode in [SearchMode::Exact, SearchMode::Mixed, SearchMode::Fuzzy] {
            let hits = search(&s, mode, "a\0b\0c", SortBy::FirstCopiedAt, 50)
                .unwrap_or_else(|e| panic!("{mode:?} failed: {e}"));
            assert_eq!(hits.into_iter().map(|c| c.id).collect::<Vec<_>>(), vec![id.clone()], "{mode:?}");
        }
    }

    // ── the 4 KiB cliff ──────────────────────────────────────────────────

    #[test]
    fn a_word_five_kilobytes_into_a_document_is_found() {
        // The headline defect. `preview_text` stops at 4096 bytes, so the old
        // `WHERE preview_text LIKE '%…%'` could not reach this word — and the
        // failure looked exactly like a lost clip rather than a search limit.
        let s = store();
        let id = add(&s, "deep", &document("marmalade", 5 * 1024));

        assert_eq!(found(&s, SearchMode::Exact, "marmalade"), vec![id]);
    }

    #[test]
    fn every_mode_reaches_past_the_preview_cap() {
        // One mode reaching the full text is not the feature; the setting is.
        // `fuzzy` matters most — it is the shipped default, so a fix that only
        // worked in `exact` would be invisible to almost every user.
        let s = store();
        let id = add(&s, "deep", &document("marmalade", 5 * 1024));

        for mode in [
            SearchMode::Exact,
            SearchMode::Fuzzy,
            SearchMode::Mixed,
            SearchMode::Regex,
        ] {
            assert_eq!(
                found(&s, mode, "marmalade"),
                vec![id.clone()],
                "{mode:?} could not reach past the preview cap"
            );
        }
    }

    #[test]
    fn a_needle_a_hundred_kilobytes_into_a_several_hundred_kilobyte_clip_is_found() {
        // The index cost, exercised rather than assumed: a 400 KB clip is a
        // realistic "copy the whole file" paste, and this is the row that pays
        // the trigram bill.
        let s = store();
        let mut text = document("marmalade", 100 * 1024);
        text.push_str(&"tail padding ".repeat(24_000));
        assert!(text.len() > 400_000, "fixture is not a large clip");
        let id = add(&s, "huge", &text);

        assert_eq!(found(&s, SearchMode::Exact, "marmalade"), vec![id]);
    }

    #[test]
    fn text_past_the_index_cap_is_honestly_not_searchable() {
        // The stated limit, asserted so it stays a decision rather than becoming
        // a surprise: the index holds SEARCH_TEXT_MAX_BYTES per clip, the flavour
        // still holds every byte, and the clip still pastes in full.
        let s = store();
        let id = add(
            &s,
            "beyond",
            &document("marmalade", SEARCH_TEXT_MAX_BYTES + 4096),
        );

        assert!(found(&s, SearchMode::Exact, "marmalade").is_empty());
        assert!(
            clips::plain_text(&s, &id)
                .unwrap()
                .unwrap()
                .contains("marmalade"),
            "the clip must still paste in full"
        );
    }

    #[test]
    fn a_clip_whose_text_lives_on_disk_is_indexed_too() {
        // Flavours over INLINE_BLOB_MAX_BYTES are files, and reading one is the
        // only way to index it. An index that quietly covered only inline clips
        // would fail on exactly the large documents this work is about.
        let dir = tempfile::tempdir().unwrap();
        let s = store();
        let id = new_id();
        let text = document("marmalade", 5 * 1024);
        let path = clips::blob_dir_for(dir.path(), &id).join("0.txt");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, text.as_bytes()).unwrap();

        insert(
            &s,
            &NewClip {
                id: id.clone(),
                flavors: vec![NewFlavor {
                    uti: crate::capture::classify::UTI_TEXT.into(),
                    bytes: FlavorBytes::OnDisk {
                        path,
                        byte_size: text.len() as u64,
                    },
                }],
                ..text_clip("ondisk", &text, "2026-09-17T10:00:00Z")
            },
        )
        .unwrap();

        assert_eq!(found(&s, SearchMode::Exact, "marmalade"), vec![id]);
    }

    fn indexed(s: &Store, id: &str) -> String {
        s.conn()
            .query_row(
                "SELECT body FROM clip_search WHERE rowid = (SELECT rowid FROM clips WHERE id = ?1)",
                [id],
                |r| r.get(0),
            )
            .unwrap()
    }

    #[test]
    fn renaming_a_long_text_clip_indexes_the_head_its_capture_did_and_not_the_whole_file() {
        // A rename, an unhide and the backfill re-derive a clip's index entry inside their
        // transaction, and they read the whole file to do it — a 500 MB text clip held the
        // store's one connection, and so the next capture, for the read and the fold of all
        // of it, to keep 128 KiB. What a test can see is the other half: full-width text folds
        // to a third of its bytes, so the whole file's fold fills the cap where the head
        // `insert` read does not, and the renamed clip's body (and cost) was not its capture's.
        let dir = tempfile::tempdir().unwrap();
        let s = store();
        let id = new_id();
        let text = "ＡＢＣ１２３".repeat(40_000);
        let path = clips::blob_dir_for(dir.path(), &id).join("0.txt");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, text.as_bytes()).unwrap();
        insert(
            &s,
            &NewClip {
                id: id.clone(),
                flavors: vec![NewFlavor {
                    uti: crate::capture::classify::UTI_TEXT.into(),
                    bytes: FlavorBytes::OnDisk { path, byte_size: text.len() as u64 },
                }],
                ..text_clip("wide", &text, "2026-09-17T10:00:00Z")
            },
        )
        .unwrap();
        let head = String::from_utf8_lossy(&text.as_bytes()[..SEARCH_TEXT_MAX_BYTES + 4]).into_owned();
        assert_eq!(indexed(&s, &id), prepare(&head), "the premise: insert indexes the head");

        set_label(&s, &id, Some("notes")).unwrap();

        let body = indexed(&s, &id);
        assert_eq!(body, prepare(&indexed_body(Some("notes"), &head)));
        assert!(body.len() < SEARCH_TEXT_MAX_BYTES / 2, "the whole file was folded: {} bytes", body.len());
    }

    // ── using the index ──────────────────────────────────────────────────

    #[test]
    fn an_exact_search_asks_the_index_instead_of_reading_every_row() {
        // Defect 2, asserted against the planner rather than argued: `clips_fts`
        // was maintained by three triggers and queried by nothing, so every
        // keystroke was a full-table scan that no index could serve.
        let s = store();
        add(&s, "one", "the quick brown fox");
        let conn = s.conn();
        let sql = format!(
            "EXPLAIN QUERY PLAN SELECT {CLIP_COLUMNS}
               FROM clip_search JOIN clips c ON c.rowid = clip_search.rowid
              WHERE clip_search MATCH ?2
              ORDER BY c.pinned DESC, {} DESC
              LIMIT ?1",
            SortBy::FirstCopiedAt.column()
        );
        let mut stmt = conn.prepare(&sql).unwrap();
        let plan: Vec<String> = stmt
            .query_map(params![50i64, "\"brown\""], |r| r.get::<_, String>(3))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();

        assert!(
            plan.iter().any(|step| step.contains("clip_search VIRTUAL TABLE INDEX")),
            "the plan does not use the FTS index: {plan:?}"
        );
        // Compared per step and trimmed, because `SCAN clip_search …` contains the
        // substring this is looking for and would pass a naive `contains`.
        assert!(
            !plan.iter().any(|step| step.trim() == "SCAN c"),
            "the plan still scans the clips table: {plan:?}"
        );
    }

    #[test]
    fn the_scan_reads_the_body_column_it_thinks_it_appended() {
        // `CLIP_COLUMN_COUNT` is an offset into a column list written elsewhere.
        // Get it wrong and the scan silently matches against the preview — the
        // exact bug this change exists to remove, reintroduced invisibly.
        let s = store();
        add(&s, "one", &document("marmalade", 5 * 1024));
        let conn = s.conn();
        let sql = format!(
            "SELECT {CLIP_COLUMNS}, COALESCE(s.body, c.preview_text)
               FROM clips c LEFT JOIN clip_search s ON s.rowid = c.rowid"
        );
        let body: String = conn
            .prepare(&sql)
            .unwrap()
            .query_row([], |r| r.get(CLIP_COLUMN_COUNT))
            .unwrap();

        assert!(body.len() > PREVIEW_TEXT_MAX_BYTES, "that is the preview, not the body");
        assert!(body.contains("marmalade"));
    }

    // ── the four modes ───────────────────────────────────────────────────

    #[test]
    fn each_mode_means_what_the_renderers_matcher_means() {
        // The modes have to agree across the wire: the surface recomputes the
        // match to draw highlight spans (`src/surfaces/clipboard/search.ts`), so
        // a row this narrowed to but that matcher rejects arrives and then
        // vanishes.
        let s = store();
        let id = add(&s, "one", "retry function for the upload");

        // exact is a substring, so scattered letters must not match…
        assert_eq!(found(&s, SearchMode::Exact, "retry function"), vec![id.clone()]);
        assert!(found(&s, SearchMode::Exact, "ret fn").is_empty());
        // …but fuzzy is a subsequence, whitespace ignored.
        assert_eq!(found(&s, SearchMode::Fuzzy, "ret fn"), vec![id.clone()]);
        // mixed takes either.
        assert_eq!(found(&s, SearchMode::Mixed, "ret fn"), vec![id.clone()]);
        assert_eq!(found(&s, SearchMode::Mixed, "retry function"), vec![id.clone()]);
        // regex is a pattern, not a phrase.
        assert_eq!(found(&s, SearchMode::Regex, r"retry\s+func\w+"), vec![id]);
    }

    #[test]
    fn exact_matches_inside_a_word_the_way_the_old_filter_did() {
        // The reason the index is a trigram index. `unicode61` tokenizes words,
        // so `oobar` would stop finding `foobar` — a recall regression against
        // the `LIKE '%…%'` this replaces, in exchange for a smaller index.
        let s = store();
        let id = add(&s, "one", "the foobar identifier");

        assert_eq!(found(&s, SearchMode::Exact, "oobar"), vec![id]);
    }

    #[test]
    fn a_search_is_case_insensitive_in_every_mode() {
        let s = store();
        let id = add(&s, "one", "Élysée Palace Marmalade");

        for mode in [
            SearchMode::Exact,
            SearchMode::Fuzzy,
            SearchMode::Mixed,
            SearchMode::Regex,
        ] {
            assert_eq!(found(&s, mode, "MARMALADE"), vec![id.clone()], "{mode:?}");
        }
        // Including the folding SQLite's own LIKE never did.
        assert_eq!(found(&s, SearchMode::Exact, "élysée"), vec![id]);
    }

    #[test]
    fn punctuation_and_wildcards_are_searched_for_literally() {
        // Two escaping bugs in one test. `%` and `_` are `LIKE` wildcards, and
        // `AND`, `OR`, `*` and `(` are FTS5 *syntax* — unquoted, a search for
        // `a OR b` silently becomes a boolean query and `100% (net)` is a syntax
        // error rather than a search.
        let s = store();
        let percent = add(&s, "pct", "margin is 100% (net) today");
        add(&s, "other", "margin is 40 net today");

        assert_eq!(found(&s, SearchMode::Exact, "100% (net)"), vec![percent]);
        let under = add(&s, "under", "call a_b_c now");
        assert_eq!(found(&s, SearchMode::Exact, "a_b_c"), vec![under]);
        assert!(found(&s, SearchMode::Exact, "a AND c").is_empty());
    }

    #[test]
    fn a_two_character_query_still_finds_its_clip() {
        // FTS5's trigram tokenizer produces nothing for one or two characters, so
        // the index answers "no rows" rather than "cannot help" — a query that
        // silently matched nothing would be the same invisible failure again.
        let s = store();
        let id = add(&s, "one", &document("go", 5 * 1024));

        assert_eq!(found(&s, SearchMode::Exact, "go"), vec![id]);
    }

    #[test]
    fn an_image_clip_is_findable_by_its_synthesized_description() {
        // Flavour-only clips have no text at all; the pipeline gives them "PNG
        // image 800×600" precisely so they can be found later.
        let s = store();
        let id = new_id();
        insert(
            &s,
            &NewClip {
                id: id.clone(),
                kind: ClipKind::Image,
                preview_text: "PNG image 800×600".into(),
                flavors: vec![NewFlavor {
                    uti: "public.png".into(),
                    bytes: FlavorBytes::Inline(vec![7u8; 64]),
                }],
                ..text_clip("img", "", "2026-09-17T10:00:00Z")
            },
        )
        .unwrap();

        assert_eq!(found(&s, SearchMode::Exact, "PNG image"), vec![id]);
    }

    // ── a clip's name ────────────────────────────────────────────────────

    #[test]
    fn a_clip_is_findable_by_the_name_the_user_gave_it_in_every_mode() {
        // The regression that made this section exist. A name lives in
        // `meta_json.$.label`, not in any column the index used to read, so the first
        // version of this module returned zero rows for "prod deploy" — while the row
        // went on drawing "prod deploy token". For a named credential the name is
        // usually the *only* string a user could search for, because the content is a
        // random token; the renderer used to catch this and no longer filters, so this
        // side has to.
        let s = store();
        let id = add(&s, "tok", "ghp_0123456789abcdefghij");
        set_label(&s, &id, Some("prod deploy token")).unwrap();

        for mode in [
            SearchMode::Exact,
            SearchMode::Fuzzy,
            SearchMode::Mixed,
            SearchMode::Regex,
        ] {
            assert_eq!(
                found(&s, mode, "prod deploy"),
                vec![id.clone()],
                "{mode:?} cannot find a clip by its name"
            );
        }
        // Regex against the name specifically, anchored: the name is at the head of
        // the indexed body, so `^` means what a user anchoring a name would expect.
        assert_eq!(found(&s, SearchMode::Regex, "^prod.*token"), vec![id.clone()]);
        // And the contents still match, which is the half that already worked.
        assert_eq!(found(&s, SearchMode::Exact, "0123456789"), vec![id]);
    }

    #[test]
    fn renaming_a_clip_makes_the_new_name_find_it_and_the_old_one_stop() {
        // Re-derivation rather than "add the new name to the index": a rename that
        // only appended would leave the clip answering to a name it no longer has,
        // which is worse than not being findable — the user renamed it *because* the
        // old name was wrong.
        let s = store();
        let id = add(&s, "tok", "ghp_0123456789abcdefghij");
        set_label(&s, &id, Some("staging token")).unwrap();
        assert_eq!(found(&s, SearchMode::Exact, "staging"), vec![id.clone()]);

        set_label(&s, &id, Some("prod deploy token")).unwrap();

        assert_eq!(found(&s, SearchMode::Exact, "prod deploy"), vec![id]);
        assert!(
            found(&s, SearchMode::Exact, "staging").is_empty(),
            "the clip still answers to its old name"
        );
    }

    #[test]
    fn clearing_a_name_leaves_the_contents_findable() {
        // The other direction of the same re-derivation. Dropping the name must not
        // drop the body with it: "remove the label" is a rename, not a deletion, and a
        // clip that became unsearchable because its name was cleared would be the
        // 4 KiB defect again with a different cause.
        let s = store();
        let id = add(&s, "tok", "the marmalade recipe");
        set_label(&s, &id, Some("breakfast")).unwrap();

        set_label(&s, &id, None).unwrap();

        assert!(found(&s, SearchMode::Exact, "breakfast").is_empty());
        assert_eq!(found(&s, SearchMode::Exact, "marmalade"), vec![id]);
    }

    #[test]
    fn an_alias_long_enough_to_read_as_a_name_is_indexed_and_a_single_letter_is_not() {
        // `format.ts`'s `clipLabel` falls back to `pin_alias` when it is longer than
        // one character, so a multi-character alias is a *name* on screen and has to be
        // searchable like one. A single character is the ⌥<letter> accelerator, and
        // indexing "f" would make one clip match a third of everything anyone types.
        let s = store();
        let named = add(&s, "one", "some random text");
        let keyed = add(&s, "two", "other random text");
        set_alias(&s, &named, Some("deploy")).unwrap();
        set_alias(&s, &keyed, Some("f")).unwrap();

        assert_eq!(found(&s, SearchMode::Exact, "deploy"), vec![named]);
        assert!(
            !found(&s, SearchMode::Fuzzy, "f").contains(&keyed),
            "a one-character accelerator was indexed as searchable text"
        );
    }

    #[test]
    fn a_hidden_clip_is_found_by_its_name_folded_as_every_other_body_is() {
        // Hiding scrubs the index in a trigger (migration 5), and SQL cannot fold: the trigger
        // writes the name as typed. `set_secret` refreshed only the cost after it, so a hidden clip
        // named in full-width letters — what a Japanese input method types — was found by no
        // query, while the same name on a visible clip was. It re-derives the entry now, the way
        // every other write does.
        let s = store();
        let id = add(&s, "h", "ghp_averyrealsecrettoken");
        set_label(&s, &id, Some("ｐｒｏｄ ｔｏｋｅｎ")).unwrap();
        assert_eq!(found(&s, SearchMode::Exact, "prod token"), vec![id.clone()], "the premise");

        set_secret(&s, &id, true).unwrap();

        assert_eq!(found(&s, SearchMode::Exact, "prod token"), vec![id.clone()]);
        assert!(!indexed(&s, &id).contains("ghp_"), "hiding left the contents in the index");
    }

    #[test]
    fn renaming_a_hidden_clip_finds_it_by_the_new_name_and_still_not_by_its_contents() {
        // Two rules meeting, and the dangerous corner: renaming a secret re-indexes it,
        // and a re-index is exactly the operation that could put the token back. The
        // name comes from `meta` rather than from the stale preview, so the new name
        // works immediately — with the body still withheld.
        let s = store();
        let id = add(&s, "tok", "ghp_averyrealsecrettoken");
        set_label(&s, &id, Some("staging token")).unwrap();
        set_secret(&s, &id, true).unwrap();

        set_label(&s, &id, Some("prod deploy token")).unwrap();

        assert_eq!(found(&s, SearchMode::Exact, "prod deploy"), vec![id]);
        assert!(found(&s, SearchMode::Exact, "staging").is_empty());
        for mode in [
            SearchMode::Exact,
            SearchMode::Fuzzy,
            SearchMode::Mixed,
            SearchMode::Regex,
        ] {
            assert!(
                found(&s, mode, "averyrealsecrettoken").is_empty(),
                "{mode:?} found a hidden clip's contents after it was renamed"
            );
        }
    }

    #[test]
    fn a_name_is_findable_before_the_backfill_reaches_the_clip() {
        // Names are indexed, so every row indexed by migration 5 needs re-indexing —
        // and while that runs, the fallback has to match names too. Without it, naming
        // a clip would make it unfindable for as long as the catch-up took, which is
        // the same regression with an end date.
        let (s, ids) = partially_indexed_store();
        let oldest = ids[0].clone();
        set_label(&s, &oldest, Some("prod deploy token")).unwrap();
        // `set_label` re-indexes, so put the row back in the un-indexed state the
        // backfill will find it in.
        s.conn()
            .execute(
                "DELETE FROM clip_search WHERE rowid = (SELECT rowid FROM clips WHERE id = ?1)",
                [&oldest],
            )
            .unwrap();

        let hits = found(&s, SearchMode::Exact, "prod deploy");

        assert!(!is_indexed(&s, &oldest), "this test needs an un-indexed row");
        assert_eq!(hits, vec![oldest]);
    }

    #[test]
    fn the_backfill_indexes_a_name_that_predates_the_index_knowing_about_names() {
        // Migration 6's whole purpose, from the other end: a database indexed by
        // migration 5 holds bodies with no names in them, and the re-armed backfill is
        // what repairs them.
        let s = store();
        let id = add(&s, "tok", "ghp_0123456789abcdefghij");
        set_label(&s, &id, Some("prod deploy token")).unwrap();
        reopen_backfill(&s);

        drain_backfill(&s);

        assert_eq!(found(&s, SearchMode::Exact, "prod deploy"), vec![id]);
    }

    // ── regex, bounded ───────────────────────────────────────────────────

    // ── the one fold ─────────────────────────────────────────────────────

    /// The three spellings of one word that a user cannot tell apart on screen:
    /// unaccented, precomposed, decomposed.
    fn cafe_fixture(s: &Store) -> (String, String, String) {
        let plain = add(s, "plain", "a cafe on the corner");
        let nfc = add(s, "nfc", "a caf\u{e9} on the square");
        let nfd = add(s, "nfd", "a cafe\u{301} on the river");
        (plain, nfc, nfd)
    }

    fn sorted(mut ids: Vec<String>) -> Vec<String> {
        ids.sort();
        ids
    }

    #[test]
    fn the_fold_runs_before_the_truncation_so_full_width_text_is_not_a_third_as_searchable() {
        // A full-width character is three bytes and its width-neutral form is one,
        // so the order of these two steps decides how much of a Japanese user's
        // clip is searchable at all. Truncating first would cap the index at
        // 128 KiB of *three-byte* characters and then fold them down to ~43 KiB,
        // throwing away two thirds of the text that fits.
        let s = store();
        let id = add(&s, "wide", "placeholder");
        let conn = s.conn();
        let rowid: i64 = conn
            .query_row("SELECT rowid FROM clips WHERE id = ?1", [&id], |r| r.get(0))
            .unwrap();

        // 4 MiB of full-width Latin.
        let mut wide = String::with_capacity(4 * 1024 * 1024 + 64);
        while wide.len() < 4 * 1024 * 1024 {
            wide.push_str("\u{ff4d}\u{ff41}\u{ff52}\u{ff4d}\u{ff41}\u{ff4c}\u{ff41}\u{ff44}\u{ff45}\u{ff20}");
        }
        index(&conn, rowid, &wide).unwrap();

        let (bytes, chars, is_ascii): (i64, i64, bool) = conn
            .query_row(
                "SELECT length(CAST(body AS BLOB)), length(body), body = CAST(body AS TEXT)
                   FROM clip_search WHERE rowid = ?1",
                [rowid],
                |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, i64>(2)? == 1)),
            )
            .unwrap();
        let _ = is_ascii;

        assert!(bytes <= 131_072, "{bytes} bytes written, cap is 131,072");
        assert!(bytes > 131_072 - 16, "{bytes} bytes is well under the cap");
        // The fold happened: one byte per character rather than three. Truncating
        // first would have left roughly 43,690 characters here.
        assert_eq!(bytes, chars, "the stored body is not single-byte, so it was not folded");
        assert!(chars > 130_000, "only {chars} characters survived");
    }

    #[test]
    fn the_three_modes_agree_about_membership_for_each_of_three_queries() {
        // `DIBS-M54`'s accusation, turned into a test: a user cycling the mode chip
        // must not watch rows appear and disappear. The three queries are the
        // three fold classes — ASCII against accents, ASCII against full width,
        // and non-ASCII against itself.
        let s = store();
        let (plain, nfc, nfd) = cafe_fixture(&s);
        let flat = add(&s, "flat", "the marmalade recipe");
        let wide = add(
            &s,
            "wide",
            "\u{ff4d}\u{ff41}\u{ff52}\u{ff4d}\u{ff41}\u{ff4c}\u{ff41}\u{ff44}\u{ff45} jar",
        );
        let han = add(&s, "han", "\u{d14c}\u{c2a4}\u{d1b8} notes");

        for (query, want) in [
            ("cafe", vec![plain.clone(), nfc.clone(), nfd.clone()]),
            ("marmalade", vec![flat.clone(), wide.clone()]),
            ("\u{d14c}\u{c2a4}\u{d1b8}", vec![han.clone()]),
        ] {
            let mut answers = Vec::new();
            for mode in [SearchMode::Exact, SearchMode::Fuzzy, SearchMode::Mixed] {
                let got = sorted(found(&s, mode, query));
                assert_eq!(got, sorted(want.clone()), "{query:?} in {mode:?}");
                answers.push(got);
            }
            assert!(
                answers.windows(2).all(|w| w[0] == w[1]),
                "the three modes disagreed about {query:?}: {answers:?}"
            );
        }
        // The control: the probe can return a different set, so the agreements
        // above are not three copies of "everything".
        assert_eq!(found(&s, SearchMode::Exact, "zzzznothing"), Vec::<String>::new());
    }

    #[test]
    fn an_unaccented_query_finds_every_spelling_and_an_accented_one_narrows_to_the_accented_ones() {
        // `D14`'s P1, both halves, in one test because either half alone is a
        // worse product than today: recall without the narrowing makes the accent
        // key meaningless, and narrowing without the recall is what shipped.
        let s = store();
        let (plain, nfc, nfd) = cafe_fixture(&s);

        assert_eq!(
            sorted(found(&s, SearchMode::Exact, "cafe")),
            sorted(vec![plain.clone(), nfc.clone(), nfd.clone()]),
            "an ASCII query reaches all three spellings"
        );
        assert_eq!(
            sorted(found(&s, SearchMode::Exact, "caf\u{e9}")),
            sorted(vec![nfc.clone(), nfd.clone()]),
            "an accented query narrows to the accented rows — and reaches BOTH of \
             them, because the decomposed spelling is the same word"
        );
        assert_eq!(
            sorted(found(&s, SearchMode::Exact, "cafe\u{301}")),
            sorted(vec![nfc, nfd]),
            "and a decomposed query is the same query as a precomposed one"
        );
    }

    #[test]
    fn the_regex_path_narrows_on_accents_and_calls_the_fold_zero_times() {
        let s = store();
        let (plain, nfc, nfd) = cafe_fixture(&s);

        // The counter is read after the fixture is built and the backfill is
        // settled, because indexing a clip is a legitimate `for_index` call and
        // this criterion is about the *query*.
        assert!(
            backfill_is_complete(&s.conn()).unwrap(),
            "the backfill still owes rows, so a search would index on its way in"
        );
        normalize::probe::reset();

        assert_eq!(
            sorted(found(&s, SearchMode::Regex, "caf.")),
            sorted(vec![plain, nfc.clone(), nfd.clone()]),
            "a pattern whose last character is a wildcard reaches every spelling"
        );
        assert_eq!(
            sorted(found(&s, SearchMode::Regex, "caf\u{e9}")),
            sorted(vec![nfc, nfd]),
            "and an accented pattern reaches the accented rows"
        );
        assert_eq!(
            normalize::probe::for_index_calls(),
            0,
            "the regex path folded the body"
        );

        // The control: the counter is wired, so the 0 above is a measurement.
        normalize::probe::reset();
        let _ = normalize::for_index("x");
        assert_eq!(normalize::probe::for_index_calls(), 1);
    }

    #[test]
    fn the_clip_path_folds_info_to_info_and_never_to_the_turkish_dotless_i() {
        // `DIBS-040` criterion 1, which this task inherits and which was
        // `[needs-a-test]` — *"Holds today by API choice … Nothing asserts it."*
        // This is the assertion, on the clip path, in every mode. The process
        // locale is not settable from a test, so what is asserted is the property
        // the capability rests on: the fold reads no locale, so `INFO` lowercases
        // to `info` on every machine and `\u{131}nfo` is a different string.
        let s = store();
        let lower = add(&s, "lower", "the info banner");
        let dotless = add(&s, "dotless", "the \u{131}nfo banner");

        for mode in [
            SearchMode::Exact,
            SearchMode::Fuzzy,
            SearchMode::Regex,
            SearchMode::Mixed,
        ] {
            assert_eq!(found(&s, mode, "INFO"), vec![lower.clone()], "{mode:?}");
        }
        // And the dotless row is reachable, which is the control: its absence
        // above is about the fold and not about the row being missing.
        assert_eq!(
            found(&s, SearchMode::Exact, "\u{131}nfo"),
            vec![dotless],
            "the dotless row is there to be found"
        );
    }

    #[test]
    fn a_malformed_pattern_reports_the_problem_instead_of_returning_nothing() {
        // `(` is the normal state of a half-typed pattern. Zero results would be
        // indistinguishable from an empty history, so this has to be an error
        // the surface can print.
        let s = store();
        add(&s, "one", "anything");

        let err = search(&s, SearchMode::Regex, "(", SortBy::FirstCopiedAt, 50).unwrap_err();

        assert!(matches!(err, SearchError::Pattern(_)));
        assert!(
            err.to_string().contains("regular expression"),
            "the message must say what is wrong: {err}"
        );
    }

    #[test]
    fn a_pattern_that_backtracks_catastrophically_elsewhere_returns_promptly() {
        // `(a+)+$` against a run of `a`s is the pattern that hangs a backtracking
        // engine. `regex` is a finite-automata engine with no backtracking, which
        // is why the panel needs no timeout — this test is what keeps the
        // dependency choice honest if someone swaps the engine.
        let s = store();
        add(&s, "one", &"a".repeat(50_000));

        let started = Instant::now();
        let hits = search(&s, SearchMode::Regex, "(a+)+$", SortBy::FirstCopiedAt, 50).unwrap();

        assert_eq!(hits.len(), 1);
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "took {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn a_pattern_too_large_to_compile_is_refused_rather_than_built() {
        // The other half of the bound: `regex` cannot be made to backtrack, but it
        // can be asked to build an enormous program. `REGEX_SIZE_LIMIT` turns
        // that into a message instead of a memory spike.
        let s = store();
        add(&s, "one", "anything");

        let err = search(
            &s,
            SearchMode::Regex,
            &format!("a{{{},{}}}", 1_000, 1_000_000),
            SortBy::FirstCopiedAt,
            50,
        )
        .unwrap_err();

        assert!(matches!(err, SearchError::Pattern(_)), "{err}");
    }

    // ── ordering, limits ─────────────────────────────────────────────────

    #[test]
    fn pinned_clips_come_first_and_then_the_configured_sort() {
        // The guarantee the surface is built on, checked on a *filtered* search
        // in every mode — the merge of index hits and scanned hits is exactly
        // where an ordering rule gets lost.
        let s = store();
        let old = add(&s, "old", "marmalade one");
        let new = {
            let clip = text_clip("new", "marmalade two", "2026-09-18T10:00:00Z");
            insert(&s, &clip).unwrap();
            clip.id
        };
        set_pinned(&s, &old, true).unwrap();

        for mode in [
            SearchMode::Exact,
            SearchMode::Fuzzy,
            SearchMode::Mixed,
            SearchMode::Regex,
        ] {
            assert_eq!(
                found(&s, mode, "marmalade"),
                vec![old.clone(), new.clone()],
                "{mode:?} lost the pinned-first rule"
            );
        }
    }

    #[test]
    fn the_sort_setting_orders_a_filtered_search() {
        let s = store();
        let first = add(&s, "first", "marmalade first");
        let second = {
            let clip = text_clip("second", "marmalade second", "2026-09-18T10:00:00Z");
            insert(&s, &clip).unwrap();
            clip.id
        };
        clips::bump_copy(&s, &first, "2026-09-19T10:00:00Z", None).unwrap();

        let ids = |sort| {
            search(&s, SearchMode::Exact, "marmalade", sort, 50)
                .unwrap()
                .into_iter()
                .map(|c| c.id)
                .collect::<Vec<_>>()
        };

        assert_eq!(ids(SortBy::FirstCopiedAt), vec![second.clone(), first.clone()]);
        // `bump_copy` moved `first` to the front of both the other two orders.
        assert_eq!(ids(SortBy::LastCopiedAt), vec![first.clone(), second.clone()]);
        assert_eq!(ids(SortBy::NumberOfCopies), vec![first, second]);
    }

    #[test]
    fn an_empty_query_lists_everything_pinned_above_unpinned() {
        let s = store();
        let a = add(&s, "a", "one");
        let b = {
            let clip = text_clip("b", "two", "2026-09-18T10:00:00Z");
            insert(&s, &clip).unwrap();
            clip.id
        };
        set_pinned(&s, &a, true).unwrap();

        assert_eq!(found(&s, SearchMode::Fuzzy, "   "), vec![a, b]);
    }

    #[test]
    fn the_limit_bounds_every_mode() {
        let s = store();
        for i in 0..10 {
            add(&s, &format!("h{i}"), &format!("marmalade {i}"));
        }

        for mode in [
            SearchMode::Exact,
            SearchMode::Fuzzy,
            SearchMode::Mixed,
            SearchMode::Regex,
        ] {
            let hits = search(&s, mode, "marmalade", SortBy::FirstCopiedAt, 3).unwrap();
            assert_eq!(hits.len(), 3, "{mode:?} ignored the limit");
        }
    }

    #[test]
    fn a_search_returns_flavors_like_the_command_always_has() {
        // `list_clips` has always returned flavours with every row; the surface
        // reads them to decide what a row can do. A search path that dropped
        // them would break paste-as-plain-text on searched rows only.
        let s = store();
        add(&s, "one", "marmalade");

        let hits = search(&s, SearchMode::Exact, "marmalade", SortBy::FirstCopiedAt, 50).unwrap();

        assert_eq!(hits[0].flavors.len(), 1);
    }

    // ── secrets ──────────────────────────────────────────────────────────

    #[test]
    fn a_hidden_clip_cannot_be_found_by_its_contents_in_any_mode() {
        // The single most important assertion in this module. Search moved from a
        // column `set_secret` rewrites to an index it does not — so unless the
        // index follows, marking a clip secret leaves its contents reachable by
        // typing them, which is a security regression dressed as a feature.
        let s = store();
        let id = add(&s, "tok", "ghp_averyrealsecrettoken");
        set_label(&s, &id, Some("prod deploy token")).unwrap();
        assert_eq!(found(&s, SearchMode::Exact, "averyrealsecrettoken"), vec![id.clone()]);

        set_secret(&s, &id, true).unwrap();

        for mode in [
            SearchMode::Exact,
            SearchMode::Fuzzy,
            SearchMode::Mixed,
            SearchMode::Regex,
        ] {
            assert!(
                found(&s, mode, "averyrealsecrettoken").is_empty(),
                "{mode:?} can still find a hidden clip's contents"
            );
        }
        // Findable by name, which is the whole reason the preview becomes the
        // name rather than going blank.
        assert_eq!(found(&s, SearchMode::Exact, "deploy"), vec![id]);
    }

    #[test]
    fn hiding_a_clip_removes_even_the_part_that_was_never_in_the_preview() {
        // The interesting half: the index holds 128 KiB, the preview holds 4, so
        // hiding a long clip has to scrub text that was never in the column
        // `set_secret` rewrites.
        let s = store();
        let id = add(&s, "tok", &document("averyrealsecrettoken", 5 * 1024));

        set_secret(&s, &id, true).unwrap();

        assert!(found(&s, SearchMode::Exact, "averyrealsecrettoken").is_empty());
        assert!(found(&s, SearchMode::Exact, "filler words").is_empty());
    }

    #[test]
    fn revealing_a_clip_makes_its_full_contents_findable_again() {
        // Symmetry, and the deep half again: revealing restores from the flavour,
        // so a word past the preview cap has to come back too.
        let s = store();
        let id = add(&s, "tok", &document("averyrealsecrettoken", 5 * 1024));
        set_secret(&s, &id, true).unwrap();

        set_secret(&s, &id, false).unwrap();

        assert_eq!(
            found(&s, SearchMode::Exact, "averyrealsecrettoken"),
            vec![id]
        );
    }

    #[test]
    fn the_backfill_does_not_put_a_hidden_clips_contents_back_in_the_index() {
        // The trap this design creates: the backfill re-derives a body from the
        // flavour, and the flavour of a secret still holds the secret. A hidden
        // clip that became searchable again weeks later — once the backfill
        // reached its rowid — would be the worst kind of leak, because nobody
        // would connect it to hiding.
        let s = store();
        let id = add(&s, "tok", "ghp_averyrealsecrettoken");
        set_label(&s, &id, Some("prod deploy token")).unwrap();
        set_secret(&s, &id, true).unwrap();

        reopen_backfill(&s);
        drain_backfill(&s);

        assert!(found(&s, SearchMode::Exact, "averyrealsecrettoken").is_empty());
        assert_eq!(found(&s, SearchMode::Exact, "deploy"), vec![id]);
    }

    // ── the index follows the table ──────────────────────────────────────

    #[test]
    fn a_deleted_clip_is_unfindable_and_its_index_entry_leaves_with_its_row() {
        // A trigger rather than a call in `delete_ids`, because eviction deletes
        // in bulk from three different budgets and an orphaned index entry is a
        // row that can be found and cannot be opened.
        //
        // DIBS-M55 split this in two. A delete holds the row for the user's window,
        // so its index entry stays — a restore must be findable again without a
        // reindex — and every read of the list has to refuse it instead (each one is
        // held to that by `every_read_of_the_list_refuses_a_held_clip_and_a_held_pin`).
        // The trigger is still what removes the entry, when the window's purge
        // erases the row.
        let s = store();
        let id = add(&s, "one", "marmalade");

        clips::delete(&s, &id).unwrap();

        for mode in [SearchMode::Exact, SearchMode::Fuzzy, SearchMode::Regex, SearchMode::Mixed] {
            assert!(found(&s, mode, "marmalade").is_empty(), "{mode:?} found a deleted clip");
        }
        assert!(found(&s, SearchMode::Exact, "").is_empty(), "the unfiltered list has it");

        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(8 * 86_400);
        crate::store::trash::purge_trash_at(&s, 7, later).unwrap();
        let left: i64 = s
            .conn()
            .query_row("SELECT count(*) FROM clip_search", [], |r| r.get(0))
            .unwrap();
        assert_eq!(left, 0);
    }

    #[test]
    fn every_read_of_the_list_refuses_a_held_clip_and_a_held_pin() {
        // DIBS-M55 across the reads s-forever added: each is a statement of its own, or a walk
        // over one, and one that forgets `deleted_at IS NULL` puts a deleted clip back on
        // screen or in a search — and a deleted PIN, which keeps `pinned = 1`, at the top of
        // both. Each read is called directly, so a search that happened to take another path
        // cannot pass for it; the live clip and the live pin are the controls that prove each
        // read ran and matched.
        let s = store();
        let held = add(&s, "held", "marmalade, deleted");
        let held_pin = add(&s, "heldpin", "marmalade, a deleted pin");
        clips::set_pinned(&s, &held_pin, true).unwrap();
        let live = add(&s, "live", "marmalade, kept");
        let live_pin = add(&s, "livepin", "marmalade, a kept pin");
        clips::set_pinned(&s, &live_pin, true).unwrap();
        clips::delete(&s, &held).unwrap();
        clips::delete(&s, &held_pin).unwrap();
        let both = sorted(vec![live.clone(), live_pin.clone()]);
        let ids = |hits: Hits| sorted(hits.into_clips().into_iter().map(|c| c.id).collect());
        let conn = s.conn();
        let q = "marmalade";
        let sort = SortBy::FirstCopiedAt;

        let mut h = Hits::default();
        assert_eq!(newest_indexed_hits(&conn, q, 50, &mut h).unwrap(), Walk::Complete);
        assert_eq!(ids(h), both, "the newest-first walk, pins it passes included");

        let mut h = Hits::default();
        pinned_indexed_hits(&conn, q, sort, 50, &mut h).unwrap();
        assert_eq!(ids(h), vec![live_pin.clone()], "the pinned read");

        let mut h = Hits::default();
        sorted_indexed_hits(&conn, q, sort, 50, &mut h, None).unwrap();
        assert_eq!(ids(h), both, "the sorted statement");

        let mut h = Hits::default();
        assert!(ordered_indexed_hits(&conn, q, SortBy::LastCopiedAt, 50, &mut h, None).unwrap());
        assert_eq!(ids(h), both, "the ordered read");

        let mut h = Hits::default();
        scan_hits(&conn, &Matcher::substring(q), sort, 50, &mut h).unwrap();
        assert_eq!(ids(h), both, "the scan");

        let listed = list_all(&conn, sort, 50).unwrap();
        assert_eq!(sorted(listed.into_iter().map(|c| c.id).collect()), both, "the list");
    }

    #[test]
    fn a_cleared_history_waiting_in_the_window_is_not_walked_by_the_first_page() {
        // A Clear holds every clip in the delete window for a week (DIBS-M55), and every read of
        // the list filters the window out — but a read off an index that holds the window
        // still steps over every held entry to reach the live ones, row lookup and all. At
        // 100,000 clips, measured (debug), the panel's first page went from 1.2 ms to 32 ms,
        // and a fuzzy search from 1.4 to 34 ms, for the week after a Clear, growing with the
        // history. So the order indexes hold live rows only (migration 9), and the page is the
        // walk. Counted in the statement's own virtual-machine steps, which are SQLite's and
        // not the laptop's.
        let s = store();
        for i in 0..2_000 {
            insert(&s, &text_clip(&format!("old{i}"), &format!("clip {i}"), "2026-09-17T10:00:00Z")).unwrap();
        }
        clips::clear(&s, true).unwrap();
        for i in 0..5 {
            insert(&s, &text_clip(&format!("new{i}"), &format!("new clip {i}"), "2026-09-18T10:00:00Z")).unwrap();
        }
        let conn = s.conn();
        for sort in [SortBy::FirstCopiedAt, SortBy::LastCopiedAt, SortBy::NumberOfCopies] {
            let mut stmt = conn.prepare(&list_all_sql(sort)).unwrap();
            let rows = stmt.query_map([200i64], |_| Ok(())).unwrap().count();
            assert_eq!(rows, 5, "{sort:?}: the premise — five live clips behind 2,000 held");
            let steps = stmt.get_status(rusqlite::StatementStatus::VmStep);
            assert!(steps < 1_000, "{sort:?}: the first page stepped {steps} times past the window");

            // And the scan, which fuzzy and regex search read in the same order.
            let mut stmt = conn.prepare(&scan_hits_sql(sort)).unwrap();
            let rows = stmt.query_map([0i64], |_| Ok(())).unwrap().count();
            assert_eq!(rows, 5);
            let steps = stmt.get_status(rusqlite::StatementStatus::VmStep);
            assert!(steps < 1_000, "{sort:?}: the scan stepped {steps} times past the window");
        }
    }

    #[test]
    fn the_unindexed_fallback_refuses_a_deleted_clip_as_well() {
        // The fourth statement, reached only while a backfill is incomplete, so the
        // search above cannot get to it once the index is fresh. The live clip is the
        // control: it proves the fallback runs and matches.
        let s = store();
        let held = add(&s, "one", "marmalade");
        let live = add(&s, "two", "marmalade jar");
        clips::delete(&s, &held).unwrap();
        reopen_backfill(&s);

        let mut hits = Hits::default();
        unindexed_hits(&s.conn(), "marmalade", SortBy::FirstCopiedAt, 50, &mut hits).unwrap();

        let ids: Vec<String> = hits.into_clips().into_iter().map(|c| c.id).collect();
        assert_eq!(ids, vec![live]);
    }

    // ── the backfill ─────────────────────────────────────────────────────

    /// Put the store back in the state an upgrading user's database is in: rows
    /// present, index empty, cursor at the top. This is the only way to test the
    /// migration path, since `insert` indexes as it writes.
    fn reopen_backfill(s: &Store) {
        let conn = s.conn();
        conn.execute("DELETE FROM clip_search", []).unwrap();
        conn.execute(
            "UPDATE clip_search_backfill
                SET next_rowid = (SELECT COALESCE(MAX(rowid), 0) + 1 FROM clips), done = 0
              WHERE id = 1",
            [],
        )
        .unwrap();
    }

    fn drain_backfill(s: &Store) -> usize {
        let budget = BackfillBudget {
            max_rows: 8,
            max_bytes: 1 << 20,
            time: Duration::from_secs(5),
        };
        let mut steps = 0;
        loop {
            steps += 1;
            assert!(steps < 1000, "the backfill never finished");
            if backfill_step(s, &budget).unwrap().done {
                return steps;
            }
        }
    }

    #[test]
    fn the_backfill_indexes_a_database_written_before_the_index_existed() {
        let s = store();
        // Needles that are not prefixes of one another: `marmalade1` is a substring
        // of `marmalade10`, and a fixture that matched eleven clips would be testing
        // the assertion rather than the backfill.
        let needle = |i: usize| format!("marmalade-{i:02}-end");
        let ids: Vec<String> = (0..25)
            .map(|i| add(&s, &format!("h{i}"), &document(&needle(i), 5 * 1024)))
            .collect();
        reopen_backfill(&s);
        // As migration 9 costs a history the backfill has not reached: no index entry yet, so
        // each is charged the body the backfill will write.
        let cost_sql = crate::store::cost::COST_SQL;
        s.conn().execute(&format!("UPDATE clips SET cost = {cost_sql}"), []).unwrap();
        let unindexed: i64 = s.conn().query_row("SELECT SUM(cost) FROM clips", [], |r| r.get(0)).unwrap();

        drain_backfill(&s);

        for (i, id) in ids.iter().enumerate() {
            assert_eq!(
                found(&s, SearchMode::Exact, &needle(i)),
                vec![id.clone()],
                "clip {i} was never indexed"
            );
        }
        // And each clip the backfill indexed is charged for its index entry (`store::cost`).
        let conn = s.conn();
        let stale: i64 = conn
            .query_row(&format!("SELECT COUNT(*) FROM clips WHERE cost <> ({cost_sql})"), [], |r| r.get(0))
            .unwrap();
        assert_eq!(stale, 0, "the backfill indexed clips and left their costs without it");
        let (total, census): (i64, i64) = conn
            .query_row("SELECT (SELECT SUM(cost) FROM clips), live_cost FROM clip_census", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert_eq!(total, census);
        // Charged before it was indexed what the backfill would write (`cost::COST_SQL`), so for
        // ASCII text the total the budget sees did not move when it did.
        assert_eq!(total, unindexed, "the backfill moved the total the budget sees");
    }

    /// Whether this clip's text is in the index yet — the difference between a test
    /// that exercises the mid-backfill fallback and one that only thinks it does.
    fn is_indexed(s: &Store, id: &str) -> bool {
        let n: i64 = s
            .conn()
            .query_row(
                "SELECT count(*) FROM clip_search
                  WHERE rowid = (SELECT rowid FROM clips WHERE id = ?1)",
                [id],
                |r| r.get(0),
            )
            .unwrap();
        n > 0
    }

    /// 200 clips with the backfill reset, so a single search — whose ride-along
    /// nudge indexes at most `BACKFILL_NUDGE.max_rows` (64) of them, newest first —
    /// leaves the oldest provably un-indexed.
    fn partially_indexed_store() -> (Store, Vec<String>) {
        let s = store();
        let mut ids = Vec::new();
        // The oldest carries a needle of its own, so a query can name a row the
        // index cannot possibly have reached.
        ids.push(add(&s, "h0", "clip zero marmalade-oldest-end"));
        for i in 1..200 {
            ids.push(add(&s, &format!("h{i}"), &format!("clip {i} marmalade")));
        }
        reopen_backfill(&s);
        (s, ids)
    }

    #[test]
    fn a_clip_the_backfill_has_not_reached_is_still_findable_by_its_preview() {
        // The promise that makes an incremental backfill safe: while it runs, a row
        // it has not touched behaves exactly as it did before this change. Anything
        // less would mean shipping a search that got *worse* for a while, which is
        // the failure mode users report as data loss.
        let (s, ids) = partially_indexed_store();
        let oldest = ids[0].clone();

        let hits = found(&s, SearchMode::Exact, "marmalade-oldest-end");

        assert!(
            !is_indexed(&s, &oldest),
            "the nudge reached the oldest clip, so this test proves nothing"
        );
        assert_eq!(hits, vec![oldest]);
    }

    #[test]
    fn a_search_during_the_backfill_returns_each_clip_exactly_once() {
        // Two sources answer while the backfill runs — the index and the `LIKE`
        // fallback over what it has not reached — and a clip that appeared in both
        // would render twice. Duplicated rows read as duplicated *history*, which is
        // a bug report about capture rather than about search.
        let (s, ids) = partially_indexed_store();

        let hits = search(&s, SearchMode::Exact, "marmalade", SortBy::FirstCopiedAt, 500).unwrap();

        let indexed = ids.iter().filter(|id| is_indexed(&s, id)).count();
        assert!(
            indexed > 0 && indexed < ids.len(),
            "the test needs a half-built index, got {indexed} of {}",
            ids.len()
        );
        assert_eq!(hits.len(), ids.len(), "a clip was returned twice or lost");
        // And the merge is still ordered: newest first, whichever source found it.
        assert_eq!(hits.first().unwrap().id, *ids.last().unwrap());
        assert_eq!(hits.last().unwrap().id, ids[0]);
    }

    #[test]
    fn a_backfill_step_honours_its_row_budget_and_resumes_where_it_stopped() {
        // A step that ignored its budget would be the multi-second launch stall
        // this design exists to avoid; one that forgot its cursor would restart
        // from the top forever.
        let s = store();
        for i in 0..10 {
            add(&s, &format!("h{i}"), &format!("marmalade {i}"));
        }
        reopen_backfill(&s);

        let budget = BackfillBudget {
            max_rows: 4,
            max_bytes: 1 << 20,
            time: Duration::from_secs(5),
        };
        let first = backfill_step(&s, &budget).unwrap();
        assert_eq!(first.indexed, 4);
        assert!(!first.done);

        let second = backfill_step(&s, &budget).unwrap();
        assert_eq!(second.indexed, 4);
        let third = backfill_step(&s, &budget).unwrap();
        assert_eq!(third.indexed, 2);
        assert!(third.done, "10 rows in batches of 4 should finish on the third");

        // And a step after that is free, which is what makes it safe to call on
        // every keystroke forever.
        assert_eq!(
            backfill_step(&s, &budget).unwrap(),
            BackfillProgress { indexed: 0, done: true }
        );
    }

    #[test]
    fn a_fresh_database_has_nothing_to_backfill() {
        // Migration 5 on a new install must not leave a cursor that makes every
        // search run the fallback query for the rest of time.
        let s = store();
        let conn = s.conn();
        assert!(backfill_is_complete(&conn).unwrap());
    }

    #[test]
    fn searching_drives_the_backfill_when_nothing_else_does() {
        // The safety net. If no startup task ever calls `backfill_step`, the index
        // still converges by being used — because an index that only fills when
        // someone remembers to fill it is an index that is empty on the machines
        // that matter.
        let s = store();
        add(&s, "one", &document("marmalade", 5 * 1024));
        reopen_backfill(&s);

        for _ in 0..50 {
            found(&s, SearchMode::Fuzzy, "unrelated");
            if backfill_is_complete(&s.conn()).unwrap() {
                break;
            }
        }

        assert!(backfill_is_complete(&s.conn()).unwrap());
    }

    // ── the setting ──────────────────────────────────────────────────────

    #[test]
    fn the_modes_this_file_parses_are_exactly_the_modes_the_schema_offers() {
        // `clipboard.searchMode` used to be declared and never read: the user
        // could pick a mode and nothing happened. This is what stops the two
        // sides drifting apart again — a mode the settings UI offers and this
        // file cannot parse would silently fall back to fuzzy.
        let def = crate::settings::SCHEMA
            .iter()
            .find(|d| d.key == "clipboard.searchMode")
            .expect("clipboard.searchMode is missing from the schema");
        let crate::settings::SettingKind::Enum(values) = def.kind else {
            panic!("clipboard.searchMode is no longer an enum: {:?}", def.kind);
        };

        let parsed: Vec<&str> = MODES.iter().map(|(name, _)| *name).collect();
        assert_eq!(values, parsed.as_slice());
        for value in values {
            assert!(
                SearchMode::parse(value).is_ok(),
                "the schema offers {value:?} and this file cannot parse it"
            );
        }
    }

    #[test]
    fn a_mode_this_build_does_not_know_is_refused_by_name_and_told_what_would_work() {
        // The premise of this test used to be the opposite: the mode was read off the
        // settings store here and an unknown value fell back to `fuzzy`, on the grounds
        // that a hand-edited settings file should not blank the panel. The mode is an
        // argument of `list_clips` now, so an unparseable value is no longer a
        // *user's* typo in a file — it is a caller naming a mode this build does not
        // have, and answering it in `fuzzy` would hand back a page of results from a
        // mode nobody asked for.
        //
        // Asserted as a relationship rather than against a fixed sentence: the message
        // has to name the value and *every* mode in `MODES`, so adding a fifth mode
        // cannot leave the advice two-thirds true.
        let err = SearchMode::parse("fuzy").unwrap_err();

        assert!(err.contains("fuzy"), "the message does not name the value: {err}");
        for (name, _) in MODES {
            assert!(
                err.contains(name),
                "the message does not offer {name:?}, which is a mode that works: {err}"
            );
        }
    }

    #[test]
    fn the_sorts_this_file_parses_are_exactly_the_sorts_the_schema_offers() {
        // A required request field must accept exactly what Settings can choose, or the control
        // either fails by name or silently asks for a different order.
        let def = crate::settings::SCHEMA
            .iter()
            .find(|d| d.key == "clipboard.sortBy")
            .expect("clipboard.sortBy is missing from the schema");
        let crate::settings::SettingKind::Enum(values) = def.kind else {
            panic!("clipboard.sortBy is no longer an enum: {:?}", def.kind);
        };
        let parsed: Vec<&str> = super::SORT_WIRE_VALUES.iter().map(|(name, _)| *name).collect();
        assert_eq!(values, parsed.as_slice());
        for value in values {
            assert!(SortBy::parse(value).is_ok(), "the schema offers {value:?} and this file cannot parse it");
        }
        let err = SortBy::parse("copies").unwrap_err();
        assert!(err.contains("copies"));
        for (name, _) in super::SORT_WIRE_VALUES {
            assert!(err.contains(name), "the refusal omits {name}: {err}");
        }
    }

    #[test]
    fn an_absent_sort_setting_falls_back_to_the_shipped_default() {
        // The setting still decides the panel's initial request; an absent value must match the
        // schema before that request carries the order explicitly.
        let dir = tempfile::tempdir().unwrap();
        let settings = Settings::load(dir.path());

        assert_eq!(SortBy::from_settings(&settings), SortBy::FirstCopiedAt);
    }
    // ── the query goes through the same fold the body did ─────────────────
    //
    // The regression these pin: `index()` writes `for_index(body)` and the query was
    // handed to `fts_phrase` raw, so the width fold applied on the write side only. A
    // full-width or halfwidth-katakana query stopped finding its own clip — and it HAD
    // found it before this module existed, because the bare trigram index then held
    // the raw body. Found by an adversarial verifier measuring the change rather than
    // reading it. No criterion covers a full-width QUERY: criterion 4's three queries
    // are `cafe`, `marmalade` and `테스트`, all ASCII or Hangul, and Hangul is the one
    // non-ASCII class `for_index` deliberately passes through untouched.

    const WIDE_MARMALADE: &str = "\u{ff4d}\u{ff41}\u{ff52}\u{ff4d}\u{ff41}\u{ff4c}\u{ff41}\u{ff44}\u{ff45}";

    #[test]
    fn a_full_width_query_finds_the_clip_it_is_the_full_width_spelling_of() {
        let s = store();
        let id = add(&s, "wide", &format!("{WIDE_MARMALADE} jar"));

        // The control first: the ASCII spelling must reach it, which is what the
        // write-side fold is for. If this fails the fixture is wrong, not the query.
        assert_eq!(
            found(&s, SearchMode::Exact, "marmalade"),
            vec![id.clone()],
            "the write-side fold: an ASCII query reaches a full-width body"
        );

        // And the half this repairs. Before it, zero rows.
        assert_eq!(
            found(&s, SearchMode::Exact, WIDE_MARMALADE),
            vec![id],
            "a full-width query must reach the body it is the full-width spelling of"
        );
    }

    #[test]
    fn a_halfwidth_katakana_query_finds_its_own_clip() {
        let s = store();
        let id = add(&s, "kana", "\u{ff83}\u{ff7d}\u{ff84} notes");

        assert_eq!(
            found(&s, SearchMode::Exact, "\u{30c6}\u{30b9}\u{30c8}"),
            vec![id.clone()],
            "the control: the width-neutral spelling reaches it"
        );
        assert_eq!(
            found(&s, SearchMode::Exact, "\u{ff83}\u{ff7d}\u{ff84}"),
            vec![id],
            "and so must the halfwidth spelling the user typed"
        );
    }

    #[test]
    fn the_modes_agree_about_a_full_width_query() {
        // Criterion 4's property — no path disagrees with another about membership —
        // over the input class criterion 4 does not test. Before this, `exact`
        // answered 0 and `fuzzy` answered 1, which is the disagreement `DIBS-M54` is
        // named after.
        let s = store();
        let id = add(&s, "wide", &format!("{WIDE_MARMALADE} jar"));

        for mode in [SearchMode::Exact, SearchMode::Fuzzy, SearchMode::Mixed] {
            assert_eq!(
                found(&s, mode, WIDE_MARMALADE),
                vec![id.clone()],
                "{mode:?} must find the clip a full-width query spells"
            );
        }
    }

    #[test]
    fn an_accented_query_still_narrows_after_the_fold() {
        // The narrowing matcher is built from the FOLDED needle, because the rows it
        // narrows carry folded text in their `body` column. Built from the raw needle
        // it would reject every row the index chose — a narrowing that empties the
        // result instead of narrowing it. `D14`'s P1, both halves:
        let s = store();
        let nfc = add(&s, "nfc", "caf\u{e9} order");
        let plain = add(&s, "plain", "cafe order");

        let mut both = found(&s, SearchMode::Exact, "cafe");
        both.sort();
        let mut want = vec![nfc.clone(), plain];
        want.sort();
        assert_eq!(both, want, "an ASCII query finds both spellings");

        assert_eq!(
            found(&s, SearchMode::Exact, "caf\u{e9}"),
            vec![nfc],
            "an accented query finds exactly that spelling"
        );
    }

    // ── depth: the order comes from an index, not a sort (DIBS-084) ───────
    //
    // Filed at the end of the module rather than beside the ordering tests above,
    // because those are cited by `path:line` from the spec repository and a test
    // inserted mid-module moves every citation below it.

    const SORT_VALUES: [SortBy; 3] = [SortBy::FirstCopiedAt, SortBy::LastCopiedAt, SortBy::NumberOfCopies];

    /// `EXPLAIN QUERY PLAN` over one of this module's own statements, one step per
    /// element — the planner's own words, so the assertion is a claim about SQLite
    /// and not about how fast this laptop is today.
    ///
    /// Real values are bound rather than NULLs on purpose: SQLite re-plans a
    /// statement after a bind when the bound value could change which partial index
    /// applies, which is exactly how `scan_hits`'s `pinned = 1` execution used to
    /// pick `idx_clips_pinned` and then sort. A plan read with NULLs bound would
    /// not have shown it.
    fn plan(conn: &Connection, sql: &str, params: impl rusqlite::Params) -> Vec<String> {
        let mut stmt = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
        let steps = stmt
            .query_map(params, |r| r.get::<_, String>(3))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        steps
    }

    fn sorts_into_a_temp_b_tree(steps: &[String]) -> bool {
        steps.iter().any(|step| step.contains("TEMP B-TREE"))
    }

    /// Whether a list read sorts more than the run of ties at its page's edge.
    ///
    /// A time sort's index stops at the time, so SQLite sorts each run of clips copied
    /// in the same second as it reaches it — `LAST TERM OF ORDER BY`, measured lazy and
    /// a burst of copies long (migration 8). That is allowed. A whole-statement sorter
    /// is not, and under `numberOfCopies` no sorter is: there the run of ties is the
    /// history, which is why that index carries the id.
    fn sorts_more_than_a_run_of_ties(sort: SortBy, steps: &[String]) -> bool {
        match sort {
            SortBy::NumberOfCopies => sorts_into_a_temp_b_tree(steps),
            _ => steps.iter().any(|step| step == "USE TEMP B-TREE FOR ORDER BY"),
        }
    }

    #[test]
    fn the_empty_query_list_is_ordered_by_an_index_and_not_by_a_sorter() {
        // DIBS-084 criteria 1 and 2, and the measured reason `clipboard.historySize`
        // could not default to unlimited. `examples/depth_probe.rs` read this plan
        // as `SCAN c` + `USE TEMP B-TREE FOR ORDER BY` at every size: every panel
        // open sorted the WHOLE history so that one page of it could be drawn —
        // 25 ms at 100,000 clips (debug) and linear past that, so the cost of
        // opening the panel was set by how long the user had been copying.
        //
        // Served by an index in the order it is drawn, the cost is the page.
        let s = store();
        add(&s, "a", "one");
        let conn = s.conn();

        for sort in SORT_VALUES {
            let steps = plan(&conn, &list_all_sql(sort), [50i64]);
            assert!(
                !sorts_more_than_a_run_of_ties(sort, &steps),
                "{sort:?}: every panel open sorts the whole history: {steps:?}"
            );
            // The control: a plan that read no index at all also has no temp
            // b-tree if SQLite decided the table was small enough to scan
            // unsorted, which it never would for an ORDER BY — but say so.
            assert!(
                steps.iter().any(|step| step.contains("USING INDEX")),
                "{sort:?}: the list is not read through an index: {steps:?}"
            );
        }
    }

    #[test]
    fn the_scan_and_the_backfill_fallback_walk_the_history_in_the_order_it_is_drawn() {
        // A scan's budget is only a bound if rows arrive lazily, newest first. Two
        // statements did not: `scan_hits`'s `pinned = 1` execution chose the partial
        // `idx_clips_pinned` and then sorted the pins (DIBS-084, "which its comment
        // does not admit"), and `unindexed_hits` — which every exact search runs
        // until the backfill finishes — was `SCAN c` plus a temp b-tree, so a
        // search during a backfill sorted the entire history first.
        let s = store();
        add(&s, "a", "one");
        let conn = s.conn();

        for sort in SORT_VALUES {
            for pinned in [1i64, 0] {
                let steps = plan(&conn, &scan_hits_sql(sort), [pinned]);
                assert!(
                    !sorts_more_than_a_run_of_ties(sort, &steps),
                    "{sort:?}, pinned = {pinned}: the scan sorts before it can stop: {steps:?}"
                );
            }
            let steps = plan(&conn, &unindexed_hits_sql(sort), params![50i64, "%one%"]);
            assert!(
                !sorts_more_than_a_run_of_ties(sort, &steps),
                "{sort:?}: the backfill fallback sorts the whole history: {steps:?}"
            );
        }
    }

    #[test]
    fn an_indexed_search_reads_the_newest_matches_off_the_index_instead_of_sorting_them_all() {
        // DIBS-084 criterion 3, and the one an index cannot fix: `clip_search` drives
        // the join, so a sorted statement can only order the matches after every one
        // has arrived. Measured at 100,000 clips (debug), the 3-character query was
        // 35 ms and linear in the match count — the slowest shape in the harness once
        // migration 8 had fixed the panel-open list.
        //
        // For the default order the index already hands matches back in display
        // order — a rowid is assigned when a clip is first copied — so the walk reads
        // them newest first and stops. The check that the coincidence held is an
        // index range too.
        let s = store();
        add(&s, "a", "marmalade");
        let conn = s.conn();

        let steps = plan(&conn, &newest_indexed_sql(), [fts_phrase("marmalade")]);
        assert!(!sorts_into_a_temp_b_tree(&steps), "the walk sorts: {steps:?}");
        assert!(
            steps.first().is_some_and(|step| step.contains("clip_search VIRTUAL TABLE")),
            "the index must drive the walk, or it is a scan of the history: {steps:?}"
        );

        let steps = plan(
            &conn,
            NEWEST_HORIZON_SQL,
            params!["2026-09-17T10:00:00Z", 1i64, "0192f8c1-0000-7000-8000-000000000001"],
        );
        assert!(!sorts_into_a_temp_b_tree(&steps), "the horizon check sorts: {steps:?}");
        assert!(
            steps.iter().any(|step| step.contains("COVERING INDEX idx_clips_pinned_first_copied")),
            "the horizon check must be an index range, not a read of the table: {steps:?}"
        );
        // The tie half reads the table, but only for clips copied in one second, and
        // only if it is an equality on the same index. A `SCAN clips` here would be a
        // read of the whole history on every keystroke the walk settles.
        assert!(
            steps
                .iter()
                .any(|step| step.contains("idx_clips_pinned_first_copied (pinned=? AND first_copied_at=?")),
            "the tie check must be an index equality, not a scan: {steps:?}"
        );
        assert!(
            !steps.iter().any(|step| step.starts_with("SCAN clips")),
            "the horizon check scans the history: {steps:?}"
        );
    }

    /// `n` clips that all contain `marmalade`, inserted oldest first with one
    /// second between them, so rowid order and copy order agree — the shape every
    /// capture produces.
    fn marmalade_history(s: &Store, n: usize) -> Vec<String> {
        (0..n)
            .map(|i| {
                let clip = text_clip(
                    &format!("m{i}"),
                    &format!("marmalade jar {i}"),
                    &format!("2026-09-17T10:{:02}:{:02}Z", i / 60, i % 60),
                );
                insert(s, &clip).unwrap();
                clip.id
            })
            .collect()
    }

    #[test]
    fn a_pinned_clip_older_than_the_limit_horizon_is_still_returned() {
        // DIBS-084 criterion 5, and the reason the walk is only half of the index
        // path: it stops after `limit` unpinned matches, so a pin copied before all
        // of them is never reached by it. Pins are therefore read separately, in
        // display order — a pinned clip the user asked to keep must not vanish from
        // a search because they kept copying things that match it.
        let s = store();
        let pinned = text_clip("old", "marmalade, the first jar", "2026-09-01T10:00:00Z");
        insert(&s, &pinned).unwrap();
        set_pinned(&s, &pinned.id, true).unwrap();
        let history = marmalade_history(&s, 30);

        let ids = search(&s, SearchMode::Exact, "marmalade", SortBy::FirstCopiedAt, 10)
            .unwrap()
            .into_iter()
            .map(|c| c.id)
            .collect::<Vec<_>>();

        assert_eq!(ids.len(), 10);
        assert_eq!(ids[0], pinned.id, "the pin is first, however old it is");
        let newest_nine: Vec<String> = history.iter().rev().take(9).cloned().collect();
        assert_eq!(ids[1..], newest_nine[..], "then the nine newest matches, newest first");
    }

    #[test]
    fn a_history_whose_copy_times_disagree_with_insertion_order_is_still_searched_newest_first() {
        // The walk's premise — rowid order is `first_copied_at` order — holds for
        // everything the capture path writes, and fails for anything that inserts a
        // clip with an older time than one already stored: a clock that was wrong,
        // and sync, whose merge keeps the EARLIEST `first_copied_at` across Macs
        // (`sync/merge.rs`). A walk that trusted it would return the newest-INSERTED
        // matches under a newest-COPIED heading and nothing on screen would say so.
        //
        // Here the history was inserted backwards: rowid order is the reverse of
        // copy order, so the five highest rowids are the five OLDEST copies.
        let s = store();
        let ids: Vec<String> = (0..20)
            .map(|i| {
                let clip = text_clip(
                    &format!("b{i}"),
                    &format!("marmalade jar {i}"),
                    &format!("2026-09-17T10:00:{:02}Z", 59 - i),
                );
                insert(&s, &clip).unwrap();
                clip.id
            })
            .collect();

        let got = search(&s, SearchMode::Exact, "marmalade", SortBy::FirstCopiedAt, 5)
            .unwrap()
            .into_iter()
            .map(|c| c.id)
            .collect::<Vec<_>>();

        // The five most recently copied are the five inserted FIRST.
        assert_eq!(got, ids[..5].to_vec());
    }

    #[test]
    fn a_match_far_down_a_long_history_is_still_returned_in_order() {
        // The other way the walk can be the wrong tool: a query that matches rarely.
        // Its `limit` matches are spread across most of the history, so proving the
        // coincidence would mean reading most of the history — and the sorted
        // statement, which only touches the matches, is cheap exactly then. A gap in
        // the rowids stands in for tens of thousands of non-matching clips.
        let s = store();
        let old = marmalade_history(&s, 3);
        {
            let conn = s.conn();
            conn.execute(
                "INSERT INTO clips (rowid, id, kind, hash, preview_text, first_copied_at, last_copied_at,
                                    copy_count, pinned, meta_json)
                 VALUES (?1, 'gap', 'text', 'gap', 'nothing', '2026-09-17T11:00:00Z',
                         '2026-09-17T11:00:00Z', 1, 0, '{}')",
                [NEWEST_SPAN_MIN_ROWS * 2],
            )
            .unwrap();
        }
        let new = {
            let clip = text_clip("new", "marmalade, the newest jar", "2026-09-17T12:00:00Z");
            insert(&s, &clip).unwrap();
            clip.id
        };

        let got = search(&s, SearchMode::Exact, "marmalade", SortBy::FirstCopiedAt, 3)
            .unwrap()
            .into_iter()
            .map(|c| c.id)
            .collect::<Vec<_>>();

        assert_eq!(got, vec![new, old[2].clone(), old[1].clone()]);
    }

    #[test]
    fn a_pin_far_down_a_long_history_is_found_by_a_query_too_sparse_to_stop_early() {
        // A query too sparse for the walk to prove its answer is handed to the
        // sorted statement, and the pin read is skipped then too, because that
        // statement ranks pins with everything else. Measured at 100,000 clips the
        // pin read was a third of a sparse phrase's cost with the harness's 602 pins,
        // and it grows with the pin count, which nothing bounds. This is the half that
        // has to stay true when it is skipped: a pin far below the newest clip is
        // still returned, first, however old it is.
        let s = store();
        let pin = text_clip("pin", "marmalade, kept on purpose", "2026-09-01T10:00:00Z");
        insert(&s, &pin).unwrap();
        set_pinned(&s, &pin.id, true).unwrap();
        let old = marmalade_history(&s, 3);
        {
            let conn = s.conn();
            conn.execute(
                "INSERT INTO clips (rowid, id, kind, hash, preview_text, first_copied_at, last_copied_at,
                                    copy_count, pinned, meta_json)
                 VALUES (?1, 'gap', 'text', 'gap', 'nothing', '2026-09-17T11:00:00Z',
                         '2026-09-17T11:00:00Z', 1, 0, '{}')",
                [NEWEST_SPAN_MIN_ROWS * 2],
            )
            .unwrap();
        }
        let new = text_clip("new", "marmalade, the newest jar", "2026-09-17T12:00:00Z");
        insert(&s, &new).unwrap();

        let got = search(&s, SearchMode::Exact, "marmalade", SortBy::FirstCopiedAt, 3)
            .unwrap()
            .into_iter()
            .map(|c| c.id)
            .collect::<Vec<_>>();

        assert_eq!(got, vec![pin.id, new.id, old[2].clone()]);
    }

    #[test]
    fn every_other_sort_still_returns_its_own_top_matches_when_there_are_more_than_the_limit() {
        // The walk is a fact about ONE order. Under `lastCopiedAt` and
        // `numberOfCopies` a clip copied long ago and copied again today belongs at the
        // top, and its rowid says nothing about that — so these two sorts must not be
        // answered from the front of the index. Bumping the two OLDEST matches is the
        // case a rowid shortcut would get wrong.
        let s = store();
        let history = marmalade_history(&s, 30);
        clips::bump_copy(&s, &history[0], "2026-09-18T10:00:00Z", None).unwrap();
        clips::bump_copy(&s, &history[1], "2026-09-18T11:00:00Z", None).unwrap();
        clips::bump_copy(&s, &history[1], "2026-09-18T12:00:00Z", None).unwrap();

        let top = |sort| {
            search(&s, SearchMode::Exact, "marmalade", sort, 2)
                .unwrap()
                .into_iter()
                .map(|c| c.id)
                .collect::<Vec<_>>()
        };

        assert_eq!(top(SortBy::LastCopiedAt), vec![history[1].clone(), history[0].clone()]);
        assert_eq!(top(SortBy::NumberOfCopies), vec![history[1].clone(), history[0].clone()]);
        // And the default order is unmoved by a re-copy: it is about the first copy.
        assert_eq!(top(SortBy::FirstCopiedAt), vec![history[29].clone(), history[28].clone()]);
    }

    #[test]
    fn the_newest_first_walk_agrees_with_a_full_sort_on_a_shuffled_history() {
        // The walk's other exit — the horizon finds a clip out of order and hands the
        // query to the sorted statement — is the one that runs when the history is
        // NOT in copy order, which is exactly when nobody will be looking closely. So
        // every path is checked against the dumbest possible oracle: sort every
        // match and take the top. Copy times are a fixed permutation of rowid order
        // with deliberate duplicates (the timestamps have one-second resolution, so
        // ties are real), interleaved with clips that do not match, and every limit
        // from "one" to "more than exist".
        //
        // Pins too, and tied among themselves: one match in seven is pinned, so the
        // pins are read beside the walk and stop at `limit` just as it does — which
        // is how a run of pins tied to the second lost its greatest ids at the edge of
        // the page and no test could see it (the verifier's finding, 2026-10-14). And
        // every mode and the empty query, under every sort: the same edge sits in
        // the scan and in the list.
        //
        // Twice: shuffled, and in copy order with the same repeats. Only the second
        // lets the walk settle, and only a settled walk reads the pins beside it —
        // so a shuffled history alone never reaches the pins' own edge.
        for in_order in [false, true] {
        let s = store();
        let mut every: Vec<(bool, String, String, bool)> = Vec::new(); // (pinned, at, id, matches)
        for i in 0..60usize {
            // A permutation of 0..53 with seven repeats, or clips copied in pairs, two
            // to a second, in order.
            let second = if in_order { i / 2 } else { (i * 37) % 53 };
            let at = format!("2026-09-17T10:00:{second:02}Z");
            let clip = text_clip(&format!("s{i}"), &format!("marmalade {i}"), &at);
            insert(&s, &clip).unwrap();
            // In copy order, whole pairs are pinned, so pins tie with pins.
            let pinned = if in_order { (i / 2) % 4 == 1 } else { i % 7 == 3 };
            if pinned {
                set_pinned(&s, &clip.id, true).unwrap();
            }
            let other = text_clip(&format!("x{i}"), "nothing to see", &at);
            insert(&s, &other).unwrap();
            every.push((pinned, at.clone(), clip.id, true));
            every.push((false, at, other.id, false));
        }
        // Copy counts and copy times all equal their first copy, so under
        // `numberOfCopies` every clip ties and the id alone decides — the hardest
        // edge there is.
        let oracle = |sort: SortBy, matching_only: bool| -> Vec<String> {
            let mut want: Vec<&(bool, String, String, bool)> =
                every.iter().filter(|(_, _, _, m)| *m || !matching_only).collect();
            want.sort_by(|a, b| {
                let key = |e: &(bool, String, String, bool)| match sort {
                    SortBy::NumberOfCopies => String::new(),
                    _ => e.1.clone(),
                };
                b.0.cmp(&a.0).then_with(|| key(b).cmp(&key(a))).then_with(|| b.2.cmp(&a.2))
            });
            want.into_iter().map(|e| e.2.clone()).collect()
        };

        for sort in SORT_VALUES {
            for (mode, query) in [
                (SearchMode::Exact, "marmalade"),
                (SearchMode::Mixed, "marmalade"),
                (SearchMode::Fuzzy, "marmalade"),
                (SearchMode::Regex, "marmalade"),
                (SearchMode::Exact, ""),
            ] {
                let want = oracle(sort, !query.is_empty());
                for limit in [1u32, 2, 5, 9, 17, 59, 60, 100, 130] {
                    let got = search(&s, mode, query, sort, limit)
                        .unwrap()
                        .into_iter()
                        .map(|c| c.id)
                        .collect::<Vec<_>>();
                    let expected: Vec<String> = want.iter().take(limit as usize).cloned().collect();
                    assert_eq!(got, expected, "in order {in_order}, {sort:?} {mode:?} {query:?} limit {limit}");
                }
            }
        }
        }
    }

    #[test]
    fn under_the_orders_the_index_cannot_give_an_exact_search_reads_in_order_and_sorts_only_what_that_cannot_finish() {
        // `lastCopiedAt` and `numberOfCopies` get nothing from the front of the index,
        // so the sorted statement joined and sorted every match: 661 ms for "the" at a
        // million clips (the verifier). The history is read in display order first,
        // bounded like the scan, and the sorted statement answers only when the bound
        // runs out before `limit` matches. Both are checked against a full sort, and the
        // counter says which one answered — both are exact, so no result can.
        //
        // Last-copied times and copy counts are shuffled against first-copied order and
        // tie; one clip in thirteen is pinned; one query matches every clip, so the
        // ordered read always fills its page; and one is accented, whose narrowing the
        // ordered read must apply as the sorted one does. Which read answers the others
        // depends on the bound (`ordered_read_rows`), and they are checked for the
        // answer alone.
        let s = store();
        // (pinned, last copied, copies, id, which of the three texts)
        let mut every: Vec<(bool, String, u32, String, usize)> = Vec::new();
        for i in 0..90usize {
            let kind = i % 3;
            let text = match kind {
                0 => format!("Crème marmalade jar {i}"),
                1 => format!("an empty jar {i}"),
                _ => format!("creme MARMALADE jar {i}"),
            };
            let first = format!("2026-09-17T09:{:02}:{:02}Z", i / 60, i % 60);
            let clip = text_clip(&format!("o{i}"), &text, &first);
            insert(&s, &clip).unwrap();
            let last = format!("2026-09-17T10:00:{:02}Z", (i * 37) % 41);
            let copies = ((i * 11) % 7) as u32 + 1;
            s.conn()
                .execute(
                    "UPDATE clips SET last_copied_at = ?1, copy_count = ?2 WHERE id = ?3",
                    params![last, copies, clip.id],
                )
                .unwrap();
            let pinned = i % 13 == 5;
            if pinned {
                set_pinned(&s, &clip.id, true).unwrap();
            }
            every.push((pinned, last, copies, clip.id, kind));
        }
        let oracle = |sort: SortBy, kinds: &[usize]| -> Vec<String> {
            let mut want: Vec<_> = every.iter().filter(|e| kinds.contains(&e.4)).collect();
            want.sort_by(|a, b| {
                let by = match sort {
                    SortBy::NumberOfCopies => b.2.cmp(&a.2),
                    _ => b.1.cmp(&a.1),
                };
                b.0.cmp(&a.0).then(by).then_with(|| b.3.cmp(&a.3))
            });
            want.into_iter().map(|e| e.3.clone()).collect()
        };
        // The pins come first, so a page they fill is answered before any filler.
        let pinned_matches =
            |kinds: &[usize]| every.iter().filter(|e| e.0 && kinds.contains(&e.4)).count();
        let check = |past_the_bound: bool, why: &str| {
            for sort in [SortBy::LastCopiedAt, SortBy::NumberOfCopies] {
                for (query, kinds) in
                    [("jar", &[0, 1, 2][..]), ("marmalade", &[0, 2][..]), ("crème", &[0][..]), ("creme", &[0, 2][..])]
                {
                    let want = oracle(sort, kinds);
                    for limit in [1u32, 2, 3, 7, 29, 30, 31, 59, 60, 61, 100] {
                        SORTED_READS.with(|c| c.set(0));
                        let got: Vec<String> =
                            search(&s, SearchMode::Exact, query, sort, limit).unwrap().into_iter().map(|c| c.id).collect();
                        let expected: Vec<String> = want.iter().take(limit as usize).cloned().collect();
                        assert_eq!(got, expected, "{why}: {sort:?} {query:?} limit {limit}");
                        let sorted = SORTED_READS.with(|c| c.get());
                        if past_the_bound {
                            let expected = usize::from(limit as usize > pinned_matches(kinds));
                            assert_eq!(sorted, expected, "{why}: {sort:?} {query:?} limit {limit}: which read answered");
                        } else if kinds.len() == 3 {
                            assert_eq!(sorted, 0, "{why}: {sort:?} {query:?} limit {limit}: a page of matches was sorted");
                        }
                    }
                }
            }
        };
        check(false, "inside the bound");

        // Above them in both orders, clips that match nothing and spend the scan's byte
        // budget (16 MiB at 128 KiB each) before a single match: the bound runs out,
        // and the sorted statement answers — the same answer.
        let filler = "z".repeat(SEARCH_TEXT_MAX_BYTES);
        for i in 0..(SCAN_MAX_BYTES / SEARCH_TEXT_MAX_BYTES + 2) {
            let clip = text_clip(&format!("big{i}"), &filler, "2026-09-16T00:00:00Z");
            insert(&s, &clip).unwrap();
            s.conn()
                .execute(
                    "UPDATE clips SET last_copied_at = '2026-09-18T00:00:00Z', copy_count = 99 WHERE id = ?1",
                    [&clip.id],
                )
                .unwrap();
        }
        check(true, "past the bound, the sorted statement");
    }

    #[test]
    fn the_ordered_read_reads_about_the_root_of_limit_times_the_history_and_never_past_the_scan() {
        // Long enough that a sorted read of what it has not found would cost about what
        // it already spent; see `ordered_read_rows`.
        assert_eq!(ordered_read_rows(200, 100_000), 4_472);
        assert_eq!(ordered_read_rows(200, 1_000_000), 14_142);
        assert_eq!(ordered_read_rows(5_000, 1_000_000), SCAN_MAX_ROWS);
        // A page bigger than the history reads all of it.
        assert_eq!(ordered_read_rows(200, 50), 200);
        assert_eq!(ordered_read_rows(30_000, 10), SCAN_MAX_ROWS);
    }

    #[test]
    fn only_the_default_order_without_an_accent_is_read_newest_first_off_the_index() {
        // DIBS-084 criterion 3 is about the statements a search EXECUTES, and the
        // plan test above can only explain a statement it is handed. This is the
        // other half: which statement the index path hands over. Both reads are
        // exact, so every result test passes whichever one runs; only this notices
        // the walk being unplugged and every keystroke going back to sorting every
        // match — 35 ms at 100,000 clips and growing with each one that matches.
        assert_eq!(index_read(SortBy::FirstCopiedAt, None), IndexRead::NewestFirst);

        // A rowid says nothing about when a clip was LAST copied or how often.
        assert_eq!(index_read(SortBy::LastCopiedAt, None), IndexRead::Sorted);
        assert_eq!(index_read(SortBy::NumberOfCopies, None), IndexRead::Sorted);

        // An accented query is narrowed after the index chose its rows, so the
        // front of the index cannot say when `limit` of them have survived.
        let narrow = Matcher::substring("café");
        assert_eq!(index_read(SortBy::FirstCopiedAt, Some(&narrow)), IndexRead::Sorted);

        // And the read it chooses is the one whose plan has no sorter in it.
        let s = store();
        add(&s, "a", "marmalade");
        let steps = plan(&s.conn(), &newest_indexed_sql(), [fts_phrase("marmalade")]);
        assert!(!sorts_into_a_temp_b_tree(&steps), "the newest-first read sorts: {steps:?}");
    }

    #[test]
    fn a_sorted_search_breaks_ties_at_the_edge_of_the_page_the_way_the_list_does() {
        // The sorted statement ordered by the pin and the sort column and LIMITed,
        // and the id tiebreak ran in Rust afterwards — after SQLite had already
        // chosen which of the tied rows made the page. Rust cannot restore a clip
        // that was never fetched. Under `numberOfCopies` nearly every clip ties at a
        // count of 1, so a search showed an arbitrary few of them (in practice the
        // OLDEST, the order FTS5 hands rows to the sorter) where the order promises
        // the newest. The statement already sorts, so the third key costs nothing.
        let s = store();
        let history = marmalade_history(&s, 10);

        let got = search(&s, SearchMode::Exact, "marmalade", SortBy::NumberOfCopies, 3)
            .unwrap()
            .into_iter()
            .map(|c| c.id)
            .collect::<Vec<_>>();

        let newest_three: Vec<String> = history.iter().rev().take(3).cloned().collect();
        assert_eq!(got, newest_three, "among equal counts, the greatest ids");
    }

    #[test]
    fn a_clip_tied_to_the_second_with_the_walks_last_place_still_wins_it_on_its_id() {
        // Copy times have one-second resolution (`clips::iso8601`), so two clips
        // copied in the same second tie, and the order `search` promises breaks the
        // tie on the id, greater first. The walk's check that nothing below it
        // belongs above it compared copy times alone, with `>` — so a clip tied with
        // the walk's last place, sitting just below the walk, was never considered,
        // even when its id should have taken that place.
        //
        // The capture path cannot produce this today, because a uuidv7 minted later
        // is greater. Sync and a clock correction can: they insert a row whose id
        // and rowid disagree. Here the lower rowid carries the greater id.
        let s = store();
        let mut tied_high = text_clip("t1", "marmalade, tied, greater id", "2026-09-17T10:00:05Z");
        tied_high.id = "0192f8c1-0000-7000-8000-00000000000f".into();
        insert(&s, &tied_high).unwrap();
        let mut tied_low = text_clip("t2", "marmalade, tied, lesser id", "2026-09-17T10:00:05Z");
        tied_low.id = "0192f8c1-0000-7000-8000-000000000001".into();
        insert(&s, &tied_low).unwrap();
        let newest = text_clip("t3", "marmalade, the newest", "2026-09-17T10:00:06Z");
        insert(&s, &newest).unwrap();

        let got = search(&s, SearchMode::Exact, "marmalade", SortBy::FirstCopiedAt, 2)
            .unwrap()
            .into_iter()
            .map(|c| c.id)
            .collect::<Vec<_>>();

        assert_eq!(got, vec![newest.id, tied_high.id], "the tie goes to the greater id");
    }
    #[test]
    fn clips_tied_to_the_second_at_the_edge_of_the_page_go_to_the_greatest_ids_in_every_path() {
        // The order `search` promises breaks a tie on the id, greater first. Three
        // reads stopped at `limit` while walking an index whose tied entries run in
        // ROWID order, oldest first — the empty-query list, the scan, and the pins
        // read beside the index walk — so a page edge falling inside a run of clips
        // copied in the same second kept the OLDEST of them, and the final sort
        // could not bring back a clip it was never handed. Ordinary data reaches
        // it: copies a second apart are a burst, not an edge case.
        let s = store();
        let pins: Vec<String> = (0..3)
            .map(|i| {
                let clip = text_clip(&format!("p{i}"), &format!("marmalade pin {i}"), "2026-09-17T09:00:00Z");
                insert(&s, &clip).unwrap();
                set_pinned(&s, &clip.id, true).unwrap();
                clip.id
            })
            .collect();
        let tied: Vec<String> = (0..3)
            .map(|i| {
                let clip = text_clip(&format!("t{i}"), &format!("marmalade tied {i}"), "2026-09-17T10:00:00Z");
                insert(&s, &clip).unwrap();
                clip.id
            })
            .collect();
        // Newer unpinned matches, enough for the index walk to settle and so read
        // the pins separately.
        let newer = marmalade_history(&s, 0)
            .into_iter()
            .chain((0..6).map(|i| {
                let clip = text_clip(&format!("n{i}"), &format!("marmalade newer {i}"), &format!("2026-09-17T11:00:0{i}Z"));
                insert(&s, &clip).unwrap();
                clip.id
            }))
            .collect::<Vec<_>>();
        assert_eq!(newer.len(), 6);

        let greatest = |ids: &[String], n: usize| {
            let mut v = ids.to_vec();
            v.sort_by(|a, b| b.cmp(a));
            v.truncate(n);
            v
        };
        for limit in [1u32, 2] {
            let want_pins = greatest(&pins, limit as usize);
            for (mode, query) in [
                (SearchMode::Exact, "marmalade"),
                (SearchMode::Fuzzy, "marmalade"),
                (SearchMode::Regex, "marmalade"),
                (SearchMode::Exact, ""),
            ] {
                let got = search(&s, mode, query, SortBy::FirstCopiedAt, limit)
                    .unwrap()
                    .into_iter()
                    .map(|c| c.id)
                    .collect::<Vec<_>>();
                assert_eq!(got, want_pins, "{mode:?} {query:?} at limit {limit}: the pins' tie");
            }
        }

        // And the unpinned tie, past the pins: limit 3 + 6 + 2 lands two places into
        // the run of three copied at 10:00:00.
        let limit = 3 + 6 + 2;
        let want: Vec<String> = greatest(&pins, 3)
            .into_iter()
            .chain(newer.iter().rev().cloned())
            .chain(greatest(&tied, 2))
            .collect();
        for (mode, query) in [
            (SearchMode::Exact, "marmalade"),
            (SearchMode::Fuzzy, "marmalade"),
            (SearchMode::Regex, "marmalade"),
            (SearchMode::Exact, ""),
        ] {
            let got = search(&s, mode, query, SortBy::FirstCopiedAt, limit)
                .unwrap()
                .into_iter()
                .map(|c| c.id)
                .collect::<Vec<_>>();
            assert_eq!(got, want, "{mode:?} {query:?}: the unpinned tie at the edge");
        }
    }
    #[test]
    fn a_deep_page_of_a_query_matching_one_clip_in_fifty_is_still_read_off_the_index() {
        // A scroll asks for a longer prefix, and a span fixed at 20,000 rows made the
        // walk give up on any page whose matches did not fit in it: at the 5,000-row
        // limit the panel used to request, only a query matching a quarter of the
        // history settled, and "the" over a million clips cost 1.2 s in the sorted
        // read. The span grows with the page instead, so a query matching one clip in
        // fifty settles at 500 places as it does at 50. Rowid gaps stand in for the
        // forty-nine clips between matches.
        let s = store();
        for i in 0..600u32 {
            let at = format!("2026-09-{:02}T{:02}:{:02}:00Z", 1 + i / 1440, (i / 60) % 24, i % 60);
            insert(&s, &text_clip(&format!("m{i}"), &format!("marmalade {i}"), &at)).unwrap();
            let conn = s.conn();
            let rowid: i64 = conn.query_row("SELECT MAX(rowid) FROM clips", [], |r| r.get(0)).unwrap();
            conn.execute(
                "INSERT INTO clips (rowid, id, kind, hash, preview_text, first_copied_at, last_copied_at,
                                    copy_count, pinned, meta_json)
                 VALUES (?1, ?2, 'text', ?2, 'nothing', ?3, ?3, 1, 0, '{}')",
                params![rowid + 49, format!("gap{i}"), at],
            )
            .unwrap();
        }
        let conn = s.conn();
        let mut hits = Hits::default();
        let walk = newest_indexed_hits(&conn, "marmalade", 500, &mut hits).unwrap();
        assert_eq!(walk, Walk::Settled, "a 500-place page of a 1-in-50 query fell back to sorting");
        assert_eq!(hits.into_clips().len(), 500);
    }
    #[test]
    fn a_page_under_number_of_copies_reads_a_page_of_rows_and_not_the_run_of_ties() {
        // Under `numberOfCopies` nearly every clip ties, at a count of one. A read
        // that kept the page exact by stepping on to the end of the run its last row
        // sat in therefore read the whole history: 994,805 of 994,805 clips in the
        // verifier's store, 3.7 s to open the panel at 200 rows, on every open and
        // every capture's reload. The plan read `SCAN c USING INDEX`, unchanged, which
        // is why no plan test could see it. A page must cost a page.
        let s = store();
        let mut pins = Vec::new();
        for i in 0..600 {
            let clip = text_clip(&format!("c{i}"), &format!("a clip about marmalade {i}"), "2026-09-17T10:00:00Z");
            insert(&s, &clip).unwrap();
            if i % 100 == 7 {
                set_pinned(&s, &clip.id, true).unwrap();
                pins.push(clip.id);
            }
        }
        // Every clip matches, so each read's page is its first `limit` rows. The last
        // case is under the default order with a page smaller than the pins, because
        // only a walk that settles reads the pins beside it, and only a page the pins
        // overfill shows that read stopping (it was under `numberOfCopies`, which goes
        // to the sorted read and never reached it).
        for (mode, query, sort, limit, why) in [
            (SearchMode::Exact, "", SortBy::NumberOfCopies, 20usize, "the panel-open list"),
            (SearchMode::Fuzzy, "marmalade", SortBy::NumberOfCopies, 20, "the scan"),
            (SearchMode::Exact, "marmalade", SortBy::NumberOfCopies, 20, "the ordered read before the sorted one"),
            (SearchMode::Exact, "marmalade", SortBy::FirstCopiedAt, 4, "the pins beside the index walk"),
        ] {
            if sort == SortBy::FirstCopiedAt {
                assert!(limit < pins.len(), "the premise: the pins overfill the page");
            }
            ROWS_STEPPED.with(|c| c.set(0));
            let got = search(&s, mode, query, sort, limit as u32).unwrap();
            let read = ROWS_STEPPED.with(|c| c.get());
            assert_eq!(got.len(), limit, "{why}");
            assert!(read > 0, "{why} was never read");
            assert!(read <= limit, "{why} stepped through {read} rows for a page of {limit}");
        }
    }

    /// Opening the panel over the advertised million-clip ceiling reads one page through the
    /// composite order index. SQLite VM steps, not elapsed time, make the bound machine-independent.
    #[test]
    fn a_million_clip_history_reads_one_page_with_bounded_sqlite_work() {
        use std::sync::atomic::{AtomicU64, Ordering};
        use std::sync::Arc;

        let store = Store::open_in_memory().unwrap();
        store
            .conn()
            .execute_batch(
                "WITH RECURSIVE n(i) AS (
                     VALUES(1) UNION ALL SELECT i + 1 FROM n WHERE i < 1000000
                 )
                 INSERT INTO clips
                     (id, kind, hash, preview_text, first_copied_at, last_copied_at,
                      copy_count, pinned, meta_json, cost)
                 SELECT printf('%07d', i), 'text', printf('hash-%07d', i), '',
                        printf('%020d', i), printf('%020d', i), 1, 0, '{}', 1
                   FROM n;",
            )
            .unwrap();
        assert_eq!(clips::count(&store).unwrap(), 1_000_000);

        let steps = Arc::new(AtomicU64::new(0));
        let counted = Arc::clone(&steps);
        store.conn().progress_handler(
            1,
            Some(move || {
                counted.fetch_add(1, Ordering::Relaxed);
                false
            }),
        );
        let page = search(&store, SearchMode::Exact, "", SortBy::FirstCopiedAt, 50).unwrap();
        store.conn().progress_handler(0, None::<fn() -> bool>);
        let steps = steps.load(Ordering::Relaxed);

        assert_eq!(page.len(), 50);
        assert!(steps < 10_000, "one page over a million clips took {steps} SQLite steps");
    }

    /// Membership over generated clips and queries, run by every `cargo test` at a few dozen
    /// cases because each opens a store. The `search` fuzz target in `src-tauri/fuzz/` holds the
    /// same claim for as long as it is given.
    mod properties {
        use super::*;
        use proptest::prelude::*;

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(24))]

            #[test]
            fn a_clip_that_contains_the_query_is_found_in_every_mode(
                before in "[a-z ]{0,12}",
                query in "[a-zA-Zｶｷﾞé\u{301}\u{0}.*?\"%_ ]{1,8}",
                after in "[a-z ]{0,12}",
            ) {
                // `DIBS-M54`: the four modes must not disagree about membership. The query sits
                // between spaces, so none of it composes with a neighbour that is not its own.
                let query = query.trim();
                prop_assume!(!query.is_empty());
                let s = store();
                let id = add(&s, "planted", &format!("{before} {query} {after}"));
                for mode in [SearchMode::Exact, SearchMode::Fuzzy, SearchMode::Mixed] {
                    let hits = search(&s, mode, query, SortBy::FirstCopiedAt, 50)
                        .map_err(|e| TestCaseError::fail(format!("{mode:?}: {e}")))?;
                    prop_assert!(hits.iter().any(|c| c.id == id), "{:?} missed {:?}", mode, query);
                }
                let hits = search(&s, SearchMode::Regex, &regex::escape(query), SortBy::FirstCopiedAt, 50)
                    .map_err(|e| TestCaseError::fail(format!("regex: {e}")))?;
                prop_assert!(hits.iter().any(|c| c.id == id), "regex missed {:?}", query);
            }
        }
    }
}
