//! `board_census` (migration 10) through the doors the app writes by — a second look at the
//! aggregate capture reads on every copy, from outside `store::boards`, so it is held to the store's
//! public writes rather than to raw SQL.
//!
//! `store::boards`'s own property test reaches a re-key, a cost change and a dangling membership
//! with SQL of its own, and never reaches a re-copy, hiding, a name, either Clear, the window's
//! purge or erase, sync's board executors, or ⌘Z on a clip taken off a board. Those are here, each
//! through the function the app calls. And the one SQLite door no trigger watches, `REPLACE`, is
//! held out of the code that writes the census's tables.

use std::collections::HashSet;
use std::time::{Duration, SystemTime};

use proptest::prelude::*;
use rusqlite::OptionalExtension;

use crate::contracts::{ClipKind, ClipSource};
use crate::store::boards::{self, RemovedMember, SyncedBoard};
use crate::store::clips::{self, EvictionPolicy, FlavorBytes, NewClip, NewFlavor};
use crate::store::{trash, Store};

/// 2026-10-29T00:00:00Z.
const NOW_SECS: u64 = 1_793_232_000;

fn stamp(second: u64) -> String {
    clips::iso8601(SystemTime::UNIX_EPOCH + Duration::from_secs(NOW_SECS + second))
}

fn copy(s: &Store, hash: &str, text: &str, at: &str) {
    clips::insert(
        s,
        &NewClip {
            id: clips::new_id(),
            kind: ClipKind::Text,
            hash: hash.to_owned(),
            preview_text: text.to_owned(),
            source: ClipSource { bundle_id: None, app_name: None },
            meta: serde_json::json!({}),
            flavors: vec![NewFlavor { uti: "public.utf8-plain-text".into(), bytes: FlavorBytes::Inline(text.as_bytes().to_vec()) }],
            copied_at: at.to_owned(),
        },
    )
    .unwrap();
}

/// What capture reads: the census's one row.
fn census(s: &Store) -> (i64, i64) {
    s.conn().query_row("SELECT rows, cost FROM board_census WHERE id = 1", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap()
}

/// What it must say, read the slow way: the live unpinned clips on any board, each once, and their
/// cost — boards in their undo window included, as eviction's predicate counts them.
fn by_reading(s: &Store) -> (i64, i64) {
    s.conn()
        .query_row(
            "SELECT COUNT(*), COALESCE(SUM(c.cost), 0)
               FROM (SELECT DISTINCT clip_hash FROM board_clips) m JOIN clips c ON c.hash = m.clip_hash
              WHERE c.pinned = 0 AND c.deleted_at IS NULL",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap()
}

#[derive(Debug, Clone)]
enum Door {
    Copy(u8),
    Add(u8, u8),
    Remove(u8, u8),
    PutBack,
    Pin(u8, bool),
    Hide(u8, bool),
    Name(u8, u8),
    Delete(u8),
    Clear(bool),
    Undo,
    Purge,
    EraseWindow,
    Synced(u8, u8),
    SyncedRemoval(u8),
    DeleteBoard(u8),
    UndoBoard,
    Evict,
    ForgetAll,
    /// Sync's door for another Mac's "Erase everything" (phase 2): one clip erased at once, live or
    /// held in the window.
    EraseNow(u8),
}

fn door() -> impl Strategy<Value = Door> {
    let clip = 0u8..6;
    let board = 0u8..3;
    prop_oneof![
        4 => clip.clone().prop_map(Door::Copy),
        4 => (clip.clone(), board.clone()).prop_map(|(c, b)| Door::Add(c, b)),
        2 => (clip.clone(), board.clone()).prop_map(|(c, b)| Door::Remove(c, b)),
        1 => Just(Door::PutBack),
        2 => (clip.clone(), any::<bool>()).prop_map(|(c, on)| Door::Pin(c, on)),
        2 => (clip.clone(), any::<bool>()).prop_map(|(c, on)| Door::Hide(c, on)),
        1 => (clip.clone(), 0u8..40).prop_map(|(c, n)| Door::Name(c, n)),
        2 => clip.prop_map(Door::Delete),
        1 => any::<bool>().prop_map(Door::Clear),
        1 => Just(Door::Undo),
        1 => Just(Door::Purge),
        1 => Just(Door::EraseWindow),
        // Members by bit, over eight hashes of which only six are ever copied: the other two are
        // memberships that wait for a clip from another Mac.
        2 => (board.clone(), any::<u8>()).prop_map(|(b, members)| Door::Synced(b, members)),
        1 => board.clone().prop_map(Door::SyncedRemoval),
        1 => board.prop_map(Door::DeleteBoard),
        1 => Just(Door::UndoBoard),
        1 => Just(Door::Evict),
        1 => Just(Door::ForgetAll),
        1 => (0u8..6).prop_map(Door::EraseNow),
    ]
}

const NAMES: [&str; 3] = ["A", "B", "C"];

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    /// The census is what the boards hold after every write, whichever door it came through.
    #[test]
    fn the_board_census_holds_through_every_door_the_app_writes_by(doors in proptest::collection::vec(door(), 1..48)) {
        let s = Store::open_in_memory().unwrap();
        let ids: Vec<String> = NAMES.iter().map(|n| boards::create(&s, n).unwrap().id).collect();
        let hash = |c: u8| format!("h{c}");
        // The clip copied as `c`: its id, and whether it is live (not in the window).
        let clip_of = |s: &Store, c: u8| -> Option<(String, bool)> {
            s.conn()
                .query_row("SELECT id, deleted_at IS NULL FROM clips WHERE hash = ?1", [hash(c)], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()
                .unwrap()
        };
        let now = SystemTime::now();
        let mut put_back: Option<RemovedMember> = None;
        for (n, door) in doors.iter().enumerate() {
            let at = stamp(n as u64 + 1);
            match *door {
                Door::Copy(c) => match clip_of(&s, c) {
                    None => copy(&s, &hash(c), &format!("clip {c}"), &at),
                    Some((id, true)) => {
                        clips::bump_copy(&s, &id, &at, None).unwrap();
                    }
                    Some((_, false)) => {
                        trash::revive(&s, &hash(c), &at, 7, now).unwrap();
                    }
                },
                Door::Add(c, b) => {
                    if let Some((id, _)) = clip_of(&s, c) {
                        let _ = boards::add(&s, &ids[usize::from(b)], &[id]);
                    }
                }
                Door::Remove(c, b) => {
                    if let Some((id, _)) = clip_of(&s, c) {
                        if let Ok(Some(member)) = boards::remove(&s, &ids[usize::from(b)], &id) {
                            put_back = Some(member);
                        }
                    }
                }
                Door::PutBack => {
                    if let Some(member) = put_back.take() {
                        let _ = boards::restore_member(&s, &member);
                    }
                }
                Door::Pin(c, on) => {
                    if let Some((id, _)) = clip_of(&s, c) {
                        clips::set_pinned(&s, &id, on).unwrap();
                    }
                }
                Door::Hide(c, on) => {
                    if let Some((id, _)) = clip_of(&s, c) {
                        clips::set_secret(&s, &id, on).unwrap();
                    }
                }
                Door::Name(c, len) => {
                    if let Some((id, _)) = clip_of(&s, c) {
                        let name = "n".repeat(usize::from(len));
                        clips::set_label(&s, &id, (len > 0).then_some(name.as_str())).unwrap();
                    }
                }
                Door::Delete(c) => {
                    if let Some((id, _)) = clip_of(&s, c) {
                        let _ = clips::delete(&s, &id);
                    }
                }
                Door::Clear(keep_pinned) => {
                    clips::clear(&s, keep_pinned).unwrap();
                }
                Door::Undo => {
                    let _ = trash::undo(&s, 7, &EvictionPolicy::UNLIMITED, now);
                }
                Door::Purge => {
                    trash::purge_trash_at(&s, 0, now + Duration::from_secs(86_400)).unwrap();
                }
                Door::EraseWindow => {
                    trash::erase_window(&s).unwrap();
                }
                Door::Synced(b, members) => {
                    let hashes: Vec<String> = (0u8..8).filter(|i| members & (1 << i) != 0).map(hash).collect();
                    let keys = super::order::spread(hashes.len());
                    let board = SyncedBoard {
                        id: ids[usize::from(b)].clone(),
                        name: NAMES[usize::from(b)].to_owned(),
                        position: super::order::spread(NAMES.len()).remove(usize::from(b)),
                        members: hashes.into_iter().zip(keys).collect(),
                    };
                    boards::apply_synced(&s, &board, &HashSet::new()).unwrap();
                }
                Door::SyncedRemoval(b) => {
                    boards::apply_synced_removal(&s, &ids[usize::from(b)], now).unwrap();
                }
                Door::DeleteBoard(b) => {
                    let _ = boards::delete(&s, &ids[usize::from(b)], now);
                }
                Door::UndoBoard => {
                    let _ = boards::undo_delete(&s);
                }
                Door::Evict => {
                    let policy = EvictionPolicy { max_items: 2, max_total_bytes: 0, purge_after_days: 0 };
                    let later = SystemTime::UNIX_EPOCH + Duration::from_secs(NOW_SECS + 86_400);
                    while !clips::evict_at(&s, &policy, later).unwrap().is_empty() {}
                }
                Door::ForgetAll => {
                    trash::forget_everything(&s).unwrap();
                }
                Door::EraseNow(c) => {
                    trash::erase_now(&s, &hash(c)).unwrap();
                }
            }
            prop_assert_eq!(census(&s), by_reading(&s), "after {:?}", door);
        }
    }
}

/// `REPLACE` — `INSERT OR REPLACE`, `REPLACE INTO`, `ON CONFLICT REPLACE` — deletes the row in its
/// way **without firing a delete trigger** (SQLite fires them for a replace only under
/// `recursive_triggers`, which `Store` leaves off), so on `clips` or `board_clips` it moves the census
/// one way and never back: a membership written twice that way counts its clip twice, and capture
/// then believes the boards keep more than they do, for good. The census's tables are written with
/// `INSERT … ON CONFLICT DO UPDATE` and `INSERT OR IGNORE` instead, and this keeps it so — sync's
/// executors, being wired now, included.
#[test]
fn nothing_writes_the_census_tables_by_replace() {
    // The premise, so this lint is about a real door: a replace drifts the census.
    let s = Store::open_in_memory().unwrap();
    let board = boards::create(&s, "A").unwrap();
    copy(&s, "h", "kept", &stamp(1));
    let id: String = s.conn().query_row("SELECT id FROM clips", [], |r| r.get(0)).unwrap();
    boards::add(&s, &board.id, &[id]).unwrap();
    s.conn()
        .execute(
            "INSERT OR REPLACE INTO board_clips (board_id, clip_hash, position, added_at) VALUES (?1, 'h', 'V', 'x')",
            [&board.id],
        )
        .unwrap();
    assert_ne!(census(&s), by_reading(&s), "the premise: a replace on board_clips moves the census and nothing moves it back");

    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let replace = regex::Regex::new(r"(?is)\b(?:or\s+replace\s+into|replace\s+into|on\s+conflict\s+replace)\s+(?:main\.)?(clips|board_clips)\b").unwrap();
    let mut found = Vec::new();
    let mut read = 0;
    let mut stack = vec![root];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|e| e == "rs") && !path.ends_with("boards/census_tests.rs") {
                read += 1;
                let text = std::fs::read_to_string(&path).unwrap();
                found.extend(replace.find_iter(&text).map(|m| format!("{}: {}", path.display(), m.as_str())));
            }
        }
    }
    assert!(read > 100, "read {read} files: the lint stopped looking");
    assert!(found.is_empty(), "a REPLACE on a table board_census counts: {found:?}");
}
