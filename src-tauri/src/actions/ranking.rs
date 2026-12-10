//! Ranking — spec §9's `fuzzy × typeAffinity × frecency`.
//!
//! ## What "×" means here, and what it does not
//!
//! The three factors multiply, but they are not peers:
//!
//! * **Fuzzy is a filter first and a weight second.** An action whose title,
//!   keywords or id do not fuzzy-match what the user typed is *removed*, not
//!   ranked low. This is the one guarantee that makes typing feel like typing: the
//!   candidate set is always what you asked for, whatever the other two factors
//!   think. Its weight is unbounded above, because that is nucleo's raw score.
//! * **Type affinity is bounded at [`AFFINITY_PREFERRED`]** (×2). It is what puts
//!   "Pretty-print JSON" above "UPPERCASE" on a JSON clip without either action
//!   knowing the other exists.
//! * **Frecency is bounded at [`frecency::FRECENCY_MAX`]** (×4).
//!
//! So the learned part of the ranking can move a candidate by at most ×8 relative
//! to another candidate, and can never introduce or remove one. It *can* outrank a
//! somewhat better textual match — which is deliberate, and is what every launcher
//! people like does: if you always pretty-print JSON, typing `js` should surface
//! that even though something else matches `js` marginally better.
//! `the_learned_factors_are_bounded` pins the ×8.
//!
//! ## The one exception: a query action is never filtered out
//!
//! "Fuzzy is a filter" is wrong for `ActionKind::Query`, and wrongly enough to
//! break the feature. Typing *"explain this like I'm five"* is not an attempt to
//! name an action — it is the **argument** to one. A plain fuzzy filter removes
//! *Ask AI* from the list precisely when the user is typing the thing they want
//! to ask, which is the only case it exists for.
//!
//! So query actions that fail to match fall to [`MatchTier::QueryFallback`]:
//! present, but ordered below every genuine match. A tier rather than a small
//! numeric weight, because a weight cannot be *proven* to sit below every genuine
//! match — affinity and frecency multiply it by up to ×8, and nucleo's score
//! range is not a documented API. The tier makes the ordering structural.
//! `typing_a_whole_question_keeps_the_ask_action_in_the_list` is the assertion.
//!
//! ## Why not just sort by fuzzy score
//!
//! Because the ⌘K panel is opened with an empty filter most of the time. With no
//! query every fuzzy score is identical, and affinity × frecency is the entire
//! ordering — which is exactly when the panel most needs to be right.
//!
//! ## Where applications fit
//!
//! An installed application is ranked in the same pass as a built-in verb, from an
//! [`ActionSource`] rather than the [`Registry`] — see [`rank_all`] and
//! [`super::ActionSource`]. Two things about the ordering are worth knowing:
//!
//! * A source is handed the filter, so it can answer "nothing". An app catalogue
//!   does exactly that for an empty filter, which is why pressing `→` on a clip
//!   still shows six verbs rather than six hundred applications.
//! * [`MAX_DISCOVERED_ROWS`] caps discovered rows *after* the sort. Nothing caps
//!   registry rows: there are 23 of them, and a launcher must not be able to push a
//!   clipboard verb out of the clipboard manager's own palette.
//!
//! ## What crosses the IPC boundary
//!
//! [`RankedAction`], in the order [`rank`] produced. The front end does **not**
//! re-rank: `Action::applies_to` is arbitrary Rust (see its docs), so any
//! re-implementation there is strictly weaker. The UI recomputes only the fuzzy
//! *spans* it needs for highlighting, against [`RankedAction::reason`].

use super::frecency::{self, FrecencyStore, Usage};
use super::{Action, ActionContext, ActionSource, NoSource, Registry};
use crate::contracts::{ActionKind, ClipKind, Permission};
use nucleo::pattern::{AtomKind, CaseMatching, Normalization, Pattern};
use nucleo::{Config, Matcher, Utf32Str};
use serde::Serialize;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::SystemTime;

/// The multiplier for an action that names this clip's kind in
/// `preferred_kinds`.
///
/// ×2, not ×10. Affinity says "this is more likely what you want", not "nothing
/// else is possible" — a user on a JSON clip who wants to base64-encode it should
/// not have to scroll.
pub const AFFINITY_PREFERRED: f64 = 2.0;

/// The multiplier for an action that applies but does not name this kind.
///
/// Exactly 1.0, so it is genuinely neutral: `applies_to` has already decided
/// membership, and a generic action must not be *penalised* for being generic.
pub const AFFINITY_APPLICABLE: f64 = 1.0;

/// Added to nucleo's raw score so that a zero score is a neutral ×1 rather than
/// annihilating the product.
///
/// A zero score happens for exactly one input: the empty filter, for which nucleo
/// returns `Some(0)` for every haystack. That is the common case (the panel opens
/// empty), and it has to leave affinity × frecency as the whole ordering.
pub const FUZZY_BASE: f64 = 1.0;

/// The fuzzy factor given to a [`MatchTier::QueryFallback`] candidate.
///
/// Below [`FUZZY_BASE`], so its `score` reads as "weaker than anything that
/// matched" in a debug view. It is *not* what guarantees the ordering — the tier
/// is. This only keeps the number meaningful.
pub const FUZZY_QUERY_FLOOR: f64 = 0.1;

/// Whether the typed text named this action, or is an argument to it.
///
/// Ordered, and the ordering is the point: `Matched` sorts before
/// `QueryFallback` unconditionally, so no combination of affinity and frecency can
/// lift a fallback above something the user actually named.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum MatchTier {
    /// The filter matched the action's title, one of its keywords, or its id.
    Matched,
    /// A `Query` action kept despite a fuzzy miss, because the typed text is its
    /// argument rather than its name. Only `ActionKind::Query` can be here.
    QueryFallback,
}

/// Where a candidate came from.
///
/// Not cosmetic. It decides two things: [`MAX_DISCOVERED_ROWS`] applies only to
/// discovered rows, and the panel needs to render an application differently from
/// a verb — "Safari" and "UPPERCASE" are not the same kind of row even though they
/// arrive in the same list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum CandidateSource {
    /// One of the compile-time built-ins in the [`Registry`].
    Registry,
    /// Found at runtime by an [`ActionSource`] — an installed application today.
    Discovered,
}

/// How many discovered rows survive one ranking pass.
///
/// A user has hundreds of applications and almost any two-letter filter fuzzy-
/// matches most of them, so without a cap a keystroke would serialise several
/// hundred descriptors across IPC to fill a list that shows about ten. The cap is
/// applied *after* sorting, so what survives is the best of them rather than
/// whichever the filesystem happened to enumerate first — and it never touches a
/// registry row, so no built-in verb can be pushed out of the palette by the
/// launcher.
pub const MAX_DISCOVERED_ROWS: usize = 12;

/// One scored candidate.
///
/// The factors are carried separately, not just their product. Two reasons: a
/// ranking that can only be inspected as one number is untestable, and "why is
/// this at the top?" is a question the panel may one day need to answer in a debug
/// view.
pub struct Ranked {
    pub action: Arc<dyn Action>,
    pub source: CandidateSource,
    pub tier: MatchTier,
    /// `fuzzy × affinity × frecency`. Only comparable *within* a tier.
    pub score: f64,
    pub fuzzy: f64,
    pub affinity: f64,
    pub frecency: f64,
    /// Which of the action's searchable strings produced the score — its title,
    /// one of its keywords, or its id. The panel highlights the filter's
    /// characters inside this, which is how "b64" can visibly explain a hit on
    /// "Base64 decode".
    ///
    /// For a [`MatchTier::QueryFallback`] candidate there is no matching string,
    /// so this is the title and the panel will find no spans in it.
    pub reason: String,
}

impl std::fmt::Debug for Ranked {
    /// Hand-written because `Arc<dyn Action>` has no `Debug`, and because a
    /// failing ranking assertion is unreadable without the factors broken out.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Ranked")
            .field("id", &self.action.id())
            .field("source", &self.source)
            .field("tier", &self.tier)
            .field("score", &self.score)
            .field("fuzzy", &self.fuzzy)
            .field("affinity", &self.affinity)
            .field("frecency", &self.frecency)
            .field("reason", &self.reason)
            .finish()
    }
}

impl Ranked {
    /// The wire form.
    pub fn descriptor(&self) -> RankedAction {
        RankedAction {
            id: self.action.id().to_owned(),
            title: self.action.title().to_owned(),
            keywords: self
                .action
                .keywords()
                .iter()
                .map(|k| (*k).to_owned())
                .collect(),
            icon: self.action.icon().map(str::to_owned),
            kind: self.action.kind(),
            needs: self.action.needs().to_vec(),
            destructive: self.action.destructive(),
            source: self.source,
            tier: self.tier,
            score: self.score,
            reason: self.reason.clone(),
            applies_to_kinds: self.action.preferred_kinds().to_vec(),
        }
    }
}

/// One ranked action, as the ⌘K surface receives it.
///
/// **The order of the `Vec` is the answer.** Nothing here is enough to re-derive
/// the ordering, and that is deliberate: `applies_to` is arbitrary Rust and cannot
/// cross this boundary, so a front end that sorted by `score` would be
/// reimplementing half of a decision it cannot see all of. `score` is here for a
/// debug view, not for sorting.
///
/// `kind` and `needs` are the frozen contract's own types (`contracts.rs`), so
/// their wire shapes are already pinned by that module's tests.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RankedAction {
    pub id: String,
    pub title: String,
    /// What else the fuzzy matcher searched. The panel shows these when they are
    /// why a row appeared.
    pub keywords: Vec<String>,
    pub icon: Option<String>,
    pub kind: ActionKind,
    /// Capabilities the action will ask for. Present so the panel can show a
    /// permission hint before the prompt appears.
    pub needs: Vec<Permission>,
    /// Whether running this verb takes something away — [`Action::destructive`].
    ///
    /// On the wire so the confirmation step is one piece of UI keyed off a property,
    /// rather than a list of ids the panel keeps in step with Rust by hand. The first
    /// `true` is `app.trash`.
    pub destructive: bool,
    /// Whether this row is a built-in verb or something discovered on this machine.
    ///
    /// The panel needs it to render an application row as an application — and to
    /// know that a `discovered` row it narrowed away locally may reappear from
    /// Rust on the next keystroke, because a source's membership depends on the
    /// filter in a way `appliesToKinds` cannot express.
    pub source: CandidateSource,
    pub tier: MatchTier,
    pub score: f64,
    /// The string to compute highlight spans against. See [`Ranked::reason`].
    pub reason: String,
    /// The clip kinds this action declares itself useful for, from
    /// [`Action::preferred_kinds`].
    ///
    /// The declarative stand-in for `applies_to`, which is arbitrary Rust and
    /// cannot cross IPC. Rust remains authoritative — `candidates` and
    /// `Registry::run` both consult the real predicate — but the panel fetches
    /// the catalog once and then narrows it locally on every keystroke, and doing
    /// *that* over IPC would add a round trip to each character typed. So the
    /// approximation ships alongside the truth: good enough to hide obviously
    /// irrelevant rows while typing, never trusted to decide whether an action
    /// may run.
    ///
    /// Empty means "makes no claim", which the panel must read as "might apply"
    /// rather than "applies to nothing".
    pub applies_to_kinds: Vec<ClipKind>,
}

/// Rank the actions that apply to `ctx` against the ⌘K filter `filter`.
///
/// `filter` is what the user typed into the action panel's search field. It is
/// deliberately a separate parameter from `ctx.query()`: for a `Query` context
/// those may well be the same string, but for a clip context the filter narrows
/// the *verb list* while the clip is the noun, and conflating them would make
/// "type to filter actions" impossible.
///
/// `now` is a parameter rather than `SystemTime::now()` so a ranking test can
/// place a use three weeks in the past without waiting three weeks.
///
/// Ranks the registry alone. [`rank_all`] is the same pass with an
/// [`ActionSource`] — an application launcher — folded in.
pub fn rank(
    registry: &Registry,
    ctx: &ActionContext,
    filter: &str,
    frecency_store: &dyn FrecencyStore,
    now: SystemTime,
) -> Vec<Ranked> {
    rank_all(registry, &NoSource, ctx, filter, frecency_store, now)
}

/// [`rank`], with a runtime [`ActionSource`] ranked alongside the registry.
///
/// One pass over both, not two passes concatenated, because a single score-ordered
/// list is the whole point: "Safari" and "Pretty-print JSON" have to be comparable
/// or the launcher becomes a separate section the user has to aim at.
///
/// Three things happen here that do not happen in a registry-only pass:
///
/// * `source.candidates(filter)` is asked with the filter, so the source can
///   decide membership per query. An app catalogue answers "nothing" for an empty
///   filter — otherwise pressing `→` on a clip would bury its six verbs under six
///   hundred applications.
/// * A discovered action whose id is already registered is dropped. `resolve`
///   prefers the registry on the run path, so a duplicate row would be a row that
///   runs something other than what it describes.
/// * [`MAX_DISCOVERED_ROWS`] is applied to discovered rows after sorting.
pub fn rank_all(
    registry: &Registry,
    source: &dyn ActionSource,
    ctx: &ActionContext,
    filter: &str,
    frecency_store: &dyn FrecencyStore,
    now: SystemTime,
) -> Vec<Ranked> {
    // At most two bucket reads for the whole pass, never one per candidate — this
    // runs on every keystroke. See `bucket_for` for why there are two.
    let global_usage = frecency_store.usage(None);
    let clip_usage: Option<HashMap<String, Usage>> =
        ctx.clip_kind().map(|kind| frecency_store.usage(Some(kind)));

    // `Pattern::new` with `AtomKind::Fuzzy` rather than `Pattern::parse`, so `^`,
    // `$`, `!` and `'` in a filter are searched for literally. An action title
    // can contain any of them, and a user typing `!` should not silently switch
    // the matcher into negation mode.
    let pattern = Pattern::new(
        filter,
        CaseMatching::Ignore,
        Normalization::Smart,
        AtomKind::Fuzzy,
    );
    let mut matcher = Matcher::new(Config::DEFAULT);

    let from_registry = registry.candidates(ctx);
    let discovered = source.candidates(filter);

    let candidates = from_registry
        .iter()
        .map(|a| (CandidateSource::Registry, a))
        .chain(
            discovered
                .iter()
                // The same "may this be offered here?" test the registry gets. A
                // source is not trusted to have applied it: `Registry::run` and
                // `run_checked` will apply it anyway, and an action that is offered
                // and then refuses itself is worse than one that never appeared.
                .filter(|a| super::is_candidate(a.as_ref(), ctx))
                .filter(|a| registry.get(a.id()).is_none())
                .map(|a| (CandidateSource::Discovered, a)),
        );

    let mut ranked: Vec<Ranked> = candidates
        .filter_map(|(from, action)| {
            let (tier, fuzzy, reason) = match best_match(action, &pattern, &mut matcher) {
                Some((raw, reason)) => (MatchTier::Matched, FUZZY_BASE + f64::from(raw), reason),
                // A query action's argument is not its name, so a miss keeps it —
                // one tier down. Anything else is filtered out: that is what makes
                // typing feel like typing.
                None if action.kind() == ActionKind::Query => (
                    MatchTier::QueryFallback,
                    FUZZY_QUERY_FLOOR,
                    action.title().to_owned(),
                ),
                None => return None,
            };

            let usage = match bucket_for(action.kind(), ctx) {
                Some(_) => clip_usage.as_ref().unwrap_or(&global_usage),
                None => &global_usage,
            };
            let affinity = type_affinity(action.as_ref(), ctx.clip_kind());
            let frecency = frecency::factor(usage.get(action.id()), now);

            Some(Ranked {
                action: action.clone(),
                source: from,
                tier,
                score: fuzzy * affinity * frecency,
                fuzzy,
                affinity,
                frecency,
                reason,
            })
        })
        .collect();

    // Tier first, then score descending, then title, then id.
    //
    // The tier is what makes "a query action never outranks a real match"
    // structural rather than a property of the constants. The title/id tiebreak is
    // not cosmetic either: without it, two actions with identical scores would come
    // back in registration order, and the panel would reorder itself for no visible
    // reason whenever the built-in table was edited.
    ranked.sort_by(|a, b| {
        a.tier
            .cmp(&b.tier)
            .then_with(|| {
                b.score
                    .partial_cmp(&a.score)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .then_with(|| a.action.title().cmp(b.action.title()))
            .then_with(|| a.action.id().cmp(b.action.id()))
    });

    // After the sort, so the survivors are the best-ranked applications rather than
    // the first ones off the filesystem.
    let mut kept = 0usize;
    ranked.retain(|r| match r.source {
        CandidateSource::Registry => true,
        CandidateSource::Discovered => {
            kept += 1;
            kept <= MAX_DISCOVERED_ROWS
        }
    });

    ranked
}

/// [`rank`], as the wire form the ⌘K surface consumes.
///
/// One call rather than two so an IPC command cannot accidentally re-sort between
/// them.
/// Every registered action, frecency-ordered, with no applicability filtering.
///
/// This serves the panel's *catalog* fetch — one call on open, after which the
/// panel narrows locally per keystroke. It deliberately does not go through
/// `candidates`: that filters to a context, and the catalog has no context yet.
/// Returning only the globals here is what made a no-argument fetch look empty.
///
/// Ordering is frecency alone, since there is no filter to match against. Every
/// descriptor carries `applies_to_kinds` so the client can narrow honestly, and
/// nothing here decides whether an action may *run* — `Registry::run` still
/// consults the real `applies_to`.
///
/// **Deliberately registry-only.** An [`ActionSource`] is not consulted, because
/// the catalog exists to be fetched once and narrowed locally, and a source's
/// membership depends on the filter. Putting several hundred applications in here
/// would send a six-figure payload on every panel open, hand the launcher's
/// ordering to a front-end re-ranker, and go stale the moment an app is installed.
/// Applications reach the panel through [`rank_descriptors_all`] instead, which the
/// panel calls when there is something typed — which is the only time an
/// application can be named.
/// Frecency-order a list of actions with no filter, as descriptors.
///
/// Shared by the registry catalogue and by Apps mode's browse list, because the
/// two want exactly the same thing — "everything, best-used first" — and two
/// bodies computing that would eventually disagree about the tie-break.
///
/// `source` is a parameter because the panel renders an application row
/// differently from a verb row, and the caller is the only one that knows which
/// it asked for.
pub fn unfiltered_descriptors(
    actions: &[Arc<dyn Action>],
    source: CandidateSource,
    frecency_store: &dyn FrecencyStore,
    now: SystemTime,
) -> Vec<RankedAction> {
    let global_usage = frecency_store.usage(None);

    let mut ranked: Vec<Ranked> = actions
        .iter()
        .map(|action| {
            let frecency = frecency::factor(global_usage.get(action.id()), now);
            Ranked {
                action: action.clone(),
                source,
                tier: MatchTier::Matched,
                // No filter, so no fuzzy score and no clip to take affinity from.
                // Frecency alone is the score; the factors ride along unweighted so
                // a debug view reads the same as after a real ranking pass.
                score: frecency,
                fuzzy: 1.0,
                affinity: 1.0,
                frecency,
                reason: action.title().to_owned(),
            }
        })
        .collect();

    // Frecency descending, then title — so an unused list is alphabetical rather
    // than in whatever order the table was written or the filesystem enumerated.
    ranked.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.action.title().cmp(b.action.title()))
    });

    ranked.iter().map(Ranked::descriptor).collect()
}

pub fn catalog_descriptors(
    registry: &Registry,
    frecency_store: &dyn FrecencyStore,
    now: SystemTime,
) -> Vec<RankedAction> {
    let global_usage = frecency_store.usage(None);

    let mut ranked: Vec<Ranked> = registry
        .all()
        .iter()
        .map(|action| {
            let frecency = frecency::factor(global_usage.get(action.id()), now);
            Ranked {
                action: action.clone(),
                source: CandidateSource::Registry,
                tier: MatchTier::Matched,
                // No filter was typed, so there is no fuzzy score and no clip to
                // take affinity from. Frecency alone *is* the score here, and the
                // factors are carried through unweighted so a debug view reads
                // the same as it does after a real ranking pass.
                score: frecency,
                fuzzy: 1.0,
                affinity: 1.0,
                frecency,
                reason: action.title().to_owned(),
            }
        })
        .collect();

    // Frecency descending, then title, so an unused registry is alphabetical
    // rather than in whatever order `builtin`'s table happens to be written.
    ranked.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.action.title().cmp(b.action.title()))
    });

    ranked.iter().map(Ranked::descriptor).collect()
}

pub fn rank_descriptors(
    registry: &Registry,
    ctx: &ActionContext,
    filter: &str,
    frecency_store: &dyn FrecencyStore,
    now: SystemTime,
) -> Vec<RankedAction> {
    rank_descriptors_all(registry, &NoSource, ctx, filter, frecency_store, now)
}

/// [`rank_all`], as the wire form the ⌘K surface consumes.
///
/// This is what an IPC `list_actions` should call once there is an application
/// source to consult: it is [`rank_descriptors`] plus the launcher, and it is the
/// only path on which an application can reach the panel.
pub fn rank_descriptors_all(
    registry: &Registry,
    source: &dyn ActionSource,
    ctx: &ActionContext,
    filter: &str,
    frecency_store: &dyn FrecencyStore,
    now: SystemTime,
) -> Vec<RankedAction> {
    rank_all(registry, source, ctx, filter, frecency_store, now)
        .iter()
        .map(Ranked::descriptor)
        .collect()
}

/// Which frecency bucket an action's usage belongs in.
///
/// Keyed on the **action's** kind, not the context's, and that distinction
/// matters: spec §9's `frecency(action, clipKind)` is about clip actions, and
/// bucketing "Ask AI" by whichever clip happened to be highlighted would split its
/// history across thirteen buckets and make it learn thirteen times slower for no
/// reason. A query or global action's usage has nothing to do with the selection.
pub fn bucket_for(action_kind: ActionKind, ctx: &ActionContext) -> Option<ClipKind> {
    match action_kind {
        ActionKind::Clip => ctx.clip_kind(),
        // An app verb's history is about applications, not about whichever clip happened
        // to be highlighted — the same argument as for a query action, one noun along. A
        // file verb's is about files, two nouns along.
        ActionKind::App | ActionKind::File | ActionKind::Query | ActionKind::Global => None,
    }
}

/// The best score across everything about an action that is searchable, and which
/// string produced it.
///
/// Title, then keywords, then id. Keywords exist because titles are written for
/// reading and queries are typed from memory: "b64" and "underscore" are what
/// people actually type for `base64.decode` and `case.snake`. The id is searched
/// last so that `json.pretty` typed in full still finds it.
fn best_match(
    action: &Arc<dyn Action>,
    pattern: &Pattern,
    matcher: &mut Matcher,
) -> Option<(u32, String)> {
    let mut buf = Vec::new();
    let mut best: Option<(u32, String)> = None;

    // Bound rather than chained inline: `keywords()` returns an owned `Vec` (see
    // its docs), so the temporary has to outlive the iterator.
    let keywords = action.keywords();

    for haystack in std::iter::once(action.title())
        .chain(keywords.iter().copied())
        .chain(std::iter::once(action.id()))
    {
        if let Some(score) = pattern.score(Utf32Str::new(haystack, &mut buf), matcher) {
            if best.as_ref().is_none_or(|(b, _)| score > *b) {
                best = Some((score, haystack.to_owned()));
            }
        }
    }

    best
}

/// How well an action fits the selected clip's kind.
///
/// [`AFFINITY_APPLICABLE`] for a query or global context: there is no kind, so
/// there is nothing to be affine to, and every candidate must be treated alike.
pub fn type_affinity(action: &dyn Action, kind: Option<ClipKind>) -> f64 {
    match kind {
        Some(kind) if action.preferred_kinds().contains(&kind) => AFFINITY_PREFERRED,
        _ => AFFINITY_APPLICABLE,
    }
}

/// Record that `action` was run in `ctx`.
///
/// Takes the action rather than its id so the bucket comes from [`bucket_for`],
/// exactly as it does in [`rank`]. This is the one function that derives the
/// frecency bucket for a *write*; if it picked a different bucket from the read,
/// frecency would appear to simply not work, with no error anywhere to explain it.
pub fn record_use(
    frecency_store: &dyn FrecencyStore,
    action: &dyn Action,
    ctx: &ActionContext,
    now: SystemTime,
) {
    let bucket = bucket_for(action.kind(), ctx);
    if let Err(e) = frecency_store.record(action.id(), bucket, now) {
        // Logged, not propagated. Failing the action because its usage counter
        // could not be written would make a broken database break the feature
        // rather than only its ranking.
        tracing::warn!("could not record use of {}: {e}", action.id());
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_support::*;
    use super::super::{ActionKind, Grants};
    use super::*;
    use crate::actions::frecency::{InMemoryFrecency, Usage};
    use std::time::{Duration, UNIX_EPOCH};

    fn now() -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(1_800_000_000)
    }

    fn registry_of(actions: Vec<Arc<dyn Action>>) -> Registry {
        let mut registry = Registry::new();
        for action in actions {
            registry.register(action).unwrap();
        }
        registry
    }

    fn ids(ranked: &[Ranked]) -> Vec<&str> {
        ranked.iter().map(|r| r.action.id()).collect()
    }

    // ── fuzzy is a filter ────────────────────────────────────────────────

    #[test]
    fn an_action_that_does_not_match_the_filter_is_excluded_not_merely_ranked_low() {
        // The one guarantee that makes typing feel like typing. If a non-match
        // were only down-weighted, a heavily-used action would keep reappearing
        // in a list the user had filtered it out of.
        let registry = registry_of(vec![
            FakeAction::new("test.json", "Pretty-print JSON").arc(),
            FakeAction::new("test.upper", "UPPERCASE").arc(),
        ]);
        let frecency = InMemoryFrecency::new();
        // …even with the maximum possible learned boost on the non-match.
        frecency.seed(
            "test.upper",
            Some(ClipKind::Json),
            Usage {
                count: u32::MAX,
                last_used_at: now(),
            },
        );

        let ranked = rank(
            &registry,
            &ctx(ClipKind::Json, "{}"),
            "json",
            &frecency,
            now(),
        );

        assert_eq!(ids(&ranked), ["test.json"]);
    }

    #[test]
    fn an_empty_filter_keeps_every_candidate() {
        // The panel opens empty, so this is the common case rather than an edge
        // one. Nucleo returns `Some(0)` for an empty pattern, which `FUZZY_BASE`
        // turns into a neutral ×1.
        let registry = registry_of(vec![
            FakeAction::new("test.a", "Alpha").arc(),
            FakeAction::new("test.b", "Bravo").arc(),
        ]);

        let ranked = rank(
            &registry,
            &ctx(ClipKind::Text, "x"),
            "",
            &InMemoryFrecency::new(),
            now(),
        );

        assert_eq!(ranked.len(), 2);
        for r in &ranked {
            assert_eq!(r.fuzzy, FUZZY_BASE, "an empty filter must be neutral");
        }
    }

    #[test]
    fn a_better_textual_match_outranks_a_worse_one_when_nothing_else_differs() {
        let registry = registry_of(vec![
            FakeAction::new("test.exact", "JSON").arc(),
            FakeAction::new("test.scattered", "Join a session on").arc(),
        ]);

        let ranked = rank(
            &registry,
            &ctx(ClipKind::Text, "x"),
            "json",
            &InMemoryFrecency::new(),
            now(),
        );

        assert_eq!(ids(&ranked), ["test.exact", "test.scattered"], "{ranked:?}");
        assert!(ranked[0].fuzzy > ranked[1].fuzzy);
    }

    #[test]
    fn a_keyword_matches_when_the_title_does_not() {
        // Titles are written for reading; queries are typed from memory. Nobody
        // types "Base64 decode" — they type "b64".
        let registry = registry_of(vec![FakeAction::new("test.keyworded", "Decode")
            .with_keywords(&["b64", "base sixty four"])
            .arc()]);

        let ranked = rank(
            &registry,
            &ctx(ClipKind::Text, "x"),
            "b64",
            &InMemoryFrecency::new(),
            now(),
        );

        assert_eq!(ids(&ranked), ["test.keyworded"]);
        assert_eq!(ranked[0].reason, "b64", "the panel needs to know why");
    }

    #[test]
    fn the_id_is_searchable_so_a_namespaced_name_typed_in_full_still_finds_it() {
        let registry = registry_of(vec![FakeAction::new("json.pretty", "Format nicely").arc()]);

        let ranked = rank(
            &registry,
            &ctx(ClipKind::Json, "{}"),
            "json.pretty",
            &InMemoryFrecency::new(),
            now(),
        );

        assert_eq!(ids(&ranked), ["json.pretty"]);
        assert_eq!(ranked[0].reason, "json.pretty");
    }

    #[test]
    fn filter_words_are_matched_independently() {
        // `Pattern::new` splits on whitespace, so "pretty json" finds
        // "Pretty-print JSON" even though those words are not adjacent in that
        // order.
        let registry = registry_of(vec![
            FakeAction::new("test.json", "Pretty-print JSON").arc(),
            FakeAction::new("test.other", "Sort lines").arc(),
        ]);

        let ranked = rank(
            &registry,
            &ctx(ClipKind::Json, "{}"),
            "json pretty",
            &InMemoryFrecency::new(),
            now(),
        );

        assert_eq!(ids(&ranked), ["test.json"]);
    }

    #[test]
    fn filter_punctuation_is_searched_literally_rather_than_as_an_operator() {
        // Nucleo's `parse` treats `^`, `$`, `!` and `'` as operators. An action
        // title can contain any of them, and a user typing `!` should not
        // silently switch the matcher into negation mode and get an empty list.
        let registry = registry_of(vec![
            FakeAction::new("test.bang", "Do it!").arc(),
            FakeAction::new("test.plain", "Something else entirely").arc(),
        ]);

        let ranked = rank(
            &registry,
            &ctx(ClipKind::Text, "x"),
            "it!",
            &InMemoryFrecency::new(),
            now(),
        );

        assert_eq!(ids(&ranked), ["test.bang"]);
    }

    // ── type affinity ────────────────────────────────────────────────────

    #[test]
    fn an_action_that_prefers_this_kind_outranks_an_equally_matching_generic_one() {
        // Spec §9's typeAffinity, and the reason the ⌘K panel feels like it knows
        // what you are holding.
        let registry = registry_of(vec![
            FakeAction::new("test.generic", "Do the thing").arc(),
            FakeAction::new("test.specific", "Do the thing")
                .preferring(ClipKind::Json)
                .arc(),
        ]);

        let ranked = rank(
            &registry,
            &ctx(ClipKind::Json, "{}"),
            "",
            &InMemoryFrecency::new(),
            now(),
        );

        assert_eq!(
            ids(&ranked),
            ["test.specific", "test.generic"],
            "{ranked:?}"
        );
        assert_eq!(ranked[0].affinity, AFFINITY_PREFERRED);
        assert_eq!(ranked[1].affinity, AFFINITY_APPLICABLE);
    }

    #[test]
    fn affinity_is_neutral_for_a_kind_the_action_does_not_prefer() {
        // Exactly 1.0. A generic action must not be *penalised*: `applies_to` has
        // already decided that it belongs in the list.
        let action = FakeAction::new("test.a", "A").preferring(ClipKind::Json);

        assert_eq!(
            type_affinity(&action, Some(ClipKind::Text)),
            AFFINITY_APPLICABLE
        );
        assert_eq!(type_affinity(&action, None), AFFINITY_APPLICABLE);
        assert_eq!(
            type_affinity(&action, Some(ClipKind::Json)),
            AFFINITY_PREFERRED
        );
    }

    #[test]
    fn a_query_context_gives_every_candidate_the_same_affinity() {
        // There is no clip, so there is no kind to be affine to. An action that
        // happened to list a preferred kind must not get a free boost here.
        let registry = registry_of(vec![
            FakeAction::new("test.a", "Alpha")
                .kind(ActionKind::Query)
                .preferring(ClipKind::Json)
                .arc(),
            FakeAction::new("test.b", "Alpha two")
                .kind(ActionKind::Query)
                .arc(),
        ]);

        let ranked = rank(
            &registry,
            &ActionContext::for_query("q").with_grants(Grants::everything()),
            "",
            &InMemoryFrecency::new(),
            now(),
        );

        assert_eq!(ranked.len(), 2);
        for r in &ranked {
            assert_eq!(r.affinity, AFFINITY_APPLICABLE, "{r:?}");
        }
    }

    // ── frecency ─────────────────────────────────────────────────────────

    #[test]
    fn frecency_decides_between_otherwise_identical_candidates() {
        let registry = registry_of(vec![
            FakeAction::new("test.a", "Same title").arc(),
            FakeAction::new("test.b", "Same title").arc(),
        ]);
        let frecency = InMemoryFrecency::new();
        frecency
            .record("test.b", Some(ClipKind::Text), now())
            .unwrap();

        let ranked = rank(&registry, &ctx(ClipKind::Text, "x"), "", &frecency, now());

        assert_eq!(ids(&ranked), ["test.b", "test.a"], "{ranked:?}");
        assert!(ranked[0].frecency > ranked[1].frecency);
        assert_eq!(ranked[1].frecency, 1.0, "an unused action is neutral");
    }

    #[test]
    fn frecency_learned_on_one_clip_kind_does_not_leak_to_another() {
        // Spec §9 keys frecency on `(action, clipKind)`. This is the observable
        // consequence, and the reason the panel does not start recommending
        // "Pretty-print JSON" on a colour because you use it a lot on JSON.
        let registry = registry_of(vec![
            FakeAction::new("test.a", "Same title").arc(),
            FakeAction::new("test.b", "Same title").arc(),
        ]);
        let frecency = InMemoryFrecency::new();
        frecency
            .record("test.b", Some(ClipKind::Json), now())
            .unwrap();

        let on_json = rank(&registry, &ctx(ClipKind::Json, "{}"), "", &frecency, now());
        let on_text = rank(&registry, &ctx(ClipKind::Text, "x"), "", &frecency, now());

        assert_eq!(ids(&on_json), ["test.b", "test.a"]);
        // On Text nothing has been learned, so the deterministic tiebreak decides.
        for r in &on_text {
            assert_eq!(r.frecency, 1.0, "{r:?}");
        }
        assert_eq!(ids(&on_text), ["test.a", "test.b"]);
    }

    #[test]
    fn a_stale_use_loses_to_a_recent_one() {
        let registry = registry_of(vec![
            FakeAction::new("test.old", "Same title").arc(),
            FakeAction::new("test.new", "Same title").arc(),
        ]);
        let frecency = InMemoryFrecency::new();
        frecency.seed(
            "test.old",
            Some(ClipKind::Text),
            Usage {
                count: 20,
                last_used_at: now() - Duration::from_secs(200 * 86_400),
            },
        );
        frecency.seed(
            "test.new",
            Some(ClipKind::Text),
            Usage {
                count: 2,
                last_used_at: now(),
            },
        );

        let ranked = rank(&registry, &ctx(ClipKind::Text, "x"), "", &frecency, now());

        assert_eq!(ids(&ranked), ["test.new", "test.old"], "{ranked:?}");
    }

    #[test]
    fn the_learned_factors_are_bounded() {
        // The contract the module docs state: affinity ≤ 2 and frecency ≤ 4, so
        // the learned part of the score can move one candidate by at most ×8
        // relative to another. It can therefore reorder a near-tie and cannot
        // introduce or remove a candidate — which is the property that keeps the
        // panel predictable.
        assert_eq!(AFFINITY_PREFERRED, 2.0);
        assert_eq!(AFFINITY_APPLICABLE, 1.0);
        assert_eq!(frecency::FRECENCY_MAX, 4.0);

        let most = AFFINITY_PREFERRED * frecency::FRECENCY_MAX;
        let least = AFFINITY_APPLICABLE * 1.0;
        assert_eq!(most / least, 8.0);
    }

    #[test]
    fn the_score_is_the_product_of_its_three_factors() {
        // Asserted rather than assumed, because the factors are also exposed
        // individually and a divergence between them and `score` would make every
        // other test here meaningless.
        let registry = registry_of(vec![FakeAction::new("test.a", "Alpha")
            .preferring(ClipKind::Text)
            .arc()]);
        let frecency = InMemoryFrecency::new();
        frecency.seed(
            "test.a",
            Some(ClipKind::Text),
            Usage {
                count: 5,
                last_used_at: now() - Duration::from_secs(3 * 86_400),
            },
        );

        let ranked = rank(
            &registry,
            &ctx(ClipKind::Text, "x"),
            "alp",
            &frecency,
            now(),
        );

        let r = &ranked[0];
        assert_eq!(r.score, r.fuzzy * r.affinity * r.frecency);
        assert!(r.fuzzy > FUZZY_BASE, "a real match scores above the base");
        assert_eq!(r.affinity, AFFINITY_PREFERRED);
        assert!(r.frecency > 1.0 && r.frecency < frecency::FRECENCY_MAX);
    }

    // ── determinism and filtering ────────────────────────────────────────

    #[test]
    fn ranking_is_deterministic_for_identical_inputs() {
        // Nothing about the panel may depend on hash iteration order. The usage
        // map is a HashMap, so without the explicit tiebreak this would flake.
        let registry = registry_of(
            (0..12)
                .map(|i| FakeAction::new(&format!("test.a{i}"), "Same title").arc())
                .collect(),
        );
        let frecency = InMemoryFrecency::new();

        let first = rank(&registry, &ctx(ClipKind::Text, "x"), "", &frecency, now());
        let second = rank(&registry, &ctx(ClipKind::Text, "x"), "", &frecency, now());

        assert_eq!(ids(&first), ids(&second));
        // And the tiebreak is a real order, not insertion order.
        assert_eq!(first[0].action.id(), "test.a0");
    }

    proptest::proptest! {
        #![proptest_config(proptest::test_runner::Config::with_cases(64))]

        #[test]
        fn exact_ties_use_title_then_id_instead_of_registration_order(
            title in "[A-Za-z ]{1,24}",
            reverse_registration in proptest::prelude::any::<bool>(),
        ) {
            let a = FakeAction::new("test.a", &title).arc();
            let b = FakeAction::new("test.b", &title).arc();
            let actions = if reverse_registration { vec![b, a] } else { vec![a, b] };
            let registry = registry_of(actions);

            let ranked = rank(
                &registry,
                &ctx(ClipKind::Text, "x"),
                "",
                &InMemoryFrecency::new(),
                now(),
            );

            proptest::prop_assert_eq!(ids(&ranked), vec!["test.a", "test.b"]);
        }
    }

    #[test]
    fn ranking_inherits_the_registrys_candidate_rules() {
        // `rank` filters through `Registry::candidates`, so it inherits spec
        // §5.2's smart type detection and the union-of-kinds rule rather than
        // reimplementing either.
        let registry = registry_of(vec![
            FakeAction::new("test.applies", "Thing").arc(),
            FakeAction::new("test.never", "Thing").never_applies().arc(),
            FakeAction::new("test.global", "Thing")
                .kind(ActionKind::Global)
                .arc(),
            FakeAction::new("test.query", "Thing")
                .kind(ActionKind::Query)
                .arc(),
        ]);

        let sorted_ids = |ranked: &[Ranked]| -> Vec<String> {
            let mut out: Vec<String> = ranked.iter().map(|r| r.action.id().to_owned()).collect();
            out.sort();
            out
        };

        // Nothing typed: the clip's applicable verbs plus the globals.
        let untyped = rank(
            &registry,
            &ctx(ClipKind::Text, "x"),
            "",
            &InMemoryFrecency::new(),
            now(),
        );
        assert_eq!(sorted_ids(&untyped), ["test.applies", "test.global"]);

        // Typed: the query verb joins them, and the inapplicable one still does not.
        let typed = ctx(ClipKind::Text, "x").with_query("thing");
        let matched = rank(&registry, &typed, "thing", &InMemoryFrecency::new(), now());
        assert_eq!(
            sorted_ids(&matched),
            ["test.applies", "test.global", "test.query"]
        );
    }

    // ── the query fallback tier ──────────────────────────────────────────

    #[test]
    fn typing_a_whole_question_keeps_the_ask_action_in_the_list() {
        // The case the feature exists for, and the one a plain fuzzy filter
        // breaks: "explain this like I'm five" is not an attempt to *name* Ask AI,
        // it is the argument to it. Filtering on a fuzzy miss removes the action
        // exactly when the user is typing the thing they want to ask.
        let registry = registry_of(vec![
            FakeAction::new("ai.ask", "Ask AI")
                .kind(ActionKind::Query)
                .arc(),
            FakeAction::new("case.upper", "UPPERCASE").arc(),
        ]);
        let question = "explain this like I'm five";
        let context = ctx(ClipKind::Text, "some code").with_query(question);

        let ranked = rank(
            &registry,
            &context,
            question,
            &InMemoryFrecency::new(),
            now(),
        );

        assert!(
            ids(&ranked).contains(&"ai.ask"),
            "Ask AI was filtered out by its own argument: {ranked:?}"
        );
        assert_eq!(ranked[ranked.len() - 1].tier, MatchTier::QueryFallback);
        assert_eq!(
            ranked[ranked.len() - 1].fuzzy,
            FUZZY_QUERY_FLOOR,
            "a fallback scores below anything that matched"
        );
    }

    #[test]
    fn a_fallback_query_action_sorts_below_every_genuine_match() {
        // Structural, not numeric: the tier is compared before the score, so no
        // amount of affinity or frecency can lift a fallback above something the
        // user actually named.
        let registry = registry_of(vec![
            FakeAction::new("ai.ask", "Ask AI")
                .kind(ActionKind::Query)
                .arc(),
            // Every whitespace-separated word of the filter has to match, so this
            // title contains both of them. That requirement is itself why the
            // fallback matters: a real question almost never matches any title.
            FakeAction::new("test.explain", "Explain this snippet").arc(),
        ]);
        let frecency = InMemoryFrecency::new();
        // Maximum learned boost on the fallback, none on the match.
        frecency.seed(
            "ai.ask",
            None,
            Usage {
                count: u32::MAX,
                last_used_at: now(),
            },
        );
        let question = "explain this";
        let context = ctx(ClipKind::Text, "x").with_query(question);

        let ranked = rank(&registry, &context, question, &frecency, now());

        assert_eq!(ids(&ranked), ["test.explain", "ai.ask"], "{ranked:?}");
        assert_eq!(ranked[0].tier, MatchTier::Matched);
        assert_eq!(ranked[1].tier, MatchTier::QueryFallback);
        assert!(ranked[1].score > 0.0, "a fallback is present, not absent");
    }

    #[test]
    fn a_query_action_the_filter_does_name_is_in_the_matched_tier() {
        // The fallback is a floor, not a ceiling: naming the action still ranks it
        // as a match.
        let registry = registry_of(vec![FakeAction::new("ai.ask", "Ask AI")
            .kind(ActionKind::Query)
            .arc()]);
        let context = ctx(ClipKind::Text, "x").with_query("ask");

        let ranked = rank(&registry, &context, "ask", &InMemoryFrecency::new(), now());

        assert_eq!(ranked[0].tier, MatchTier::Matched);
        assert!(ranked[0].fuzzy > FUZZY_BASE);
        assert_eq!(ranked[0].reason, "Ask AI");
    }

    #[test]
    fn only_query_actions_get_the_fallback_tier() {
        // Clip and global actions are still filtered on a miss. For them the typed
        // text really is an attempt to name something, so keeping a non-match would
        // make the filter useless.
        let registry = registry_of(vec![
            FakeAction::new("test.clip", "Zebra").arc(),
            FakeAction::new("test.global", "Zebra two")
                .kind(ActionKind::Global)
                .arc(),
            FakeAction::new("ai.ask", "Ask AI")
                .kind(ActionKind::Query)
                .arc(),
        ]);
        let context = ctx(ClipKind::Text, "x").with_query("qqqq");

        let ranked = rank(&registry, &context, "qqqq", &InMemoryFrecency::new(), now());

        assert_eq!(ids(&ranked), ["ai.ask"], "{ranked:?}");
    }

    #[test]
    fn a_fallback_candidates_reason_is_its_title_so_the_ui_finds_no_spans() {
        // The panel highlights the filter's characters inside `reason`. There is
        // nothing to highlight in a fallback, and giving it the *query* as its
        // reason would make the whole row light up.
        let registry = registry_of(vec![FakeAction::new("ai.ask", "Ask AI")
            .kind(ActionKind::Query)
            .arc()]);
        let context = ctx(ClipKind::Text, "x").with_query("zzz");

        let ranked = rank(&registry, &context, "zzz", &InMemoryFrecency::new(), now());

        assert_eq!(ranked[0].reason, "Ask AI");
    }

    // ── the wire form ────────────────────────────────────────────────────

    #[test]
    fn the_catalog_offers_clip_actions_even_with_no_clip_in_hand() {
        // The regression this exists for: the ⌘K panel fetches the catalog once
        // on open, with no context at all, and narrows locally as the user types.
        // Serving that fetch through `rank_descriptors` builds a query context,
        // whose `candidates` excludes every `Clip` action — so the panel opened
        // empty while the registry was full. That looks like a broken registry and
        // is actually a wrong entry point.
        let registry = Registry::with_builtins();
        let frecency = InMemoryFrecency::new();

        let catalog = catalog_descriptors(&registry, &frecency, SystemTime::UNIX_EPOCH);

        assert_eq!(
            catalog.len(),
            registry.len(),
            "the catalog is every registered action, unfiltered"
        );
        assert!(
            catalog.iter().any(|a| a.kind == ActionKind::Clip),
            "a catalog with no clip actions is the bug this test exists for"
        );

        // `appliesToKinds` is what lets the client narrow honestly once it has a
        // clip. Without it the panel can only guess, and would show every
        // transform for every clip kind.
        assert!(
            catalog.iter().any(|a| !a.applies_to_kinds.is_empty()),
            "at least one action must declare the kinds it prefers"
        );
    }

    #[test]
    fn an_unused_catalog_is_alphabetical_rather_than_table_order() {
        // With no usage recorded every frecency factor is equal, so the tie-break
        // decides the whole list. Falling back to `builtin`'s table order would
        // make the panel's first impression depend on the order someone happened
        // to write a static array in.
        let registry = Registry::with_builtins();
        let frecency = InMemoryFrecency::new();

        let titles: Vec<String> = catalog_descriptors(&registry, &frecency, SystemTime::UNIX_EPOCH)
            .iter()
            .map(|a| a.title.clone())
            .collect();

        let mut sorted = titles.clone();
        sorted.sort();
        assert_eq!(
            titles, sorted,
            "an unused catalog should read alphabetically"
        );
    }

    #[test]
    fn descriptors_come_back_in_the_order_ranking_chose() {
        // The order *is* the answer: `applies_to` cannot cross IPC, so a front end
        // that re-sorted by `score` would be reimplementing half a decision it
        // cannot see.
        let registry = registry_of(vec![
            FakeAction::new("test.a", "Same title").arc(),
            FakeAction::new("test.b", "Same title").arc(),
        ]);
        let frecency = InMemoryFrecency::new();
        frecency
            .record("test.b", Some(ClipKind::Text), now())
            .unwrap();
        let context = ctx(ClipKind::Text, "x");

        let ranked = rank(&registry, &context, "", &frecency, now());
        let descriptors = rank_descriptors(&registry, &context, "", &frecency, now());

        let ranked_ids: Vec<&str> = ids(&ranked);
        let descriptor_ids: Vec<&str> = descriptors.iter().map(|d| d.id.as_str()).collect();
        assert_eq!(ranked_ids, descriptor_ids);
        assert_eq!(descriptor_ids, ["test.b", "test.a"]);
    }

    #[test]
    fn a_descriptor_serialises_to_the_camel_case_the_webview_reads() {
        // Hand-written DTO rather than a `ts-rs` export, so the key names are
        // asserted here instead of being generated. `kind` and `needs` are the
        // frozen contract's own types, so their shapes come from `contracts.rs`.
        let registry = registry_of(vec![FakeAction::new("test.a", "Alpha")
            .with_keywords(&["first"])
            .with_icon("sparkles")
            .needing(crate::contracts::Permission::Shell)
            .arc()]);

        let descriptors = rank_descriptors(
            &registry,
            &ctx(ClipKind::Text, "x"),
            "alpha",
            &InMemoryFrecency::new(),
            now(),
        );
        let json = serde_json::to_value(&descriptors[0]).unwrap();

        assert_eq!(json["id"], "test.a");
        assert_eq!(json["title"], "Alpha");
        assert_eq!(json["keywords"], serde_json::json!(["first"]));
        assert_eq!(json["icon"], "sparkles");
        assert_eq!(json["kind"], "clip");
        assert_eq!(json["needs"], serde_json::json!(["shell"]));
        assert_eq!(json["tier"], "matched");
        assert_eq!(json["reason"], "Alpha");
        assert!(json["score"].as_f64().unwrap() > 0.0);
        // snake_case must not leak to the wire.
        assert!(json.get("matched_on").is_none());
        assert!(json.get("preferred_kinds").is_none());
    }

    #[test]
    fn a_fallback_descriptor_says_so_on_the_wire() {
        // So the panel can render "Ask AI about …" as a separated suggestion
        // rather than pretending it matched.
        let registry = registry_of(vec![FakeAction::new("ai.ask", "Ask AI")
            .kind(ActionKind::Query)
            .arc()]);
        let context = ctx(ClipKind::Text, "x").with_query("zzz");

        let descriptors =
            rank_descriptors(&registry, &context, "zzz", &InMemoryFrecency::new(), now());
        let json = serde_json::to_value(&descriptors[0]).unwrap();

        assert_eq!(json["tier"], "queryFallback");
        assert_eq!(json["kind"], "query");
    }

    #[test]
    fn ranking_an_empty_registry_returns_nothing_rather_than_panicking() {
        let ranked = rank(
            &Registry::new(),
            &ctx(ClipKind::Text, "x"),
            "anything",
            &InMemoryFrecency::new(),
            now(),
        );

        assert!(ranked.is_empty());
    }

    // ── recording ────────────────────────────────────────────────────────

    #[test]
    fn recording_a_use_writes_the_bucket_that_ranking_reads() {
        // The bug this exists to catch: if `record_use` derived the bucket
        // differently from `rank`, frecency would appear to do nothing at all and
        // no error would say why.
        let registry = registry_of(vec![
            FakeAction::new("test.a", "Same title").arc(),
            FakeAction::new("test.b", "Same title").arc(),
        ]);
        let frecency = InMemoryFrecency::new();
        let context = ctx(ClipKind::Color, "#fff");

        record_use(
            &frecency,
            registry.get("test.b").unwrap().as_ref(),
            &context,
            now(),
        );

        let ranked = rank(&registry, &context, "", &frecency, now());
        assert_eq!(ids(&ranked), ["test.b", "test.a"], "{ranked:?}");
    }

    #[test]
    fn a_query_actions_usage_is_not_bucketed_by_whichever_clip_was_selected() {
        // `bucket_for` keys on the *action's* kind. Bucketing "Ask AI" by the
        // highlighted clip would split its history across thirteen buckets and make
        // it learn thirteen times slower, for a selection it never looked at.
        let ask = FakeAction::new("ai.ask", "Ask AI")
            .kind(ActionKind::Query)
            .arc();
        let registry = registry_of(vec![ask]);
        let frecency = InMemoryFrecency::new();
        let on_json = ctx(ClipKind::Json, "{}").with_query("what is this");

        record_use(
            &frecency,
            registry.get("ai.ask").unwrap().as_ref(),
            &on_json,
            now(),
        );

        // Written to the shared bucket, not to `json`…
        assert_eq!(frecency.usage(None)["ai.ask"].count, 1);
        assert!(frecency.usage(Some(ClipKind::Json)).is_empty());

        // …and read back from there even though a Text clip is now selected.
        let on_text = ctx(ClipKind::Text, "x").with_query("what is this");
        let ranked = rank(&registry, &on_text, "what is this", &frecency, now());
        assert!(ranked[0].frecency > 1.0, "{ranked:?}");
    }

    #[test]
    fn a_global_actions_usage_shares_the_query_bucket() {
        // Same reasoning: a global action is not operating on the selection, so its
        // usage must not be filed under it.
        let registry = registry_of(vec![FakeAction::new("history.clear", "Clear history")
            .kind(ActionKind::Global)
            .arc()]);
        let context = ctx(ClipKind::Url, "https://example.com");

        let frecency = InMemoryFrecency::new();
        record_use(
            &frecency,
            registry.get("history.clear").unwrap().as_ref(),
            &context,
            now(),
        );

        assert_eq!(frecency.usage(None)["history.clear"].count, 1);
        assert!(frecency.usage(Some(ClipKind::Url)).is_empty());
    }

    #[test]
    fn a_clip_actions_usage_is_still_bucketed_by_clip_kind() {
        // Spec §9's `frecency(action, clipKind)`, unchanged for the kind it was
        // written about.
        let registry = registry_of(vec![FakeAction::new("case.upper", "UPPERCASE").arc()]);
        let frecency = InMemoryFrecency::new();

        record_use(
            &frecency,
            registry.get("case.upper").unwrap().as_ref(),
            &ctx(ClipKind::Text, "x"),
            now(),
        );

        assert_eq!(frecency.usage(Some(ClipKind::Text))["case.upper"].count, 1);
        assert!(frecency.usage(None).is_empty());
        assert!(frecency.usage(Some(ClipKind::Json)).is_empty());
    }

    #[test]
    fn the_bucket_rule_is_the_same_for_reads_and_writes() {
        // Asserted directly, because a divergence here is invisible: frecency would
        // simply never appear to work, with no error anywhere.
        let context = ctx(ClipKind::Json, "{}").with_query("q");

        assert_eq!(bucket_for(ActionKind::Clip, &context), Some(ClipKind::Json));
        assert_eq!(bucket_for(ActionKind::Query, &context), None);
        assert_eq!(bucket_for(ActionKind::Global, &context), None);
        // With no clip, every kind shares the one bucket.
        let no_clip = ActionContext::for_query("q");
        for kind in [ActionKind::Clip, ActionKind::Query, ActionKind::Global] {
            assert_eq!(bucket_for(kind, &no_clip), None, "{kind:?}");
        }
    }

    #[test]
    fn a_failure_to_record_does_not_propagate() {
        // Spec §10's spirit: a broken usage counter must degrade the ranking, not
        // break the action. `record_use` returns nothing, so this is asserted by
        // its signature and by the fact that a failing store cannot make it panic.
        struct Broken;
        impl FrecencyStore for Broken {
            fn record(
                &self,
                _id: &str,
                _kind: Option<ClipKind>,
                _at: SystemTime,
            ) -> std::result::Result<(), frecency::FrecencyError> {
                Err(frecency::FrecencyError::Storage("disk on fire".into()))
            }
            fn usage(&self, _kind: Option<ClipKind>) -> std::collections::HashMap<String, Usage> {
                std::collections::HashMap::new()
            }
        }

        let registry = registry_of(vec![FakeAction::new("test.a", "Alpha").arc()]);
        record_use(
            &Broken,
            registry.get("test.a").unwrap().as_ref(),
            &ctx(ClipKind::Text, "x"),
            now(),
        );

        // And ranking still works against a store that returns nothing.
        let ranked = rank(&registry, &ctx(ClipKind::Text, "x"), "", &Broken, now());
        assert_eq!(ids(&ranked), ["test.a"]);
    }

    // ── applications alongside verbs ──────────────────────────────────────

    mod applications {
        use super::*;
        use crate::actions::apps::test_support::{bundle, catalog};
        use tempfile::TempDir;

        fn discovered(ranked: &[Ranked]) -> Vec<&str> {
            ranked
                .iter()
                .filter(|r| r.source == CandidateSource::Discovered)
                .map(|r| r.action.id())
                .collect()
        }

        #[test]
        fn a_filter_that_names_both_an_application_and_a_clip_verb_returns_both() {
            // The central claim of putting applications in this list rather than in
            // a second one: "json" on a JSON clip should offer the verb *and* the
            // app, ordered against each other. A separate launcher section would
            // make the user aim at the right half of the panel first.
            let dir = TempDir::new().unwrap();
            bundle(dir.path(), "JSON Viewer", None);
            let (apps, _) = catalog(&[dir.path()]);
            let registry = registry_of(vec![
                FakeAction::new("json.pretty", "Pretty-print JSON")
                    .preferring(ClipKind::Json)
                    .arc(),
                FakeAction::new("case.upper", "UPPERCASE").arc(),
            ]);

            let ranked = rank_all(
                &registry,
                apps.as_ref(),
                &ctx(ClipKind::Json, "{\"a\":1}"),
                "json",
                &InMemoryFrecency::new(),
                now(),
            );

            assert_eq!(
                ids(&ranked),
                ["json.pretty", "app.json-viewer"],
                "{ranked:#?}"
            );
            // And the verb is first because type affinity says so — ×2 for a JSON
            // clip — not because discovered rows are appended at the end.
            assert_eq!(ranked[0].affinity, AFFINITY_PREFERRED);
            assert_eq!(ranked[1].affinity, AFFINITY_APPLICABLE);
            assert_eq!(ranked[0].source, CandidateSource::Registry);
            assert_eq!(ranked[1].source, CandidateSource::Discovered);
        }

        #[test]
        fn an_application_can_outrank_a_verb_it_matches_better_than() {
            // The converse of the above, and the reason the two are ranked in one
            // pass. On a text clip, "safa" names an application and nothing else, so
            // no amount of the verb being a built-in should keep it above.
            let dir = TempDir::new().unwrap();
            bundle(dir.path(), "Safari", None);
            let (apps, _) = catalog(&[dir.path()]);
            let registry = registry_of(vec![FakeAction::new("case.snake", "snake_case")
                .with_keywords(&["safe"])
                .arc()]);

            let ranked = rank_all(
                &registry,
                apps.as_ref(),
                &ctx(ClipKind::Text, "hello"),
                "safa",
                &InMemoryFrecency::new(),
                now(),
            );

            assert_eq!(ids(&ranked), ["app.safari"], "{ranked:#?}");
        }

        #[test]
        fn an_empty_filter_offers_the_clips_verbs_and_no_applications() {
            // The panel's most common state: opened on a clip with nothing typed.
            // Every installed application appearing here would bury the six verbs
            // the palette exists for — and it is why an app catalogue cannot be a
            // `Registry`, whose membership does not depend on the filter.
            let dir = TempDir::new().unwrap();
            for name in ["Safari", "Mail", "Notes"] {
                bundle(dir.path(), name, None);
            }
            let (apps, _) = catalog(&[dir.path()]);
            let registry = registry_of(vec![FakeAction::new("case.upper", "UPPERCASE").arc()]);

            let ranked = rank_all(
                &registry,
                apps.as_ref(),
                &ctx(ClipKind::Text, "hello"),
                "",
                &InMemoryFrecency::new(),
                now(),
            );

            assert_eq!(ids(&ranked), ["case.upper"]);
        }

        #[test]
        fn application_rows_are_capped_and_no_verb_is_ever_dropped_to_make_room() {
            // Almost any short filter fuzzy-matches most of a user's applications,
            // so without a cap one keystroke would serialise several hundred
            // descriptors to fill a list that shows about ten. The cap must land on
            // the launcher only: a clipboard manager whose own verbs got pushed out
            // of its own palette by an application list would be absurd.
            let dir = TempDir::new().unwrap();
            for n in 0..MAX_DISCOVERED_ROWS + 8 {
                bundle(dir.path(), &format!("Application {n:02}"), None);
            }
            let (apps, _) = catalog(&[dir.path()]);
            let registry = registry_of(vec![
                FakeAction::new("test.a", "Application-ish Alpha").arc(),
                FakeAction::new("test.b", "Application-ish Bravo").arc(),
            ]);

            let ranked = rank_all(
                &registry,
                apps.as_ref(),
                &ctx(ClipKind::Text, "hello"),
                "app",
                &InMemoryFrecency::new(),
                now(),
            );

            assert_eq!(apps.len(), MAX_DISCOVERED_ROWS + 8);
            assert_eq!(discovered(&ranked).len(), MAX_DISCOVERED_ROWS);
            for verb in ["test.a", "test.b"] {
                assert!(ids(&ranked).contains(&verb), "{verb} was capped away");
            }
        }

        #[test]
        fn the_cap_keeps_the_best_ranked_applications_not_the_first_ones_found() {
            // Applied after the sort, so a heavily-used application is not dropped
            // because its name sorts late in `/Applications`.
            let dir = TempDir::new().unwrap();
            for n in 0..MAX_DISCOVERED_ROWS + 4 {
                bundle(dir.path(), &format!("Application {n:02}"), None);
            }
            let (apps, _) = catalog(&[dir.path()]);
            let frecency = InMemoryFrecency::new();
            // The alphabetically last one, which the walk finds last.
            let favourite = format!("app.application-{:02}", MAX_DISCOVERED_ROWS + 3);
            frecency.seed(
                &favourite,
                None,
                Usage {
                    count: 500,
                    last_used_at: now(),
                },
            );

            let ranked = rank_all(
                &registry_of(vec![]),
                apps.as_ref(),
                &ActionContext::global(),
                "app",
                &frecency,
                now(),
            );

            assert_eq!(ids(&ranked)[0], favourite, "{ranked:#?}");
            assert_eq!(ranked.len(), MAX_DISCOVERED_ROWS);
        }

        #[test]
        fn a_discovered_action_cannot_shadow_a_registered_id() {
            // `resolve` prefers the registry on the run path, so a duplicate row
            // would be a row that runs something other than what it describes.
            let dir = TempDir::new().unwrap();
            bundle(dir.path(), "Safari", None);
            let (apps, _) = catalog(&[dir.path()]);
            let registry = registry_of(vec![FakeAction::new("app.safari", "Safari the verb")
                .kind(ActionKind::Global)
                .arc()]);

            let ranked = rank_all(
                &registry,
                apps.as_ref(),
                &ActionContext::global(),
                "safari",
                &InMemoryFrecency::new(),
                now(),
            );

            assert_eq!(ids(&ranked), ["app.safari"]);
            assert_eq!(ranked[0].source, CandidateSource::Registry);
            assert_eq!(ranked[0].action.title(), "Safari the verb");
        }

        #[test]
        fn an_application_is_found_by_the_name_inside_its_plist_as_well_as_its_own() {
            // The case that makes the alias worth reading off disk at all: a
            // localised `CFBundleDisplayName` that shares no letters with the
            // filename Finder shows. Both are names the user may type, and `reason`
            // carries whichever matched so the panel can highlight inside it.
            let dir = TempDir::new().unwrap();
            bundle(dir.path(), "Photos", Some("Bilder"));
            let (apps, _) = catalog(&[dir.path()]);
            let rank_for = |filter: &str| {
                rank_all(
                    &registry_of(vec![]),
                    apps.as_ref(),
                    &ActionContext::global(),
                    filter,
                    &InMemoryFrecency::new(),
                    now(),
                )
            };

            let by_alias = rank_for("bilder");
            let by_name = rank_for("photos");

            assert_eq!(ids(&by_alias), ["app.photos"]);
            assert_eq!(by_alias[0].reason, "Bilder");
            assert_eq!(ids(&by_name), ["app.photos"]);
            assert_eq!(by_name[0].reason, "Photos");
        }

        #[test]
        fn application_frecency_lives_in_the_global_bucket_not_the_clips() {
            // `bucket_for` keys on the *action's* kind, and a launch is `Global`. How
            // often someone opens Slack has nothing to do with which clip happened
            // to be highlighted, and bucketing it per clip kind would split one
            // history across thirteen buckets and learn thirteen times slower.
            let dir = TempDir::new().unwrap();
            bundle(dir.path(), "Slack", None);
            let (apps, _) = catalog(&[dir.path()]);
            let frecency = InMemoryFrecency::new();
            frecency.seed(
                "app.slack",
                Some(ClipKind::Json),
                Usage {
                    count: 500,
                    last_used_at: now(),
                },
            );

            let ranked = rank_all(
                &registry_of(vec![]),
                apps.as_ref(),
                &ctx(ClipKind::Json, "{}"),
                "slack",
                &frecency,
                now(),
            );

            assert_eq!(
                ranked[0].frecency, 1.0,
                "a per-clip-kind usage row boosted a global action"
            );

            frecency.seed(
                "app.slack",
                None,
                Usage {
                    count: 500,
                    last_used_at: now(),
                },
            );
            let ranked = rank_all(
                &registry_of(vec![]),
                apps.as_ref(),
                &ctx(ClipKind::Json, "{}"),
                "slack",
                &frecency,
                now(),
            );

            assert!(ranked[0].frecency > 1.0, "{ranked:#?}");
        }

        #[test]
        fn a_descriptor_tells_the_panel_which_rows_are_applications() {
            // The panel renders an application differently from a verb, and it also
            // needs to know that a `discovered` row it narrowed away locally may
            // come back from Rust on the next keystroke — a source's membership
            // depends on the filter, which `appliesToKinds` cannot express.
            let dir = TempDir::new().unwrap();
            bundle(dir.path(), "Safari", None);
            let (apps, _) = catalog(&[dir.path()]);
            let registry = registry_of(vec![FakeAction::new("case.upper", "UPPERCASE").arc()]);

            let wire = rank_descriptors_all(
                &registry,
                apps.as_ref(),
                &ctx(ClipKind::Text, "hello"),
                "a",
                &InMemoryFrecency::new(),
                now(),
            );
            let json = serde_json::to_value(&wire).unwrap();

            let app = json
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row["id"] == "app.safari")
                .expect("no application row");
            assert_eq!(app["source"], "discovered");
            assert_eq!(app["kind"], "global");
            assert_eq!(app["needs"][0], "shell");
            assert_eq!(app["icon"], crate::actions::apps::ICON);

            let verb = json
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row["id"] == "case.upper")
                .expect("no verb row");
            assert_eq!(verb["source"], "registry");
        }

        #[test]
        fn the_catalog_fetch_carries_no_applications() {
            // `catalog_descriptors` is the panel's fetch-once-on-open call. Several
            // hundred applications in it would be a six-figure payload per open,
            // would hand the launcher's ordering to the front-end re-ranker, and
            // would be stale the moment something was installed. It takes no source
            // at all, which is the strongest form of this assertion; what is checked
            // here is that every row it does return says so.
            let registry = registry_of(vec![FakeAction::new("case.upper", "UPPERCASE").arc()]);

            let wire = catalog_descriptors(&registry, &InMemoryFrecency::new(), now());

            assert!(wire
                .iter()
                .all(|row| row.source == CandidateSource::Registry));
            assert!(!wire.iter().any(|row| row.id.starts_with("app.")));
        }
    }
}
