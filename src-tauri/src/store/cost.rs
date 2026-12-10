//! What one clip costs `clipboard.maxTotalBytes` — the byte budget's one measure.
//!
//! **Additive, and that is the whole point.** Each clip carries its cost in `clips.cost`
//! (migration 9), computed once from what is stored — its flavours, its row, its entry in the
//! search index — and recomputed only when that changes. The history's total is the sum of its
//! live clips' costs, kept by the census triggers (`clips::total_bytes`), so every budget
//! computation is arithmetic on the same numbers: the eviction walk frees exactly what it
//! charges, a ⌘Z puts back exactly what it ranks, the plan's room is the budget less the pins'
//! costs, and the size Settings shows is the total the walk compares.
//!
//! It used to be SQLite's pages in use, and pages are not additive: removing a clip does not
//! give back what adding it took (about 200 B of in-use pages stayed behind per clip evicted —
//! half-empty pages, the index's merge state). The verifier measured what that does at a byte
//! budget (`s-merge2`, round 3): a copy the plan admitted at its exact boundary evicted every
//! other unpinned clip and still left the history 1.0 MB over at 5,000 clips; one ⌥⌫ and ⌘Z
//! erased a live clip in 38 rounds of 200; ⌘Z of a Clear left 6–13% of it held; a delete could
//! raise the total. Each symptom had been patched with a margin, and the margins did not
//! converge, because the measure itself moved under every deletion.
//!
//! ## The estimate
//!
//! ```text
//! cost = CLIP_ROW_BYTES                                   the row's fixed part and its index entries
//!      + bytes(preview_text) + bytes(meta_json)           the row's variable part, thumbnail included
//!      + Σ flavour (byte_size + its row)                  inline bytes, or the file and its path's row
//!      + 4.5 × bytes(indexed body)                        the search index's copy and its trigrams
//! ```
//!
//! Files are exact (their `byte_size`). The rest is an estimate of pages, and the one term that
//! cannot be exact from a length is the trigram index, whose size per byte depends on how
//! repetitive the text is — measured (`examples/cost_calibration.rs`, per byte of indexed text
//! beyond its own copy, freshly written): prose 1.8–3.0, code 1.5–3.1, URLs 1.9–3.4, hex 2.1–4.1,
//! CJK 3.4–4.4, base64 3.9–6.5, random printable ASCII 6.1–8.3 — and on how long since the index
//! last merged its segments, which a history churning at its budget is always between. One
//! factor for all of them, 3.5 beyond the copy ([`INDEX_HALF_BYTES_PER_BYTE`]).
//!
//! ## How close it is
//!
//! Against SQLite's pages for the history's b-trees plus the files, by `cost_calibration`
//! (the commit that made the budget additive carries the full tables). A history filled from
//! empty, then churned twice over at a budget equal to its cost, measured every half:
//!
//! | History | Database part, filled → churned | Whole (with files), filled → churned |
//! |---|---|---|
//! | clipboard-shaped, 1 in 50 a screenshot, 1k | +17% → −21%…−1% | +4% → −7%…−1% |
//! | the same, 10k | +3% → −20%…0% | +1% → −7%…0% |
//! | the same, 100k | +11% → −29%…−1% | +3% → −10%…0% |
//! | text only, 1k / 10k | +6% / +8% → −24%…+5% | |
//! | text only, 100k | +13% → −32%…−6% | +11% → −30%…−6% |
//! | all random printable ASCII, 1k (adversarial) | −20% → −50%…−27% | |
//! | all long prose, 4 KB–1 MB, 1k (adversarial) | +54% → +18%…+30% | |
//!
//! So: within about +15% to −30% of the database part for the histories people keep, and the
//! whole within ±10% once screenshots are in it; the negative end is the search index between
//! merges (`--residue`: the gap is all `clip_search_data`, and an FTS5 `optimize` closes it to
//! +5%), which is a cycle and not a drift — at 10k it came back to 0–5% at each merge — but at
//! 100k its peak is about a third of the database. A history of nothing but random tokens
//! occupies up to twice what it is charged at the bottom of that cycle, and one of nothing but
//! long documents is charged up to half again what it occupies. Per clip, freshly written:
//! prose, code and links under 1 KB within ±15%; random ASCII −5%…−42%; documents of 16 KB and
//! more +25%…+56%.
//!
//! **Not counted:** notes, AI conversations and the rest of the file (they are not the
//! clipboard history), clips in the delete window (`trash` keeps them in `held_cost` instead, and
//! a delete must never evict anything — DIBS-M55 criterion 6), the `-wal`, free pages, and
//! quarantined databases. The Settings tooltip says so, and says "about".
//!
//! **One formula, two spellings, held together by tests.** [`clip`] is the Rust spelling, which
//! `clips::insert` stores and `capture` predicts a copy's cost with; [`COST_SQL`] is the SQL one,
//! which recomputes a stored clip after a change ([`refresh`]) and which migration 9 backfills
//! with (its own frozen copy). `every_spelling_of_the_cost_agrees` holds the first two together,
//! `migrations::tests::the_cost_backfill_is_the_costs_one_formula` the third, and
//! `trash::tests::the_census_the_budget_reads_is_the_table_after_every_kind_of_write` checks every
//! stored cost against its recomputation after every kind of write the store makes.

use super::Result;
use rusqlite::{params, Connection};

/// What every clip costs before its contents: the row's fixed columns (a 26-character id, a
/// 64-character hash, two timestamps, the source app, the counters, its cost) and its entries
/// in the five indexes on `clips` — the id and hash keys and the three live-only order indexes —
/// plus its rows in the search index's size and content tables. Measured at 605–620 B for an
/// eight-byte clip over a 200-clip history (`examples/cost_calibration.rs`).
pub const CLIP_ROW_BYTES: u64 = 600;

/// A flavour stored in its row: the key and the type beside the bytes.
pub const INLINE_FLAVOR_ROW_BYTES: u64 = 70;

/// A flavour stored in a file: the row that names the file (its absolute path is most of it,
/// ~120 bytes under `~/Library/Application Support`) and its entry in the on-disk index.
pub const FILE_FLAVOR_ROW_BYTES: u64 = 200;

/// The search index per byte of the body it holds (`search::index`), in half bytes: the body
/// itself in `clip_search_content`, and three and a half bytes of trigram postings — 4.5 a byte,
/// written as 9 halves so the Rust and SQL spellings round alike. Three and a half rather than
/// the three a freshly built index measures for short prose, code and links, because an index
/// in use is between merges: a 10,000-clip text history churning at its budget measured its
/// database 0–24% over its costs at 4 a byte, and from 17% over to 5% under at 4.5
/// (`examples/cost_calibration.rs`; the module header has the spread by kind of text).
pub const INDEX_HALF_BYTES_PER_BYTE: u64 = 9;

/// One flavour's cost: its bytes, wherever they live, and the row that holds or names them.
pub fn flavor(byte_size: u64, on_disk: bool) -> u64 {
    let row = if on_disk {
        FILE_FLAVOR_ROW_BYTES
    } else {
        INLINE_FLAVOR_ROW_BYTES
    };
    byte_size.saturating_add(row)
}

/// What the search index costs for a body of `body_bytes` bytes, as it is stored — folded and
/// cut to `search::SEARCH_TEXT_MAX_BYTES`.
pub fn index(body_bytes: u64) -> u64 {
    INDEX_HALF_BYTES_PER_BYTE.saturating_mul(body_bytes) / 2
}

/// One clip's cost from the lengths of what it stores — the formula in the module header.
/// `flavors` are already [`flavor`]'s charges.
pub fn clip(
    preview_bytes: u64,
    meta_bytes: u64,
    flavors: impl IntoIterator<Item = u64>,
    body_bytes: u64,
) -> u64 {
    flavors
        .into_iter()
        .fold(CLIP_ROW_BYTES, u64::saturating_add)
        .saturating_add(preview_bytes)
        .saturating_add(meta_bytes)
        .saturating_add(index(body_bytes))
}

/// [`clip`] in SQL, over the row of `clips` the statement is on — for an `UPDATE clips SET cost
/// = …`. Byte lengths, not character lengths: `length()` of a `TEXT` counts characters, so every
/// text column is cast to a blob first. The search index's body is read from FTS5's own content
/// table, by the rowid `clip_search` is keyed on.
///
/// **A clip the search backfill has not reached yet** (an upgrade from before migration 7, which
/// re-armed it over the whole history) has no body to read, and is charged the body the backfill
/// will write: its name, then its plain text up to `search::SEARCH_TEXT_MAX_BYTES`, or its
/// preview when it has none — and for a hidden clip, the name alone. Charged nothing, an
/// upgraded history's total rose by its index's share as the backfill caught up, up to doubling
/// it, and the budget trimmed what the upgrade had let it hold. Lengths before folding, so the
/// backfill's own refresh moves it by what folding changes — nothing for ASCII
/// (`migrations::tests::an_upgraded_history_mid_backfill_is_costed_as_the_backfill_will_cost_it`).
pub(super) const COST_SQL: &str = "600
      + length(CAST(clips.preview_text AS BLOB))
      + length(CAST(clips.meta_json AS BLOB))
      + COALESCE((SELECT SUM(f.byte_size + CASE WHEN f.file_path IS NULL THEN 70 ELSE 200 END)
                    FROM clip_flavors f WHERE f.clip_id = clips.id), 0)
      + 9 * COALESCE(
            (SELECT length(CAST(s.c0 AS BLOB)) FROM clip_search_content s WHERE s.id = clips.rowid),
            CASE WHEN NOT json_valid(clips.meta_json) THEN 0
                 WHEN json_type(clips.meta_json, '$.secret') = 'true'
                      THEN COALESCE(length(CAST(trim(json_extract(clips.meta_json, '$.label')) AS BLOB)), 0)
                 ELSE COALESCE(length(CAST(trim(json_extract(clips.meta_json, '$.label')) AS BLOB)) + 1, 0)
                    + COALESCE((SELECT MIN(f.byte_size, 131072) FROM clip_flavors f
                                 WHERE f.clip_id = clips.id AND f.uti = 'public.utf8-plain-text'),
                               length(CAST(clips.preview_text AS BLOB)))
            END) / 2";

/// Recompute one stored clip's cost from what it now stores — after any write that changes its
/// preview, its metadata, its flavours or its index entry. On the caller's connection, so it is
/// part of the transaction that made the change; the census moves with it (migration 9's
/// `clip_census_update`). A clip that is not there is not an error.
///
/// `pub(super)`, and staying so: every writer of a clip's content lives in `store` — s-png's
/// reclaim, which rewrites a clip's flavours, is `store/reclaim.rs` and calls this — and a
/// writer outside it would be one more place to forget the call.
pub(super) fn refresh(conn: &Connection, id: &str) -> Result<()> {
    conn.execute(
        &format!("UPDATE clips SET cost = {COST_SQL} WHERE id = ?1"),
        params![id],
    )?;
    Ok(())
}

/// [`refresh`] by rowid, for the index backfill, which walks rowids.
pub(super) fn refresh_rowid(conn: &Connection, rowid: i64) -> Result<()> {
    conn.execute(
        &format!("UPDATE clips SET cost = {COST_SQL} WHERE rowid = ?1"),
        params![rowid],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::{ClipKind, ClipSource};
    use crate::store::clips::{self, FlavorBytes, NewClip, NewFlavor};
    use crate::store::Store;

    #[test]
    fn every_spelling_of_the_cost_agrees() {
        // `clips::insert` stores the Rust spelling; `refresh` and migration 9 recompute with the
        // SQL one. Over clips of every shape the formula has a term for — short and long text,
        // inline and in a file, text the index folds (full-width) and cuts (past 128 KiB), a
        // name, a hidden clip, an image with a file and a thumbnail — the two must be the same
        // number, or a clip re-costed after a rename would move the total by the difference.
        let dir = tempfile::tempdir().unwrap();
        let s = Store::open_in_memory().unwrap();
        let file = |name: &str, bytes: &[u8]| {
            let path = dir.path().join(name);
            std::fs::write(&path, bytes).unwrap();
            FlavorBytes::OnDisk { path, byte_size: bytes.len() as u64 }
        };
        let long = "a long line of prose about the marmalade jar. ".repeat(4_000);
        let wide = "ＡＢＣ１２３ ".repeat(3_000);
        let cases: Vec<(&str, String, serde_json::Value, Vec<NewFlavor>)> = vec![
            ("short", "short text".into(), serde_json::json!({"lineCount": 1}), vec![NewFlavor {
                uti: "public.utf8-plain-text".into(),
                bytes: FlavorBytes::Inline(b"short text".to_vec()),
            }]),
            ("full-width", wide.chars().take(1_000).collect(), serde_json::json!({}), vec![NewFlavor {
                uti: "public.utf8-plain-text".into(),
                bytes: FlavorBytes::Inline(wide.as_bytes().to_vec()),
            }]),
            ("in a file, past the cap", long[..4_096].into(), serde_json::json!({}), vec![NewFlavor {
                uti: "public.utf8-plain-text".into(),
                bytes: file("long.txt", long.as_bytes()),
            }]),
            ("named", "a named clip".into(), serde_json::json!({"label": "prod deploy token"}), vec![NewFlavor {
                uti: "public.utf8-plain-text".into(),
                bytes: FlavorBytes::Inline(b"a named clip".to_vec()),
            }]),
            ("hidden", String::new(), serde_json::json!({"secret": true}), vec![NewFlavor {
                uti: "public.utf8-plain-text".into(),
                bytes: FlavorBytes::Inline(b"hunter2".to_vec()),
            }]),
            ("an image", "PNG image 64×64".into(), serde_json::json!({"thumbnail": "data:image/png;base64,AAAA".repeat(300)}), vec![
                NewFlavor { uti: "public.png".into(), bytes: file("img.png", &vec![7u8; 90_000]) },
                NewFlavor { uti: "public.tiff".into(), bytes: FlavorBytes::Inline(vec![8u8; 3_000]) },
            ]),
        ];
        for (i, (name, preview, meta, flavors)) in cases.into_iter().enumerate() {
            let clip = NewClip {
                id: clips::new_id(),
                kind: ClipKind::Text,
                hash: format!("h{i}"),
                preview_text: preview,
                source: ClipSource { bundle_id: None, app_name: None },
                meta,
                flavors,
                copied_at: "2026-09-14T10:00:00Z".into(),
            };
            clips::insert(&s, &clip).unwrap();
            let conn = s.conn();
            let (stored, sql): (i64, i64) = conn
                .query_row(
                    &format!("SELECT cost, {COST_SQL} FROM clips WHERE id = ?1"),
                    [&clip.id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap();
            assert_eq!(stored, sql, "{name}: the stored cost and the SQL spelling disagree");
            assert!(stored as u64 > CLIP_ROW_BYTES, "{name}");
        }
    }

    #[test]
    fn a_clip_is_its_parts_and_nothing_else() {
        // Additive by construction: the cost of two flavours is the sum of each.
        let one = clip(10, 20, [flavor(100, false)], 30);
        let two = clip(10, 20, [flavor(100, false), flavor(5_000, true)], 30);
        assert_eq!(two - one, flavor(5_000, true));
        assert_eq!(
            one,
            CLIP_ROW_BYTES + 10 + 20 + 100 + INLINE_FLAVOR_ROW_BYTES + INDEX_HALF_BYTES_PER_BYTE * 30 / 2
        );
    }
}
