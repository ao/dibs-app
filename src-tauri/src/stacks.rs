//! Stacks — mark a set of clips, then spend it (spec §9).
//!
//! This is Maccy #239 (31 👍, "paste/delete multiple items", reported by a user
//! filling separate address fields from separate sources) and #582 ("cycle
//! clipboard items with one hotkey") answered by one mechanism instead of two
//! features.
//!
//! ## The machine
//!
//! ```text
//!            Mark                 DrainNext
//!   Idle ───────────▶ Marking ───────────────▶ Draining
//!    ▲                  │                         │
//!    │  Clear / Join /  │                         │ last item pasted
//!    └──────────────────┴─────────────────────────┘
//! ```
//!
//! - **`⇥` marks.** A toggle, not an append-only mark: correcting a mistake has
//!   to cost the same keystroke that made it, or the only way out is to clear
//!   the whole stack and start again.
//! - **`⌥⌘V` joins with a separator** and spends the stack in one go.
//! - **`⌘⇧V` pastes the next item** and advances the cursor.
//!
//! ## Why `⌘⇧V` and not `⌘V`
//!
//! Draining deliberately does **not** grab `⌘V` globally. Intercepting the
//! system paste key app-wide is invasive and fails in ways users blame on the
//! OS — a stuck stack would make every paste in every app produce the wrong
//! text, and the user has no reason to suspect the clipboard manager they
//! installed a week ago. One extra modifier buys never being the reason
//! someone's `⌘V` feels broken. Do not "improve" this by taking `⌘V`.
//!
//! ## Purity
//!
//! Nothing here touches the pasteboard, the store, or the settings file. A
//! transition takes a state and an event and returns the next state plus a
//! [`StackEffect`] describing what the caller should *do* — so every rule below
//! is a table-driven unit test rather than an integration test with a real
//! pasteboard in it. The IPC layer owns the doing; this module owns the deciding.

use serde::{Deserialize, Serialize};
use std::sync::Mutex;

/// A clip's `id` (uuidv7, per the frozen `Clip` contract). Stacks store ids
/// rather than text: a marked clip can be edited or re-copied between being
/// marked and being pasted, and the paste must reflect what the clip *is*, not
/// what it was when the user pressed `⇥`.
pub type ClipId = String;

/// The separator `⌥⌘V` joins with when the user has not configured one.
///
/// A newline, because the reported use case is filling several fields from one
/// join and a newline is what a multi-line paste target expects. Comma-space is
/// the obvious alternative and is a `stacks.joinSeparator` edit away.
pub const DEFAULT_JOIN_SEPARATOR: &str = "\n";

/// The settings key holding the join separator.
///
/// Named here so the UI, the command layer and this module cannot disagree
/// about it. **Not yet declared in `settings/schema.rs`** — the orchestrator
/// appends it (see the stream report); until then callers fall back to
/// [`DEFAULT_JOIN_SEPARATOR`].
pub const JOIN_SEPARATOR_SETTING_KEY: &str = "stacks.joinSeparator";

/// Which of the three states the stack is in, without its contents.
///
/// The UI needs the phase for its hint bar far more often than it needs the
/// item list, and a phase that is derived from the state rather than stored
/// alongside it cannot fall out of sync with it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Phase {
    Idle,
    Marking,
    Draining,
}

/// The stack, as a state machine.
///
/// Illegal states are unrepresentable *by construction*: every value is built
/// through [`StackState::marking`] or [`StackState::draining`], which collapse
/// to [`StackState::Idle`] rather than producing a `Marking` with nothing in it
/// or a `Draining` whose cursor has run off the end. That is why no code below
/// has to ask "but what if the list is empty".
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "phase", rename_all = "camelCase")]
pub enum StackState {
    /// Nothing marked. `⌘⇧V` and `⌥⌘V` do nothing at all here — see
    /// [`StackEffect::Nothing`].
    #[default]
    Idle,
    /// One or more clips marked, in the order they were marked. Never empty.
    Marking { items: Vec<ClipId> },
    /// Draining a marked set. `next` is the index of the item `⌘⇧V` will paste,
    /// and is always a valid index into `items`.
    Draining { items: Vec<ClipId>, next: usize },
}

/// What the caller should do about a transition.
///
/// Deliberately descriptive rather than imperative-with-side-effects: the IPC
/// layer decides whether `Paste` means "write the pasteboard and synthesise ⌘V"
/// or "copy only" (`behavior.pasteAutomatically`), and a pure state machine has
/// no business knowing which.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum StackEffect {
    /// The event did not apply. Not an error: `⌘⇧V` with nothing marked is a
    /// key the user pressed for a stack that does not exist yet, and the honest
    /// response is to do nothing rather than to invent a paste.
    Nothing,
    /// `id` joined the stack at 1-based `position` — the badge a row shows.
    Marked { id: ClipId, position: usize },
    /// `id` left the stack (`⇥` again, or the clip was deleted).
    Unmarked { id: ClipId },
    /// Paste this one clip. `remaining` is how many are still pending after it,
    /// so the UI can say "3 left" without recomputing from the state.
    Paste { id: ClipId, remaining: usize },
    /// Fetch these clips' text, in this order, join with `separator`, paste the
    /// result. The stack is spent afterwards.
    Join {
        ids: Vec<ClipId>,
        separator: String,
    },
    /// The stack was abandoned. `was` is how many items went with it — the
    /// number a confirmation toast needs.
    Cleared { was: usize },
}

/// Something the user (or the store) did to the stack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StackEvent {
    /// `⇥` — toggle this clip's mark.
    Mark(ClipId),
    /// `⌥⌘V` — join everything still pending and spend the stack.
    Join { separator: String },
    /// `⌘⇧V` — paste the next pending item.
    DrainNext,
    /// Esc, or the tray's "clear stack".
    Clear,
    /// The clip is gone from the history, so it can never be pasted. Distinct
    /// from `Mark`: this removes *every* occurrence and never appends one.
    Forget(ClipId),
}

impl StackState {
    /// `Marking`, or `Idle` when nothing is left to mark.
    fn marking(items: Vec<ClipId>) -> Self {
        if items.is_empty() {
            StackState::Idle
        } else {
            StackState::Marking { items }
        }
    }

    /// `Draining`, or `Idle` once the cursor has passed the last item.
    ///
    /// This is the single place the "drain finished" transition happens, which
    /// is why both "pasted the last item" and "deleted the last pending item"
    /// end up in `Idle` without either code path saying so.
    fn draining(items: Vec<ClipId>, next: usize) -> Self {
        if next >= items.len() {
            StackState::Idle
        } else {
            StackState::Draining { items, next }
        }
    }

    pub fn phase(&self) -> Phase {
        match self {
            StackState::Idle => Phase::Idle,
            StackState::Marking { .. } => Phase::Marking,
            StackState::Draining { .. } => Phase::Draining,
        }
    }

    /// Every id in the stack, drained ones included.
    pub fn items(&self) -> &[ClipId] {
        match self {
            StackState::Idle => &[],
            StackState::Marking { items } => items,
            StackState::Draining { items, .. } => items,
        }
    }

    /// The ids `⌘⇧V` has not pasted yet, in the order it will paste them.
    ///
    /// What the UI counts, and what `⌥⌘V` joins. Already-drained items are
    /// history: they have landed in some text field and joining them again
    /// would duplicate what the user can already see.
    pub fn pending(&self) -> &[ClipId] {
        match self {
            StackState::Idle => &[],
            StackState::Marking { items } => items,
            StackState::Draining { items, next } => &items[*next..],
        }
    }

    pub fn is_empty(&self) -> bool {
        self.pending().is_empty()
    }

    /// 1-based position of a clip among the pending items — the number a
    /// clipboard row draws in its badge. `None` when the clip is not pending
    /// (never marked, or already drained).
    pub fn position_of(&self, id: &str) -> Option<usize> {
        self.pending().iter().position(|i| i == id).map(|i| i + 1)
    }

    /// Apply an event. Consumes the state and returns the next one, so a caller
    /// cannot accidentally keep using the old value.
    pub fn apply(self, event: StackEvent) -> (StackState, StackEffect) {
        match event {
            StackEvent::Mark(id) => self.mark(id),
            StackEvent::DrainNext => self.drain_next(),
            StackEvent::Join { separator } => self.join(separator),
            StackEvent::Clear => {
                let was = self.pending().len();
                (StackState::Idle, StackEffect::Cleared { was })
            }
            StackEvent::Forget(id) => self.forget(&id),
        }
    }

    fn mark(self, id: ClipId) -> (StackState, StackEffect) {
        match self {
            StackState::Idle => (
                StackState::marking(vec![id.clone()]),
                StackEffect::Marked { id, position: 1 },
            ),

            StackState::Marking { mut items } => match items.iter().position(|i| *i == id) {
                // Already marked → `⇥` unmarks it. Undoing a mark must cost the
                // same keystroke that made it.
                Some(at) => {
                    items.remove(at);
                    (StackState::marking(items), StackEffect::Unmarked { id })
                }
                None => {
                    items.push(id.clone());
                    let position = items.len();
                    (StackState::marking(items), StackEffect::Marked { id, position })
                }
            },

            StackState::Draining { mut items, next } => {
                // Only the *pending* tail is toggleable. An id that appears
                // solely in the drained head has already been pasted, so `⇥`
                // means "queue it again" — which is how you paste the same clip
                // into two fields without re-finding it.
                match items[next..].iter().position(|i| *i == id) {
                    Some(offset) => {
                        items.remove(next + offset);
                        (
                            StackState::draining(items, next),
                            StackEffect::Unmarked { id },
                        )
                    }
                    None => {
                        items.push(id.clone());
                        let position = items.len() - next;
                        (
                            StackState::draining(items, next),
                            StackEffect::Marked { id, position },
                        )
                    }
                }
            }
        }
    }

    fn drain_next(self) -> (StackState, StackEffect) {
        match self {
            // A paste key that invents content when no stack exists is worse
            // than one that does nothing: the user would have to guess what it
            // just pasted.
            StackState::Idle => (StackState::Idle, StackEffect::Nothing),

            // First `⌘⇧V` is the Marking → Draining edge. The set is frozen at
            // this point only in the sense that the cursor starts moving; `⇥`
            // can still add to the tail (see `mark`).
            StackState::Marking { items } => {
                let id = items[0].clone();
                let remaining = items.len() - 1;
                (
                    StackState::draining(items, 1),
                    StackEffect::Paste { id, remaining },
                )
            }

            StackState::Draining { items, next } => {
                let id = items[next].clone();
                let remaining = items.len() - next - 1;
                (
                    StackState::draining(items, next + 1),
                    StackEffect::Paste { id, remaining },
                )
            }
        }
    }

    fn join(self, separator: String) -> (StackState, StackEffect) {
        let ids: Vec<ClipId> = self.pending().to_vec();
        if ids.is_empty() {
            return (StackState::Idle, StackEffect::Nothing);
        }
        // Joining spends the whole stack: it is the "all at once" verb, and
        // leaving the marks behind would make the next `⌘⇧V` paste text the
        // user has already pasted.
        (StackState::Idle, StackEffect::Join { ids, separator })
    }

    fn forget(self, id: &str) -> (StackState, StackEffect) {
        if !self.items().iter().any(|i| i == id) {
            return (self, StackEffect::Nothing);
        }

        match self {
            StackState::Idle => (StackState::Idle, StackEffect::Nothing),

            StackState::Marking { mut items } => {
                items.retain(|i| i != id);
                (
                    StackState::marking(items),
                    StackEffect::Unmarked { id: id.to_string() },
                )
            }

            StackState::Draining { items, next } => {
                // Removing an item from the drained head shifts every later
                // index down, so the cursor moves with it. Without this, one
                // deletion mid-drain silently re-pastes an item or skips one.
                let removed_before_cursor = items[..next].iter().filter(|i| *i == id).count();
                let kept: Vec<ClipId> = items.into_iter().filter(|i| i != id).collect();
                (
                    StackState::draining(kept, next - removed_before_cursor),
                    StackEffect::Unmarked { id: id.to_string() },
                )
            }
        }
    }
}

/// Join clip texts for `⌥⌘V`.
///
/// Empty texts are dropped rather than joined, because a clip whose flavor
/// failed to load would otherwise contribute a doubled separator — a blank line
/// in the middle of a joined address, which reads as a bug in the paste rather
/// than a missing clip.
pub fn join_texts(texts: &[String], separator: &str) -> String {
    texts
        .iter()
        .filter(|t| !t.is_empty())
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(separator)
}

/// Read a separator out of a settings value.
///
/// `SettingKind::Text` is a single-line field, so a user who wants a newline
/// can only type the two characters `\` and `n`. Interpreting the usual escapes
/// is what makes "one per line" expressible at all; an unknown escape keeps its
/// backslash so a literal `\d` in a separator survives.
pub fn unescape_separator(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('\\') => out.push('\\'),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            // Trailing lone backslash: keep it rather than eat it.
            None => out.push('\\'),
        }
    }
    out
}

/// The live stack, for `app.manage()`.
///
/// A thin lock around [`StackState`] — every decision still happens in the pure
/// machine above, so this type has no behaviour of its own to test beyond
/// "it hands the event to the state and keeps the answer".
#[derive(Debug, Default)]
pub struct Stacks {
    state: Mutex<StackState>,
}

impl Stacks {
    pub fn new() -> Self {
        Self::default()
    }

    /// A snapshot for the UI.
    pub fn state(&self) -> StackState {
        self.state.lock().expect("stack mutex poisoned").clone()
    }

    /// Apply an event and return the new state alongside what to do about it.
    ///
    /// The lock is released before the caller acts on the effect: pasting
    /// synthesises a keystroke and can take milliseconds, and holding the stack
    /// lock across it would block the UI's own `state()` read.
    pub fn apply(&self, event: StackEvent) -> (StackState, StackEffect) {
        let mut guard = self.state.lock().expect("stack mutex poisoned");
        let (next, effect) = std::mem::take(&mut *guard).apply(event);
        *guard = next.clone();
        (next, effect)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(state: &StackState) -> Vec<&str> {
        state.items().iter().map(String::as_str).collect()
    }

    fn pending(state: &StackState) -> Vec<&str> {
        state.pending().iter().map(String::as_str).collect()
    }

    /// Mark a sequence of clips and return where that leaves the stack.
    fn marked(sequence: &[&str]) -> StackState {
        sequence.iter().fold(StackState::Idle, |state, id| {
            state.apply(StackEvent::Mark((*id).into())).0
        })
    }

    fn mark(state: StackState, id: &str) -> (StackState, StackEffect) {
        state.apply(StackEvent::Mark(id.into()))
    }

    fn drain(state: StackState) -> (StackState, StackEffect) {
        state.apply(StackEvent::DrainNext)
    }

    // ── Idle ──────────────────────────────────────────────────────────────

    #[test]
    fn a_fresh_stack_is_idle_and_empty() {
        let state = StackState::default();
        assert_eq!(state.phase(), Phase::Idle);
        assert!(state.is_empty());
        assert_eq!(state.position_of("anything"), None);
    }

    #[test]
    fn draining_an_idle_stack_does_nothing_rather_than_pasting_something() {
        // ⌘⇧V with nothing marked must not invent a paste. The user would have
        // no way to know what landed, and this key is deliberately *not* ⌘V
        // precisely so it can be inert when there is no stack.
        let (state, effect) = drain(StackState::Idle);
        assert_eq!(state, StackState::Idle);
        assert_eq!(effect, StackEffect::Nothing);
    }

    #[test]
    fn joining_an_idle_stack_does_nothing() {
        let (state, effect) = StackState::Idle.apply(StackEvent::Join { separator: ", ".into() });
        assert_eq!(state, StackState::Idle);
        assert_eq!(effect, StackEffect::Nothing);
    }

    // ── Marking ───────────────────────────────────────────────────────────

    #[test]
    fn the_first_mark_moves_idle_to_marking() {
        let (state, effect) = mark(StackState::Idle, "a");
        assert_eq!(state.phase(), Phase::Marking);
        assert_eq!(pending(&state), ["a"]);
        assert_eq!(
            effect,
            StackEffect::Marked {
                id: "a".into(),
                position: 1
            }
        );
    }

    #[test]
    fn marks_keep_the_order_they_were_made_in() {
        // Mark order is the paste order — the reported use case is filling
        // address fields in sequence (Maccy #239), so a set would be useless.
        let state = marked(&["c", "a", "b"]);
        assert_eq!(pending(&state), ["c", "a", "b"]);
        assert_eq!(state.position_of("a"), Some(2));
    }

    #[test]
    fn marking_an_already_marked_clip_unmarks_it() {
        let (state, effect) = mark(marked(&["a", "b", "c"]), "b");
        assert_eq!(pending(&state), ["a", "c"]);
        assert_eq!(effect, StackEffect::Unmarked { id: "b".into() });
        // The badge numbers renumber, so the row that was 3rd becomes 2nd.
        assert_eq!(state.position_of("c"), Some(2));
    }

    #[test]
    fn unmarking_the_last_clip_returns_to_idle_rather_than_an_empty_marking() {
        // An empty `Marking` would render a stack bar with nothing in it and
        // leave ⌘⇧V armed with no items. It is unrepresentable instead.
        let (state, _) = mark(marked(&["a"]), "a");
        assert_eq!(state, StackState::Idle);
        assert_eq!(state.phase(), Phase::Idle);
    }

    // ── Draining ──────────────────────────────────────────────────────────

    #[test]
    fn the_first_drain_pastes_the_first_marked_clip_and_enters_draining() {
        let (state, effect) = drain(marked(&["a", "b", "c"]));
        assert_eq!(state.phase(), Phase::Draining);
        assert_eq!(
            effect,
            StackEffect::Paste {
                id: "a".into(),
                remaining: 2
            }
        );
        // `a` has been spent, so it is no longer pending — but it stays in
        // `items`, which is what lets the UI grey it out instead of dropping it.
        assert_eq!(pending(&state), ["b", "c"]);
        assert_eq!(ids(&state), ["a", "b", "c"]);
        assert_eq!(state.position_of("a"), None);
    }

    #[test]
    fn each_drain_advances_one_item() {
        let (state, _) = drain(marked(&["a", "b", "c"]));
        let (state, second) = drain(state);
        assert_eq!(
            second,
            StackEffect::Paste {
                id: "b".into(),
                remaining: 1
            }
        );
        assert_eq!(pending(&state), ["c"]);
    }

    #[test]
    fn draining_the_last_item_returns_to_idle() {
        // The stack empties itself. Requiring an explicit clear would leave a
        // spent stack armed, and the next ⌘⇧V would be a mystery paste.
        let state = marked(&["a", "b"]);
        let (state, _) = drain(state);
        let (state, last) = drain(state);
        assert_eq!(
            last,
            StackEffect::Paste {
                id: "b".into(),
                remaining: 0
            }
        );
        assert_eq!(state, StackState::Idle);
    }

    #[test]
    fn marking_during_a_drain_appends_to_the_queue() {
        // Noticing a fourth field halfway through must not mean starting over.
        let (state, _) = drain(marked(&["a", "b", "c"]));
        let (state, effect) = mark(state, "d");
        assert_eq!(state.phase(), Phase::Draining);
        assert_eq!(pending(&state), ["b", "c", "d"]);
        assert_eq!(
            effect,
            StackEffect::Marked {
                id: "d".into(),
                position: 3
            }
        );
    }

    #[test]
    fn marking_a_still_pending_clip_during_a_drain_unmarks_it() {
        let (state, _) = drain(marked(&["a", "b", "c"]));
        let (state, effect) = mark(state, "c");
        assert_eq!(effect, StackEffect::Unmarked { id: "c".into() });
        assert_eq!(pending(&state), ["b"]);
    }

    #[test]
    fn marking_an_already_drained_clip_queues_it_again() {
        // `a` has been pasted, so ⇥ on it cannot mean "unmark": there is
        // nothing left to unmark. It means "I need that one again" — which is
        // how the same clip reaches two fields without being re-found.
        let (state, _) = drain(marked(&["a", "b"]));
        let (state, effect) = mark(state, "a");
        assert_eq!(
            effect,
            StackEffect::Marked {
                id: "a".into(),
                position: 2
            }
        );
        assert_eq!(pending(&state), ["b", "a"]);

        let (state, _) = drain(state);
        let (_, second) = drain(state);
        assert_eq!(
            second,
            StackEffect::Paste {
                id: "a".into(),
                remaining: 0
            }
        );
    }

    #[test]
    fn unmarking_the_only_pending_item_mid_drain_ends_the_drain() {
        let (state, _) = drain(marked(&["a", "b"]));
        let (state, _) = mark(state, "b");
        assert_eq!(state, StackState::Idle);
    }

    // ── Join ──────────────────────────────────────────────────────────────

    #[test]
    fn joining_from_marking_spends_the_whole_stack() {
        let (state, effect) = marked(&["a", "b", "c"]).apply(StackEvent::Join {
            separator: ", ".into(),
        });
        assert_eq!(
            effect,
            StackEffect::Join {
                ids: vec!["a".into(), "b".into(), "c".into()],
                separator: ", ".into()
            }
        );
        // Spent, not merely pasted: leaving the marks would arm ⌘⇧V with text
        // the user has just finished pasting.
        assert_eq!(state, StackState::Idle);
    }

    #[test]
    fn joining_mid_drain_joins_only_what_has_not_been_pasted_yet() {
        // The drained items already landed in a text field. Including them
        // again would duplicate what the user can see on screen.
        let (state, _) = drain(marked(&["a", "b", "c"]));
        let (state, effect) = state.apply(StackEvent::Join {
            separator: "\n".into(),
        });
        assert_eq!(
            effect,
            StackEffect::Join {
                ids: vec!["b".into(), "c".into()],
                separator: "\n".into()
            }
        );
        assert_eq!(state, StackState::Idle);
    }

    // ── Clear ─────────────────────────────────────────────────────────────

    #[test]
    fn clearing_reports_how_many_pending_items_were_abandoned() {
        let (state, effect) = marked(&["a", "b"]).apply(StackEvent::Clear);
        assert_eq!(state, StackState::Idle);
        assert_eq!(effect, StackEffect::Cleared { was: 2 });
    }

    #[test]
    fn clearing_mid_drain_counts_only_the_unpasted_remainder() {
        let (state, _) = drain(marked(&["a", "b", "c"]));
        let (_, effect) = state.apply(StackEvent::Clear);
        assert_eq!(effect, StackEffect::Cleared { was: 2 });
    }

    #[test]
    fn clearing_an_idle_stack_is_harmless() {
        let (state, effect) = StackState::Idle.apply(StackEvent::Clear);
        assert_eq!(state, StackState::Idle);
        assert_eq!(effect, StackEffect::Cleared { was: 0 });
    }

    // ── Forget (the clip was deleted) ──────────────────────────────────────

    #[test]
    fn forgetting_an_unknown_clip_changes_nothing() {
        let before = marked(&["a", "b"]);
        let (after, effect) = before.clone().apply(StackEvent::Forget("zz".into()));
        assert_eq!(after, before);
        assert_eq!(effect, StackEffect::Nothing);
    }

    #[test]
    fn forgetting_a_marked_clip_drops_it_from_the_stack() {
        // `clip:removed` has to reach the stack, or ⌘⇧V eventually tries to
        // paste a clip that is not in the database and the drain dies with an
        // error the user cannot explain.
        let (state, effect) = marked(&["a", "b", "c"]).apply(StackEvent::Forget("b".into()));
        assert_eq!(pending(&state), ["a", "c"]);
        assert_eq!(effect, StackEffect::Unmarked { id: "b".into() });
    }

    #[test]
    fn forgetting_a_drained_clip_keeps_the_cursor_on_the_same_pending_item() {
        // This is the subtle one. Deleting an item *before* the cursor shifts
        // every later index down by one; a cursor left where it was would skip
        // the next pending clip entirely.
        let state = marked(&["a", "b", "c"]);
        let (state, _) = drain(state); // pasted `a`, cursor at `b`
        let (state, _) = state.apply(StackEvent::Forget("a".into()));
        assert_eq!(ids(&state), ["b", "c"]);
        assert_eq!(pending(&state), ["b", "c"]);

        let (_, effect) = drain(state);
        assert_eq!(
            effect,
            StackEffect::Paste {
                id: "b".into(),
                remaining: 1
            }
        );
    }

    #[test]
    fn forgetting_the_last_pending_clip_ends_the_drain() {
        let (state, _) = drain(marked(&["a", "b"]));
        let (state, _) = state.apply(StackEvent::Forget("b".into()));
        assert_eq!(state, StackState::Idle);
    }

    #[test]
    fn forgetting_a_requeued_clip_removes_every_occurrence() {
        // `a` is both drained and pending after a requeue. A delete must not
        // leave the pending copy behind.
        let (state, _) = drain(marked(&["a", "b"]));
        let (state, _) = mark(state, "a"); // items: a, b, a — cursor at `b`
        assert_eq!(ids(&state), ["a", "b", "a"]);

        let (state, _) = state.apply(StackEvent::Forget("a".into()));
        assert_eq!(ids(&state), ["b"]);
        assert_eq!(pending(&state), ["b"]);
    }

    // ── Joining text ──────────────────────────────────────────────────────

    #[test]
    fn join_texts_uses_the_separator_between_items_only() {
        assert_eq!(join_texts(&["a".into(), "b".into()], ", "), "a, b");
        assert_eq!(join_texts(&["only".into()], ", "), "only");
        assert_eq!(join_texts(&[], ", "), "");
    }

    #[test]
    fn join_texts_skips_empty_clips_rather_than_doubling_the_separator() {
        // A clip whose flavor failed to load would otherwise show up as a blank
        // line in the middle of a joined address — indistinguishable from a
        // formatting bug.
        assert_eq!(
            join_texts(&["a".into(), String::new(), "b".into()], "\n"),
            "a\nb"
        );
    }

    #[test]
    fn a_separator_setting_can_express_a_newline() {
        assert_eq!(unescape_separator("\\n"), "\n");
        assert_eq!(unescape_separator(", "), ", ");
        assert_eq!(unescape_separator("\\t"), "\t");
        assert_eq!(unescape_separator("a\\\\b"), "a\\b");
        // An escape we do not know keeps its backslash rather than vanishing.
        assert_eq!(unescape_separator("\\d"), "\\d");
        assert_eq!(unescape_separator("trailing\\"), "trailing\\");
        assert_eq!(unescape_separator(DEFAULT_JOIN_SEPARATOR), "\n");
    }

    // ── The wire shape ────────────────────────────────────────────────────

    #[test]
    fn the_serialized_state_is_the_shape_the_ui_reads() {
        // `StackState` has no ts-rs binding: it is not a §5 frozen contract, so
        // the TypeScript mirror in src/surfaces/actions/types.ts is hand-written.
        // This test is what stops the two from drifting — change the shape here
        // and this assertion, not a runtime `undefined` in the panel, tells you.
        let (state, _) = drain(marked(&["a", "b"]));
        assert_eq!(
            serde_json::to_string(&state).unwrap(),
            r#"{"phase":"draining","items":["a","b"],"next":1}"#
        );

        assert_eq!(
            serde_json::to_string(&StackState::Idle).unwrap(),
            r#"{"phase":"idle"}"#
        );

        assert_eq!(
            serde_json::to_string(&marked(&["a"])).unwrap(),
            r#"{"phase":"marking","items":["a"]}"#
        );
    }

    #[test]
    fn the_serialized_effect_is_the_shape_the_ui_reads() {
        assert_eq!(
            serde_json::to_string(&StackEffect::Paste {
                id: "a".into(),
                remaining: 2
            })
            .unwrap(),
            r#"{"type":"paste","id":"a","remaining":2}"#
        );
        assert_eq!(
            serde_json::to_string(&StackEffect::Nothing).unwrap(),
            r#"{"type":"nothing"}"#
        );
        assert_eq!(
            serde_json::to_string(&StackEffect::Join {
                ids: vec!["a".into()],
                separator: "\n".into()
            })
            .unwrap(),
            r#"{"type":"join","ids":["a"],"separator":"\n"}"#
        );
    }

    #[test]
    fn a_state_survives_a_round_trip() {
        let (state, _) = drain(marked(&["a", "b", "c"]));
        let json = serde_json::to_string(&state).unwrap();
        let back: StackState = serde_json::from_str(&json).unwrap();
        assert_eq!(back, state);
    }

    // ── The managed handle ────────────────────────────────────────────────

    #[test]
    fn the_handle_keeps_the_state_between_calls() {
        let stacks = Stacks::new();
        assert_eq!(stacks.state(), StackState::Idle);

        stacks.apply(StackEvent::Mark("a".into()));
        let (state, effect) = stacks.apply(StackEvent::Mark("b".into()));

        assert_eq!(
            effect,
            StackEffect::Marked {
                id: "b".into(),
                position: 2
            }
        );
        assert_eq!(state, stacks.state());
        assert_eq!(stacks.state().pending().len(), 2);
    }

    #[test]
    fn the_handle_returns_the_state_that_the_effect_belongs_to() {
        // The command layer returns both to the UI in one reply, so a state
        // that lagged its effect by one event would draw a stack bar that
        // disagreed with the toast beside it.
        let stacks = Stacks::new();
        stacks.apply(StackEvent::Mark("a".into()));
        let (state, effect) = stacks.apply(StackEvent::DrainNext);
        assert_eq!(
            effect,
            StackEffect::Paste {
                id: "a".into(),
                remaining: 0
            }
        );
        assert_eq!(state, StackState::Idle);
        assert_eq!(stacks.state(), StackState::Idle);
    }
}
