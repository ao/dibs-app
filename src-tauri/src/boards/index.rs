//! Which clips are on a live board, held in memory.
//!
//! For "Remove from board…": an action's `applies_to` must do no I/O (`actions::Action`), and
//! asking the database on every rank would put the store's lock on the palette's path. The set is
//! the **ids** of the clips on a live board, read whole after every board write
//! ([`BoardIndex::refresh`]) — at most `MAX_BOARDS × MAX_CLIPS_PER_BOARD` strings, and in practice a
//! few hundred.
//!
//! Keyed by id rather than by the hash a membership is keyed by, so the three writes that move
//! memberships without a board command cannot make it stale (`store::boards::boarded_clip_ids`):
//! a re-key keeps the clip's id, and after Erase everything or the delete window's purge the same
//! text copied again is a new id on no board. What still needs a refresh is a membership made
//! outside this panel — sync's, in phase 2 — which `store::boards::apply_synced`'s caller does —
//! and a re-copy of a held clip, which comes back with its id and on no board ([`BoardIndex::after_copy`]).

use std::collections::HashSet;
use std::sync::RwLock;

use crate::contracts::Clip;
use crate::store::{boards, Store};

#[derive(Debug, Default)]
pub struct BoardIndex {
    ids: RwLock<HashSet<String>>,
}

impl BoardIndex {
    pub fn new() -> Self {
        Self::default()
    }

    /// Read the set again. A failure keeps the old set and is logged: the cost is a verb offered or
    /// withheld wrongly until the next write, never a lost clip.
    pub fn refresh(&self, store: &Store) {
        match boards::boarded_clip_ids(store) {
            Ok(set) => *self.ids.write().unwrap_or_else(|p| p.into_inner()) = set,
            Err(e) => tracing::warn!("could not read which clips are on boards: {e}"),
        }
    }

    /// Whether `clip` is on a live board.
    pub fn holds(&self, clip: &Clip) -> bool {
        self.ids.read().unwrap_or_else(|p| p.into_inner()).contains(&clip.id)
    }

    /// For tests: the set of clip ids, as given.
    pub fn with(ids: impl IntoIterator<Item = String>) -> Self {
        Self { ids: RwLock::new(ids.into_iter().collect()) }
    }

    /// A copy just stored `clip`: when the set still names it, read the set again (final hunt 040
    /// #13). A clip deleted from the history keeps its board memberships while it is held, for ⌘Z;
    /// copied again instead, it comes back with the same id on no board (`trash::revive` drops the
    /// memberships by SQL), and the set read at the last board write went on offering "Remove from
    /// board…" and "Delete from history" for it. A brand-new copy has a new id the set cannot hold,
    /// so an ordinary copy costs one lookup in memory and no read.
    pub fn after_copy(&self, store: &Store, clip: &Clip) {
        if self.holds(clip) {
            self.refresh(store);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::{ClipKind, ClipSource};
    use crate::store::clips::{self, FlavorBytes, NewClip, NewFlavor};
    use crate::store::trash;

    #[test]
    fn a_re_copy_of_a_deleted_board_clip_is_on_no_board_and_the_index_says_so() {
        // Final hunt 040 #13: a clip deleted from the history keeps its board membership while it
        // waits in the window (⌘Z puts it back on the board). Copied again instead, it comes back
        // with the same id and on no board (`trash::revive`, by SQL) — and the index, read at the
        // last board write, still named it: ⌘K offered "Remove from board…" and "Delete from
        // history" on a clip no board holds.
        let s = Store::open_in_memory().unwrap();
        let text = "shared text";
        let clip = clips::insert(
            &s,
            &NewClip {
                id: clips::new_id(),
                kind: ClipKind::Text,
                hash: "h-shared".into(),
                preview_text: text.into(),
                source: ClipSource { bundle_id: None, app_name: None },
                meta: serde_json::json!({}),
                flavors: vec![NewFlavor { uti: "public.utf8-plain-text".into(), bytes: FlavorBytes::Inline(text.as_bytes().to_vec()) }],
                copied_at: "2026-10-30T10:00:00Z".into(),
            },
        )
        .unwrap();
        let board = boards::create(&s, "Rec").unwrap();
        boards::add(&s, &board.id, std::slice::from_ref(&clip.id)).unwrap();
        clips::delete(&s, &clip.id).unwrap();
        let index = BoardIndex::new();
        index.refresh(&s);
        assert!(index.holds(&clip), "the premise: held, the clip keeps its place on Rec for ⌘Z");

        let again = trash::revive(&s, "h-shared", "2026-10-30T10:05:00Z", 7, std::time::SystemTime::now())
            .unwrap()
            .expect("the re-copy brings the held clip back");
        assert_eq!(again.id, clip.id, "the same row, so the index's id still matches it");
        index.after_copy(&s, &again);

        assert!(!index.holds(&again), "the index still puts the re-copied clip on a board");
        // And a copy of something on a live board keeps it there: only a stale entry is read again.
        let other = boards::create(&s, "Other").unwrap();
        boards::add(&s, &other.id, std::slice::from_ref(&again.id)).unwrap();
        index.refresh(&s);
        index.after_copy(&s, &again);
        assert!(index.holds(&again));
    }
}
