//! "Add to board…", "Remove from board…" and "Delete from history": a clip's verbs, by → and by ⌘K
//! (design §3.5).
//!
//! Each names a view rather than writing, as the Obsidian verbs do (`actions::obsidian`): the board
//! is chosen in a sheet over the panel (`boards/BoardPicker.tsx`), and the write is `board_add` /
//! `board_remove` by clip id. None reads a clip's contents, so all are offered on a hidden clip —
//! as pinning and naming are — and the census has no row for them.
//!
//! **"Delete from history"** is for a clip on a board, where ⌥⌫ takes it off the board and leaves
//! it in the history (design §11, question 1): the panel deletes it the way ⌥⌫ deletes one in All
//! (`delete_clip`), so its toast offers ⌘Z, and a hidden clip is erased at once and says so.

use std::sync::Arc;

use async_trait::async_trait;

use super::index::BoardIndex;
use crate::actions::{Action, ActionContext, ActionError, Result};
use crate::contracts::{ActionKind, ActionResult, Clip};

/// The view "Add to board…" opens.
pub const ADD_VIEW: &str = "boards:add";
/// The view "Remove from board…" opens.
pub const REMOVE_VIEW: &str = "boards:remove";
/// The view "Delete from history" names: the panel's own delete, with its ⌘Z.
pub const DELETE_VIEW: &str = "boards:deleteFromHistory";

const ADD_ID: &str = "board.add";
const REMOVE_ID: &str = "board.remove";
const DELETE_ID: &str = "board.deleteFromHistory";

/// Every verb's id, for the tables that account for the registry.
pub fn ids() -> impl Iterator<Item = &'static str> {
    [ADD_ID, REMOVE_ID, DELETE_ID].into_iter()
}

pub fn all(index: Arc<BoardIndex>) -> Vec<Arc<dyn Action>> {
    vec![Arc::new(AddToBoard), Arc::new(RemoveFromBoard { index: Arc::clone(&index) }), Arc::new(DeleteFromHistory { index })]
}

pub struct AddToBoard;

#[async_trait]
impl Action for AddToBoard {
    fn id(&self) -> &str {
        ADD_ID
    }

    fn title(&self) -> &str {
        "Add to board…"
    }

    fn keywords(&self) -> Vec<&str> {
        vec!["board", "boards", "pinboard", "collection", "folder", "group", "keep", "save", "organise", "organize", "file"]
    }

    fn icon(&self) -> Option<&str> {
        Some("🗂")
    }

    fn kind(&self) -> ActionKind {
        ActionKind::Clip
    }

    async fn run(&self, ctx: &ActionContext) -> Result<ActionResult> {
        ctx.clip().ok_or(ActionError::MissingNoun { id: ADD_ID.to_owned(), needs: "a selected clip" })?;
        Ok(ActionResult::Reveal { view: ADD_VIEW.to_owned() })
    }
}

pub struct RemoveFromBoard {
    index: Arc<BoardIndex>,
}

#[async_trait]
impl Action for RemoveFromBoard {
    fn id(&self) -> &str {
        REMOVE_ID
    }

    fn title(&self) -> &str {
        "Remove from board…"
    }

    fn keywords(&self) -> Vec<&str> {
        vec!["board", "boards", "pinboard", "remove", "take off", "unfile"]
    }

    fn icon(&self) -> Option<&str> {
        Some("🗂")
    }

    fn kind(&self) -> ActionKind {
        ActionKind::Clip
    }

    /// Only on a clip that is on a board: offered anywhere else it would open a sheet with nothing
    /// in it. No I/O — the in-memory index.
    fn applies_to(&self, clip: &Clip) -> bool {
        self.index.holds(clip)
    }

    async fn run(&self, ctx: &ActionContext) -> Result<ActionResult> {
        ctx.clip().ok_or(ActionError::MissingNoun { id: REMOVE_ID.to_owned(), needs: "a selected clip" })?;
        Ok(ActionResult::Reveal { view: REMOVE_VIEW.to_owned() })
    }
}

pub struct DeleteFromHistory {
    index: Arc<BoardIndex>,
}

#[async_trait]
impl Action for DeleteFromHistory {
    fn id(&self) -> &str {
        DELETE_ID
    }

    fn title(&self) -> &str {
        "Delete from history"
    }

    fn keywords(&self) -> Vec<&str> {
        vec!["delete", "remove", "erase", "forget", "history", "trash", "bin"]
    }

    fn icon(&self) -> Option<&str> {
        Some("🗑")
    }

    fn kind(&self) -> ActionKind {
        ActionKind::Clip
    }

    /// On a clip on a board — where ⌥⌫ only takes it off the board. Elsewhere ⌥⌫ is the delete.
    /// No I/O: the in-memory index.
    fn applies_to(&self, clip: &Clip) -> bool {
        self.index.holds(clip)
    }

    async fn run(&self, ctx: &ActionContext) -> Result<ActionResult> {
        ctx.clip().ok_or(ActionError::MissingNoun { id: DELETE_ID.to_owned(), needs: "a selected clip" })?;
        Ok(ActionResult::Reveal { view: DELETE_VIEW.to_owned() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Bug hunt 040 #11: inside a board ⌥⌫ takes a clip off the board, so → and ⌘K carry the
    /// delete — on a clip that is on a board, hidden ones too, as ⌥⌫ deletes one in All.
    #[test]
    fn delete_from_history_is_offered_on_a_boarded_clip_and_names_the_panels_delete() {
        let verbs = all(Arc::new(BoardIndex::with(["on".to_owned()])));
        let delete = verbs.iter().find(|v| v.id() == "board.deleteFromHistory").expect("no Delete from history verb");
        assert_eq!(delete.title(), "Delete from history");
        assert!(delete.applies_to(&clip("on", false)) && delete.applies_to(&clip("on", true)));
        assert!(!delete.applies_to(&clip("off", false)), "off a board, ⌥⌫ is the delete");
        assert!(!delete.destructive(), "a delete held for ⌘Z asks nothing first, as ⌥⌫ does");
        assert!(ids().any(|id| id == delete.id()));
    }

    fn clip(hash: &str, secret: bool) -> Clip {
        let mut meta = serde_json::json!({});
        if secret {
            meta["secret"] = serde_json::json!(true);
        }
        Clip {
            // The id is the hash here, so the index answers alike whichever it is keyed by.
            id: hash.into(),
            kind: crate::contracts::ClipKind::Text,
            hash: hash.into(),
            preview_text: String::new(),
            flavors: vec![],
            source: crate::contracts::ClipSource { bundle_id: None, app_name: None },
            first_copied_at: String::new(),
            last_copied_at: String::new(),
            copy_count: 1,
            pinned: secret,
            pin_alias: None,
            meta,
        }
    }

    #[test]
    fn add_is_offered_on_every_clip_hidden_ones_included_and_remove_only_on_a_boarded_one() {
        let verbs = all(Arc::new(BoardIndex::with(["on".to_owned()])));
        let (add, remove) = (&verbs[0], &verbs[1]);
        assert!(add.applies_to(&clip("off", false)) && add.applies_to(&clip("off", true)));
        assert!(remove.applies_to(&clip("on", false)) && remove.applies_to(&clip("on", true)));
        assert!(!remove.applies_to(&clip("off", false)));
        assert_eq!(ids().collect::<Vec<_>>(), verbs.iter().map(|v| v.id()).collect::<Vec<_>>());
    }

    /// "Remove from board…" is offered on a clip on a board and on no other — through the three
    /// writes that change memberships without a board command: a re-key (a screenshot's caption
    /// re-hashes its clip, `clips::rekey_with_caption`, and the membership follows it), Erase
    /// everything, and the delete window's purge. After the last two the same text copied again is
    /// a new clip on no board, though it has the old hash.
    #[test]
    fn remove_is_offered_through_a_rekey_and_never_after_an_erase_or_a_purge() {
        use crate::contracts::{ClipKind, ClipSource};
        use crate::store::clips::{self, FlavorBytes, NewClip, NewFlavor};
        use crate::store::{boards, trash, Store};
        use std::time::{Duration, SystemTime};

        let copy = |s: &Store, hash: &str, at: &str| {
            clips::insert(
                s,
                &NewClip {
                    id: clips::new_id(),
                    kind: ClipKind::Text,
                    hash: hash.to_owned(),
                    preview_text: "the text".into(),
                    source: ClipSource { bundle_id: None, app_name: None },
                    meta: serde_json::json!({}),
                    flavors: vec![NewFlavor { uti: "public.utf8-plain-text".into(), bytes: FlavorBytes::Inline(b"the text".to_vec()) }],
                    copied_at: at.to_owned(),
                },
            )
            .unwrap()
        };
        let s = Store::open_in_memory().unwrap();
        let index = Arc::new(BoardIndex::new());
        let remove = all(Arc::clone(&index)).into_iter().find(|v| v.id() == REMOVE_ID).unwrap();
        let now = |s: &Store, id: &str| clips::get(s, id).unwrap().unwrap();

        let b = boards::create(&s, "Acme").unwrap();
        let c = copy(&s, "first", "2026-10-29T10:00:00Z");
        boards::add(&s, &b.id, std::slice::from_ref(&c.id)).unwrap();
        index.refresh(&s);
        assert!(remove.applies_to(&now(&s, &c.id)));

        s.conn().execute("UPDATE clips SET hash = 'captioned' WHERE id = ?1", [&c.id]).unwrap();
        assert!(remove.applies_to(&now(&s, &c.id)), "after a re-key the clip is still on its board, and the verb was withdrawn");
        // A board write since (any of them refreshes the index) reads the memberships as they are.
        index.refresh(&s);

        trash::forget_everything(&s).unwrap();
        let again = copy(&s, "captioned", "2026-10-29T11:00:00Z");
        assert!(!remove.applies_to(&again), "after Erase everything the same text copied again is on no board");

        // Erase everything takes the boards too (owner ruling 3), so the purge's half has its own.
        let b = boards::list(&s).unwrap().into_iter().next().unwrap_or_else(|| boards::create(&s, "Acme").unwrap());
        let d = copy(&s, "second", "2026-10-29T12:00:00Z");
        boards::add(&s, &b.id, std::slice::from_ref(&d.id)).unwrap();
        index.refresh(&s);
        let then = SystemTime::now();
        clips::delete(&s, &d.id).unwrap();
        trash::purge_trash_at(&s, 7, then + Duration::from_secs(8 * 86_400)).unwrap();
        let back = copy(&s, "second", "2026-10-29T13:00:00Z");
        assert!(!remove.applies_to(&back), "after the purge the same text copied again is on no board");
    }
}
