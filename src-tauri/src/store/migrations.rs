//! Ordered, idempotent schema migrations.
//!
//! Append-only by design: once a migration has shipped, users' databases have
//! already run it, so editing it in place would desync `PRAGMA user_version`
//! from what a given database actually contains. New schema needs (M2's
//! conversations table, M3's frecency tweaks) become migration 2, 3, ... —
//! never an edit to migration 1.

use super::{Result, StoreError};
use rusqlite::Connection;
use std::path::{Path, PathBuf};

/// The schema version this binary knows how to produce. Compared against
/// `PRAGMA user_version` so `run_migrations` can be called unconditionally on
/// every startup (including the very first) and stay a no-op when there is
/// nothing left to apply.
pub const LATEST_VERSION: u32 = 13;

/// `(version, sql)` pairs, applied in order. Every pending entry and the `PRAGMA user_version`
/// bump run inside one `BEGIN IMMEDIATE` transaction (see [`apply`]), so a failure or a
/// kill mid-migration leaves the schema and the version exactly as they were before the
/// launch began. That is the runner's doing, not `execute_batch`'s: `execute_batch` runs its
/// statements one at a time in autocommit, so a batch interrupted after its second
/// statement keeps the first. An earlier version of this comment said otherwise.
///
/// Migration 1 establishes the whole M1 clipboard schema in one shot rather
/// than splitting it into smaller versions: there is no shipped version
/// before this one, so there is nothing to preserve compatibility with yet.
const MIGRATIONS: &[(u32, &str)] = &[(
    1,
    r#"
    CREATE TABLE IF NOT EXISTS clips (
        id               TEXT PRIMARY KEY,
        kind             TEXT NOT NULL,
        hash             TEXT NOT NULL UNIQUE,
        preview_text     TEXT NOT NULL DEFAULT '',
        source_bundle_id TEXT,
        source_name      TEXT,
        first_copied_at  TEXT NOT NULL,
        last_copied_at   TEXT NOT NULL,
        copy_count       INTEGER NOT NULL DEFAULT 1,
        pinned           INTEGER NOT NULL DEFAULT 0,
        pin_alias        TEXT,
        meta_json        TEXT NOT NULL DEFAULT '{}'
    );

    -- Covers the three sort orders the UI offers (spec §7.3) plus the
    -- eviction scan (spec §15.5 #1/#2), which walks unpinned rows oldest-first.
    CREATE INDEX IF NOT EXISTS idx_clips_last_copied  ON clips(last_copied_at DESC);
    CREATE INDEX IF NOT EXISTS idx_clips_first_copied ON clips(first_copied_at DESC);
    CREATE INDEX IF NOT EXISTS idx_clips_copy_count   ON clips(copy_count DESC);
    CREATE INDEX IF NOT EXISTS idx_clips_pinned       ON clips(pinned) WHERE pinned = 1;

    -- One clip, N flavors. This is what makes RTF/HTML round-trip with
    -- formatting intact instead of degrading to plain text (spec §5.1).
    CREATE TABLE IF NOT EXISTS clip_flavors (
        clip_id     TEXT NOT NULL REFERENCES clips(id) ON DELETE CASCADE,
        uti         TEXT NOT NULL,
        inline_blob BLOB,
        file_path   TEXT,
        byte_size   INTEGER NOT NULL,
        PRIMARY KEY (clip_id, uti)
    );

    -- External-content FTS5 index: the text itself lives only in clips.preview_text;
    -- this table stores just the inverted index, kept in sync by the triggers below
    -- rather than by application code, so no write path can forget to update it.
    CREATE VIRTUAL TABLE IF NOT EXISTS clips_fts USING fts5(
        preview_text,
        content='clips',
        content_rowid='rowid',
        tokenize='unicode61'
    );

    CREATE TRIGGER IF NOT EXISTS clips_fts_insert AFTER INSERT ON clips BEGIN
        INSERT INTO clips_fts(rowid, preview_text) VALUES (new.rowid, new.preview_text);
    END;

    CREATE TRIGGER IF NOT EXISTS clips_fts_delete AFTER DELETE ON clips BEGIN
        INSERT INTO clips_fts(clips_fts, rowid, preview_text)
        VALUES ('delete', old.rowid, old.preview_text);
    END;

    CREATE TRIGGER IF NOT EXISTS clips_fts_update AFTER UPDATE ON clips BEGIN
        INSERT INTO clips_fts(clips_fts, rowid, preview_text)
        VALUES ('delete', old.rowid, old.preview_text);
        INSERT INTO clips_fts(rowid, preview_text) VALUES (new.rowid, new.preview_text);
    END;

    -- Frecency for the M3 action panel. Created now, in the same migration as
    -- `clips`, so M1 and M2 never need a schema change just to record usage.
    CREATE TABLE IF NOT EXISTS action_usage (
        action_id TEXT NOT NULL,
        clip_kind TEXT NOT NULL DEFAULT '',
        count     INTEGER NOT NULL DEFAULT 0,
        used_at   TEXT NOT NULL,
        PRIMARY KEY (action_id, clip_kind)
    );
    "#,
),
(
    // Ask (P2). Added as its own migration rather than folded into 1, because 1
    // has already run on this machine's database — that is exactly the
    // append-only rule this file's header describes.
    2,
    r#"
    CREATE TABLE IF NOT EXISTS conversations (
        id         TEXT PRIMARY KEY,
        title      TEXT NOT NULL DEFAULT '',
        provider   TEXT NOT NULL,
        model      TEXT NOT NULL,
        created_at TEXT NOT NULL,
        updated_at TEXT NOT NULL
    );

    CREATE INDEX IF NOT EXISTS idx_conversations_updated ON conversations(updated_at DESC);

    CREATE TABLE IF NOT EXISTS messages (
        id              TEXT PRIMARY KEY,
        conversation_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
        role            TEXT NOT NULL,
        content         TEXT NOT NULL,
        created_at      TEXT NOT NULL,
        -- Token counts and cost, when the provider reports them. Nullable
        -- because local models generally do not.
        token_usage_json TEXT
    );

    CREATE INDEX IF NOT EXISTS idx_messages_conversation
        ON messages(conversation_id, created_at);

    -- Named prompts invoked by keyword ('tr' -> translate). This is what lets a
    -- user add an AI command without writing an extension (spec §8.2).
    CREATE TABLE IF NOT EXISTS saved_prompts (
        id       TEXT PRIMARY KEY,
        keyword  TEXT NOT NULL UNIQUE,
        title    TEXT NOT NULL,
        template TEXT NOT NULL,
        provider TEXT,
        model    TEXT
    );
    "#,
),
(
    3,
    r#"
    -- QuickNotes: text the user *wrote*, as opposed to text they copied.
    --
    -- Its own table rather than a `clips` row with `kind = 'note'`, and the reason
    -- is an invariant rather than tidiness: **a clip is immutable and
    -- content-addressed by its hash.** That is what makes dedupe a UNIQUE index
    -- (spec §7.1 step 5) and what makes the M4 sync merge nearly free — union by
    -- hash, no conflict to resolve (spec §16.2). A note is *edited*, so its content
    -- changes under a stable identity. Putting mutable rows in `clips` would either
    -- break the hash invariant or force a rehash-on-every-keystroke that changes the
    -- row's identity as you type.
    --
    -- The second reason is eviction. Every budget in `clips` spares only pinned
    -- rows, so a note living there would need to be permanently pinned to be safe —
    -- expressing "never delete this" through a flag that also means "show at the
    -- top". Notes are never evicted, and that is a property of the table, not of a
    -- column someone might clear.
    CREATE TABLE IF NOT EXISTS notes (
        id         TEXT PRIMARY KEY,
        -- Optional: a note is usable the moment you start typing, and demanding a
        -- title first is the friction QuickNotes exists to avoid. The UI falls back
        -- to the first line.
        title      TEXT NOT NULL DEFAULT '',
        body       TEXT NOT NULL DEFAULT '',
        created_at TEXT NOT NULL,
        updated_at TEXT NOT NULL,
        pinned     INTEGER NOT NULL DEFAULT 0,
        -- Same ⌥<letter> accelerator space as a clip's `pin_alias`, deliberately:
        -- ⌥T should reach the thing you called T whether you wrote it or copied it.
        pin_alias  TEXT,
        meta_json  TEXT NOT NULL DEFAULT '{}'
    );

    -- Recency is the default order: the note you touched last is the one you want.
    CREATE INDEX IF NOT EXISTS idx_notes_updated ON notes(updated_at DESC);
    CREATE INDEX IF NOT EXISTS idx_notes_pinned  ON notes(pinned) WHERE pinned = 1;

    -- Full-text over title and body, maintained by triggers exactly as `clips_fts`
    -- is, so no write path can forget to update it.
    CREATE VIRTUAL TABLE IF NOT EXISTS notes_fts USING fts5(
        title, body, content = 'notes', content_rowid = 'rowid'
    );

    CREATE TRIGGER IF NOT EXISTS notes_fts_insert AFTER INSERT ON notes BEGIN
        INSERT INTO notes_fts(rowid, title, body) VALUES (new.rowid, new.title, new.body);
    END;

    CREATE TRIGGER IF NOT EXISTS notes_fts_delete AFTER DELETE ON notes BEGIN
        INSERT INTO notes_fts(notes_fts, rowid, title, body)
            VALUES ('delete', old.rowid, old.title, old.body);
    END;

    -- Update is delete-then-insert against an external-content FTS5 table; a bare
    -- UPDATE would leave the old terms searchable and the note findable by text it
    -- no longer contains.
    CREATE TRIGGER IF NOT EXISTS notes_fts_update AFTER UPDATE ON notes BEGIN
        INSERT INTO notes_fts(notes_fts, rowid, title, body)
            VALUES ('delete', old.rowid, old.title, old.body);
        INSERT INTO notes_fts(rowid, title, body) VALUES (new.rowid, new.title, new.body);
    END;
    "#,
),
(
    4,
    r#"
    -- Query latching: the exact query you typed remembers what you chose. Alfred
    -- calls it "Top Result Keyword Latching", Raycast keys its frecency by query,
    -- Tuna calls it remembering the query you used. See `store/latch.rs` for why the
    -- key is the literal string and for the containment rule.
    --
    -- Not a column on `clips` or `notes`, and not a widening of `action_usage`. A
    -- latch is keyed on `(query, target)` where a target can be a clip, a note, an
    -- app or an action, so it belongs to none of those tables — putting it on one of
    -- them would mean three copies of the same learning with three chances to
    -- disagree about which row the user actually meant.
    CREATE TABLE IF NOT EXISTS query_latches (
        -- The literal query, normalised only by trim + lowercase and truncated to
        -- `latch::MAX_QUERY_CHARS`. Not a prefix and not a fuzzy key: merging the
        -- evidence for `ca` into `cal` would break the one thing a user can rely on,
        -- that the same keystrokes give the same answer.
        query        TEXT NOT NULL,
        -- 'clip' | 'note' | 'app' | 'action', matching `LatchTargetKind::as_str`. The
        -- kind is part of the identity because the four id spaces are not shared — a
        -- clip id is a uuid, an app id is a bundle identifier — and the ranker has to
        -- compare candidates across kinds to order a mixed list.
        target_kind  TEXT NOT NULL,
        target_id    TEXT NOT NULL,
        choice_count INTEGER NOT NULL DEFAULT 1,
        chosen_at    TEXT NOT NULL,
        PRIMARY KEY (query, target_kind, target_id)
    );

    -- The primary key's implicit index serves the read path, which binds the query's
    -- prefixes as an `IN` list. This one serves the two prune statements, which walk
    -- the table in `chosen_at` order — both bounds in `latch::prune` become index
    -- scans rather than sorts.
    CREATE INDEX IF NOT EXISTS idx_query_latches_chosen ON query_latches(chosen_at);
    "#,
),
(
    5,
    r#"
    -- The search index Magpie actually queries. See `store/search.rs` for the full
    -- argument; the three facts that belong in the schema:
    --
    -- 1. **`body`, not `preview_text`.** Migration 1 indexed the preview, which
    --    `capture::pipeline::preview_text` truncates at 4 KiB, so a word 5 KiB into a
    --    copied document could not be found by any query — and the failure was
    --    invisible, because it looks exactly like a lost clip. This table holds the
    --    clip's full plain text, capped at `search::SEARCH_TEXT_MAX_BYTES`.
    -- 2. **`trigram`, not `unicode61`.** `unicode61` indexes words, so `oobar` would
    --    stop finding `foobar` — a recall regression against the `LIKE '%…%'` this
    --    replaces. A trigram phrase *is* a substring match, at the cost of an index
    --    roughly 3–5x the text it covers.
    -- 3. **Content stored, not `content=''`.** Fuzzy and regex have to read the text,
    --    and a contentless FTS5 table cannot give it back.
    CREATE VIRTUAL TABLE IF NOT EXISTS clip_search USING fts5(
        body,
        tokenize = 'trigram'
    );

    -- Rows are deleted from `clips` by three eviction budgets, by `clear`, and by a
    -- single delete, so this is a trigger rather than a line in `delete_ids`: an
    -- orphaned index entry is a clip that can be found and cannot be opened.
    CREATE TRIGGER IF NOT EXISTS clip_search_delete AFTER DELETE ON clips BEGIN
        DELETE FROM clip_search WHERE rowid = old.rowid;
    END;

    -- **Hiding a clip scrubs the index, whoever did the hiding.**
    --
    -- `clips::set_secret` replaces `preview_text` with the clip's name because that
    -- column is what the row draws and what search filtered on. Now that search
    -- filters on an index instead, the same guarantee has to hold there — and a
    -- search that can find a hidden clip's contents is a security regression, not a
    -- search feature. So it is enforced here, by the database, rather than by every
    -- present and future write path remembering to call something: any statement that
    -- sets `meta.secret` leaves the index holding the clip's name and nothing else.
    --
    -- `json_valid` first, and not merely for tidiness: `json_extract` on a malformed
    -- document raises, which would turn "this clip has unreadable metadata" into
    -- "this clip can no longer be updated at all". `row_to_clip` and `set_label`
    -- already tolerate that state, so this must too.
    --
    -- Only the hiding direction. Revealing has to re-derive the text from the flavour
    -- on disk, which SQL cannot read, so `set_secret` owns that half.
    CREATE TRIGGER IF NOT EXISTS clip_search_secret AFTER UPDATE OF meta_json ON clips
    WHEN json_valid(new.meta_json) AND json_extract(new.meta_json, '$.secret') = 1
    BEGIN
        DELETE FROM clip_search WHERE rowid = new.rowid;
        INSERT INTO clip_search (rowid, body) VALUES (new.rowid, new.preview_text);
    END;

    -- The backfill cursor, and the reason this migration is fast.
    --
    -- Existing users have a populated history, and building a trigram index over it
    -- is ~12 MB of text per second: doing it here would be a launch that hangs for
    -- ten seconds after an update, with no window on screen to say why. So the
    -- migration records where to start — one `MAX(rowid)` lookup, which SQLite
    -- answers with a single b-tree seek — and `search::backfill_step` does the work
    -- afterwards in bounded slices, newest clip first. Until a row is reached,
    -- searching still finds it the old way, so no clip is less findable during the
    -- catch-up than it was before it.
    --
    -- `next_rowid` is an exclusive upper bound that walks downward; `done` is the
    -- flag that lets a finished database skip the fallback query forever. A fresh
    -- install has nothing to backfill and says so, rather than leaving every future
    -- search to discover that for itself.
    CREATE TABLE IF NOT EXISTS clip_search_backfill (
        id         INTEGER PRIMARY KEY CHECK (id = 1),
        next_rowid INTEGER NOT NULL,
        done       INTEGER NOT NULL DEFAULT 0
    );

    INSERT OR IGNORE INTO clip_search_backfill (id, next_rowid, done)
        SELECT 1,
               COALESCE(MAX(rowid), 0) + 1,
               CASE WHEN COUNT(*) = 0 THEN 1 ELSE 0 END
          FROM clips;

    -- And out with the index nothing ever queried. `clips_fts` (migration 1) was
    -- maintained by three triggers and read by no code in the app: pure write cost
    -- on every capture, plus its own share of the disk. It cannot be reused either —
    -- it covers the truncated preview with a word tokenizer, which is the wrong
    -- column and the wrong tokenizer for substring search.
    --
    -- Dropping it here rather than editing migration 1 is the append-only rule: every
    -- shipped database has already run 1, so 1 has to keep describing what it did.
    DROP TRIGGER IF EXISTS clips_fts_insert;
    DROP TRIGGER IF EXISTS clips_fts_delete;
    DROP TRIGGER IF EXISTS clips_fts_update;
    DROP TABLE IF EXISTS clips_fts;
    "#,
),
(
    6,
    r#"
    -- Migration 5 indexed a clip's text and forgot its **name**.
    --
    -- A clip's name lives in `meta_json.$.label` (`clips::META_LABEL_KEY`), not in any
    -- column the index reads, so naming a clip "prod deploy token" and typing "prod
    -- deploy" matched nothing. The renderer used to cover for that — it matched the
    -- label separately to draw highlight spans — so moving the filter into SQL turned a
    -- working feature into a silent one: the name still shows on the row, and the row
    -- can no longer be found by it. `store::search::indexed_body` now puts the name at
    -- the head of the indexed body, and this migration exists because every row indexed
    -- by 5 predates that rule.
    --
    -- Its own migration rather than an edit to 5, even though 5 has not shipped to a
    -- user: the append-only rule is about databases that have *run* a version, and a
    -- development machine that has already run 5 is exactly that. Editing 5 in place
    -- would leave those databases at `user_version = 5` with a stale index and no step
    -- left to fix it.
    --
    -- `DROP` and recreate rather than `DELETE FROM clip_search`: deleting every row of a
    -- content-ful FTS5 table writes a tombstone per term and can leave the file *larger*
    -- than it started, while dropping frees its pages outright. The two triggers survive
    -- untouched — SQLite resolves a trigger's table by name when it fires, not when it is
    -- created — which matters most for `clip_search_secret`, the one that keeps a hidden
    -- clip's contents out of the index.
    DROP TABLE IF EXISTS clip_search;

    CREATE VIRTUAL TABLE IF NOT EXISTS clip_search USING fts5(
        body,
        tokenize = 'trigram'
    );

    -- Re-arm the backfill over the whole history. Incremental for the same reason as in
    -- 5 — a trigram build runs ~12 MB of text per second, so re-indexing at launch would
    -- hang it — and safe for the same reason: until a row is reached, `search` still
    -- matches it with `LIKE` over its preview *and its name*, so nothing is less
    -- findable while the catch-up runs.
    --
    -- `MAX(rowid) IS NULL` rather than 5's `COUNT(*) = 0` to ask "is this database
    -- empty": SQLite answers a bare `MAX(rowid)` with one b-tree seek and a `COUNT(*)`
    -- with a full scan, and on a million-row history that difference is the whole
    -- launch-time budget of this migration.
    INSERT OR IGNORE INTO clip_search_backfill (id, next_rowid, done) VALUES (1, 0, 1);

    UPDATE clip_search_backfill
       SET next_rowid = (SELECT COALESCE(MAX(rowid), 0) + 1 FROM clips),
           done = CASE WHEN (SELECT MAX(rowid) FROM clips) IS NULL THEN 1 ELSE 0 END
     WHERE id = 1;
    "#,
),
(
    7,
    r#"
    -- The index could not find `Élysée` from `elysee`, and no mode could.
    --
    -- The bare `trigram` tokenizer folds case — including non-ASCII case, which is
    -- more than its documentation promises — and folds no diacritics at all. (The
    -- option string is spelled out once in this file, at the `CREATE` below, and
    -- not quoted in prose: `MAG-M54`'s fold inventory counts the occurrences of
    -- the old spelling and a quoted copy would move a sibling's number.)
    -- So a user
    -- who typed `elysee` reached nothing, a user who typed `élysée` reached only
    -- the precomposed spelling, and the decomposed spelling of the same word was
    -- reachable by neither. Three ways to type one word, three different answers.
    --
    -- `remove_diacritics 1` is the index half of the fix and `store::normalize` is
    -- the other half; between them every clip path folds width, composition, case
    -- and Latin diacritics the same way. **The two halves are two declarations of
    -- one rule**, which is the cost of putting a fold inside SQLite:
    -- `normalize::the_rust_fold_strips_exactly_what_the_index_tokenizer_strips`
    -- probes the tokenizer this binary links and breaks the build if they drift.
    --
    -- **`remove_diacritics 1` is symmetric and the product's rule is not.** The
    -- option strips the query's accents as well as the body's, so on its own it
    -- makes `café` reach `cafe` — the opposite of `D14`'s *"type the accent to find
    -- exactly that"*. The narrowing that restores it is in `store::search`, applied
    -- to the rows this index returns, not here: SQL cannot express "and only if the
    -- query carried no accent".
    --
    -- Not `remove_diacritics 2`: measured, the trigram tokenizer folds the same 488
    -- code points either way, so 2 buys nothing and would make the Rust table's
    -- name a lie.
    --
    -- `DROP` and recreate for the reasons the previous migration gives, which hold
    -- unchanged: a tokenizer is fixed at `CREATE` time, so there is no `ALTER` that
    -- could do this, and deleting every row of a content-ful FTS5 table leaves the
    -- file larger than dropping it does. Both triggers survive — SQLite resolves a
    -- trigger's table by name when it fires — which matters most for
    -- `clip_search_secret`.
    DROP TABLE IF EXISTS clip_search;

    CREATE VIRTUAL TABLE IF NOT EXISTS clip_search USING fts5(
        body,
        tokenize = 'trigram remove_diacritics 1'
    );

    -- Re-arm the backfill over the whole history. Every row in the old index was
    -- tokenized by a tokenizer that folded no diacritics *and* written before
    -- `normalize::for_index` existed, so every row predates both halves of the
    -- fold — which is the same situation migration 6 was in about names, and it is
    -- re-armed the same bounded way for the same reason: a trigram build runs
    -- ~12 MB of text per second, and doing it here would hang the launch.
    --
    -- **This comment's first sentence now appears twice in this file.** It is the
    -- locator the epic hands the next task that lands a migration, and two hits
    -- means the locator no longer identifies one. The durable one is
    -- `LATEST_VERSION` and the last tuple in `MIGRATIONS`; the last of these two
    -- comments is this migration's.
    INSERT OR IGNORE INTO clip_search_backfill (id, next_rowid, done) VALUES (1, 0, 1);

    UPDATE clip_search_backfill
       SET next_rowid = (SELECT COALESCE(MAX(rowid), 0) + 1 FROM clips),
           done = CASE WHEN (SELECT MAX(rowid) FROM clips) IS NULL THEN 1 ELSE 0 END
     WHERE id = 1;
    "#,
),
(
    8,
    r#"
    -- The history's own order, served by an index instead of a sort (MAG-084).
    --
    -- Every list Magpie draws is `ORDER BY pinned DESC, <clipboard.sortBy> DESC`,
    -- and no index carried both terms, so SQLite sorted: `examples/depth_probe.rs`
    -- read `SCAN c` + `USE TEMP B-TREE FOR ORDER BY` for the panel-open list at
    -- every size, which is a sort of the WHOLE history on every open so that one
    -- page of it can be drawn. That is what made "keep everything" cost more the
    -- longer you used the app, and why `clipboard.historySize` could not default to
    -- unlimited until this existed.
    --
    -- One index per `SortBy` value, every term descending. `(pinned, ...)` would not
    -- do: MAG-084 measured the ascending form degrading to `USE TEMP B-TREE FOR LAST
    -- TERM OF ORDER BY`.
    --
    -- **The copy count's index carries the id as a third key; the two time indexes do
    -- not.** The id is the third term of the order the list promises, and every read
    -- asks for it (`ORDER BY …, c.id DESC LIMIT ?`). Where the index lacks it SQLite
    -- sorts each run of tied rows as it reaches it (`USE TEMP B-TREE FOR LAST TERM OF
    -- ORDER BY`) and stops at the `LIMIT` — measured lazy: 0.085 ms a page over
    -- 200,000 rows in runs of two, against 136 ms for a full sort. So the cost is the
    -- run of ties at the page's edge. For a copy time that run is a burst of copies in
    -- one second. For a copy COUNT it is the history: nearly every clip ties at one,
    -- and the verifier measured 3.7 s to open the panel over a million clips when the
    -- run was read whole. Hence the id here and only here: in all three it grew the
    -- database 22% at a million clips (1,018 to 1,245 MiB, about 80 MiB an index),
    -- which is 18% fewer clips inside the same byte budget, for runs that are a few
    -- clips long in two of them.
    CREATE INDEX IF NOT EXISTS idx_clips_pinned_first_copied ON clips(pinned DESC, first_copied_at DESC);
    CREATE INDEX IF NOT EXISTS idx_clips_pinned_last_copied  ON clips(pinned DESC, last_copied_at DESC);
    CREATE INDEX IF NOT EXISTS idx_clips_pinned_copy_count   ON clips(pinned DESC, copy_count DESC, id DESC);

    -- **Replaced, not joined.** Every statement in the crate that read one of these
    -- four either constrains `pinned` (`scan_hits`'s `pinned = ?1`, eviction's
    -- `pinned = 0`) or orders by it first, so the composite serves it at least as
    -- well — and an index nothing needs is a b-tree write on every capture and
    -- ~5.5 MiB per 100,000 clips for an order nobody asks for. MAG-084 proposed
    -- keeping them for `scan_hits`; with the composites in place the planner no
    -- longer picks them, which `search::tests` asserts from the plan.
    --
    -- `idx_clips_pinned` too. It is a partial index on `pinned = 1`, and before this
    -- migration it was what SQLite re-planned `scan_hits`'s pinned execution onto
    -- once a real `1` was bound — and then it sorted the pins, the temp b-tree
    -- MAG-084 found that the code's comment did not admit. With the composites in
    -- place the planner prefers them for `pinned = 1` (asserted against the bundled
    -- SQLite, 3.50.2, by `search::tests` with real values bound), so keeping it would
    -- be a write per pin for an index nothing reads.
    DROP INDEX IF EXISTS idx_clips_first_copied;
    DROP INDEX IF EXISTS idx_clips_last_copied;
    DROP INDEX IF EXISTS idx_clips_copy_count;
    DROP INDEX IF EXISTS idx_clips_pinned;

    -- The bytes of the flavours that live in files, which `clips::total_bytes` adds
    -- to the database's own page count after every capture while
    -- `clipboard.maxTotalBytes` is on (the default). Partial and covering, so the sum
    -- reads the few image rows and not the table: without it the same sum was a scan
    -- of every flavour, 79 ms per capture at 1,000,000 clips (debug). `file_path`
    -- is in the key as well as the predicate because SQLite re-checks a partial
    -- index's predicate against the row, so without it every entry cost a table
    -- read. Here and not in a migration of its own because it is the same round's
    -- history-depth work and 8 has run on no user's database.
    CREATE INDEX IF NOT EXISTS idx_clip_flavors_on_disk
        ON clip_flavors(byte_size, file_path) WHERE file_path IS NOT NULL;

    -- A deletion takes its trigrams out of the index instead of adding a tombstone.
    -- FTS5 by default records a delete as a marker in a new segment and reclaims the
    -- space only when a merge reaches the segment holding the original, and with the
    -- byte budget counting the database's real pages that garbage was paid for in
    -- clips: measured over 40,000 captures at a fixed budget, the history fell from
    -- ~5,700 clips to ~2,800 as `clip_search_data` grew sevenfold, recovering only at
    -- the next large merge — and, for text the clips shared, not within the run at
    -- all. With this it held between 5,200 and 6,400 throughout. It costs each delete
    -- a search of the segments it touches, ~0.25 ms an eviction in that run. A clip
    -- marked secret gains too: its old trigrams leave the index's segments at once
    -- rather than lingering behind a marker until a merge. Persistent — FTS5 keeps it
    -- in `clip_search_config` — and needs SQLite 3.42, which the bundled build is
    -- well past; an older FTS5 would report this table corrupt, which is why it is
    -- not something to set at runtime against a database another build might open.
    INSERT INTO clip_search(clip_search, rank) VALUES('secure-delete', 1);
    "#,
),
(
    9,
    r#"
    -- A delete you can take back (MAG-M55): a deleted clip keeps its row, stamped
    -- with when it was deleted, until `store::trash` erases it at the end of the
    -- window the user chose (`clipboard.keepDeletedForDays`).
    --
    -- **A column and not a second table, and that is forced rather than chosen.**
    -- `clips::sweep_orphaned_blobs` unlinks every file under the blob root that no
    -- `clip_flavors.file_path` names. A window that moved the row elsewhere and kept
    -- the file would be emptied by that sweep on a schedule nobody controls; a row
    -- that stays keeps its flavours, so its files stay referenced.
    --
    -- NULL for every existing clip, which is what "not deleted" means: an `ADD
    -- COLUMN` with no default touches no row, so this is instant on any history.
    --
    -- The value is `store::trash::stamp`'s millisecond ISO-8601, never the copy
    -- timestamps' second-resolution shape — it is compared only with itself and with
    -- the purge cutoff, which the same function writes, and it doubles as the batch
    -- id ⌘Z restores by (one delete or one clear is one stamp).
    ALTER TABLE clips ADD COLUMN deleted_at TEXT;

    -- Partial, so the live list pays nothing for it: every query that reads the list
    -- asks for `deleted_at IS NULL`, which this index cannot answer and does not have
    -- to. It serves the three questions only the window asks — the newest batch, a
    -- stamp collision, and the rows past the cutoff — each of which is a range over
    -- the few rows that are in the window rather than a scan of the history.
    CREATE INDEX IF NOT EXISTS idx_clips_deleted_at ON clips(deleted_at)
        WHERE deleted_at IS NOT NULL;

    -- 8's order indexes again, holding the live rows only — added at the merge of this
    -- migration with 8. Every read of the list asks for `deleted_at IS NULL` and stops at a
    -- page, but an index that holds the window makes it step over every held entry to reach
    -- the live ones behind: after a Clear the window is the whole history, and for the week
    -- it lasts the panel's first page cost 32 ms instead of 1.2 at 100,000 clips (debug,
    -- measured at the merge), growing with the history. Partial, so a held row is not in them,
    -- and `deleted_at` is a trailing key because SQLite re-checks a partial index's predicate
    -- against the row unless the index holds the column: without it the newest-first walk's
    -- horizon check stopped being covering. Same names, same orders, the same id key on the
    -- copy count's; every statement that reads them states the predicate
    -- (`search::tests::a_cleared_history_waiting_in_the_window_is_not_walked_by_the_first_page`
    -- and the plan tests hold that). Dropped and rebuilt rather than created beside 8's,
    -- because a full index nothing reads is a write on every capture.
    DROP INDEX IF EXISTS idx_clips_pinned_first_copied;
    DROP INDEX IF EXISTS idx_clips_pinned_last_copied;
    DROP INDEX IF EXISTS idx_clips_pinned_copy_count;
    CREATE INDEX IF NOT EXISTS idx_clips_pinned_first_copied
        ON clips(pinned DESC, first_copied_at DESC, deleted_at) WHERE deleted_at IS NULL;
    CREATE INDEX IF NOT EXISTS idx_clips_pinned_last_copied
        ON clips(pinned DESC, last_copied_at DESC, deleted_at) WHERE deleted_at IS NULL;
    CREATE INDEX IF NOT EXISTS idx_clips_pinned_copy_count
        ON clips(pinned DESC, copy_count DESC, id DESC, deleted_at) WHERE deleted_at IS NULL;

    -- What each clip costs the byte budget (`clipboard.maxTotalBytes`), stored on the clip so
    -- the budget is a sum (`store::cost`). Added at the merge of this migration with 8's byte
    -- budget, which measured SQLite's pages in use — and pages are not additive: removing a
    -- clip did not give back what adding it took, so at the budget a copy the plan admitted
    -- evicted every other clip and still left the history over, and a ⌘Z erased what it was
    -- meant to put back (the verifier, round 3). Every budget computation is now arithmetic on
    -- this column: evicting a clip frees exactly its cost.
    --
    -- `NOT NULL DEFAULT 0` touches no row; the `UPDATE` below then costs each existing clip
    -- from what it stores. This is `store::cost::COST_SQL` as it stood when this migration was
    -- written — frozen here, as a migration must be, and held to the live spelling by
    -- `cost::tests::every_spelling_of_the_cost_agrees`. One pass, a flavour-index range and a
    -- content-table lookup a clip; `the_cost_backfill_of_an_upgraded_history_is_fast` measures
    -- it at 100,000 clips. A clip the search backfill has not reached yet — an upgrade from
    -- before 7 — is charged the body the backfill will write for it (`cost::COST_SQL`'s doc), and
    -- `search::backfill_step` re-costs it exactly when it indexes it.
    ALTER TABLE clips ADD COLUMN cost INTEGER NOT NULL DEFAULT 0;
    UPDATE clips SET cost = 600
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
                END) / 2;

    -- The history's census: how many rows `clips` holds, how many of them are in the window,
    -- and the costs of each side — kept by triggers, so reading it costs one row at any depth.
    -- `live_cost` IS the byte budget's total (`clips::total_bytes`); `held_cost` is what the
    -- window would give back (`trash::held`). Counted on the spot they are a `COUNT(*)` and a
    -- `SUM` of the table — 33 ms at a million clips (8's own measurement) — after every capture.
    -- A count kept beside the table is the drift `clips::count` warns about only when
    -- application code keeps it; these are triggers, in the same transaction as the write that
    -- moves them, and `trash::tests::the_census_the_budget_reads_is_the_table_after_every_kind_of_write`
    -- holds them to the table.
    --
    -- A row's cost moves between the two sums when it enters or leaves the window, and within
    -- its side when it is recomputed (`cost::refresh`). Every existing clip is live: the
    -- window's column was added above, NULL everywhere.
    CREATE TABLE IF NOT EXISTS clip_census (
        id        INTEGER PRIMARY KEY CHECK (id = 1),
        rows      INTEGER NOT NULL,
        held      INTEGER NOT NULL,
        live_cost INTEGER NOT NULL,
        held_cost INTEGER NOT NULL
    );
    INSERT OR IGNORE INTO clip_census (id, rows, held, live_cost, held_cost)
        VALUES (1, (SELECT COUNT(*) FROM clips), 0, (SELECT COALESCE(SUM(cost), 0) FROM clips), 0);

    CREATE TRIGGER IF NOT EXISTS clip_census_insert AFTER INSERT ON clips BEGIN
        UPDATE clip_census
           SET rows = rows + 1,
               held = held + (new.deleted_at IS NOT NULL),
               live_cost = live_cost + CASE WHEN new.deleted_at IS NULL THEN new.cost ELSE 0 END,
               held_cost = held_cost + CASE WHEN new.deleted_at IS NULL THEN 0 ELSE new.cost END
         WHERE id = 1;
    END;

    CREATE TRIGGER IF NOT EXISTS clip_census_delete AFTER DELETE ON clips BEGIN
        UPDATE clip_census
           SET rows = rows - 1,
               held = held - (old.deleted_at IS NOT NULL),
               live_cost = live_cost - CASE WHEN old.deleted_at IS NULL THEN old.cost ELSE 0 END,
               held_cost = held_cost - CASE WHEN old.deleted_at IS NULL THEN 0 ELSE old.cost END
         WHERE id = 1;
    END;

    -- And the search index merges its segments sooner. FTS5 writes each insert as a new
    -- segment and merges them a level at a time once `automerge` (4 by default) are waiting;
    -- until a merge reaches them, a deleted clip's entries leave holes in segments and live
    -- clips' terms are stored once per segment. At a byte budget that churns the history, that
    -- is pages no clip's cost can count: `examples/cost_calibration.rs --residue` measured a
    -- text history's index swinging between 1.0x and 2.8x its merged size — the database up to
    -- 47% over the history's costs at the peaks — and with 2, between 1.0x and 2.1x (29%), at no
    -- measurable cost per capture (12,000 copies at a budget: 47.7 s, against 46.5–54.4 s). It
    -- also leaves a search fewer segments to read. Persistent, in `clip_search_config`, as 8's
    -- `secure-delete` is.
    INSERT INTO clip_search(clip_search, rank) VALUES('automerge', 2);

    CREATE TRIGGER IF NOT EXISTS clip_census_update AFTER UPDATE OF deleted_at, cost ON clips
    WHEN (old.deleted_at IS NULL) <> (new.deleted_at IS NULL) OR old.cost <> new.cost BEGIN
        UPDATE clip_census
           SET held = held + (new.deleted_at IS NOT NULL) - (old.deleted_at IS NOT NULL),
               live_cost = live_cost
                   + CASE WHEN new.deleted_at IS NULL THEN new.cost ELSE 0 END
                   - CASE WHEN old.deleted_at IS NULL THEN old.cost ELSE 0 END,
               held_cost = held_cost
                   + CASE WHEN new.deleted_at IS NULL THEN 0 ELSE new.cost END
                   - CASE WHEN old.deleted_at IS NULL THEN 0 ELSE old.cost END
         WHERE id = 1;
    END;
    "#,
), (
    // ── 10: sync (0.4.0) — the SYNC HALF, then the BOARDS AND SNIPPETS HALF (stream BS) ──
    //
    // The sync engine's own state: the merged lattice (never the clip rows — `sync/persist.rs`
    // says why), the counter, queued changes, read progress, cached content and the apply's
    // bookkeeping. Every table is `sync_`-prefixed and nothing outside `src/sync/` reads one, so
    // the boards and snippets tables can be appended to this same entry in any order. Every row
    // that holds clip content is sealed with a key derived from the Nest's secret; names are
    // HMACs. Keep in step with `sync::persist::SYNC_SCHEMA`, which
    // `a_store_at_the_latest_version_holds_every_sync_table` checks against a migrated store.
    //
    // **Frozen, both halves.** This is the third text 10 has had: pre-release builds ran the first
    // two and stamped them 10 as well ([`PRERELEASE_10`]), and 11 brings a history any of them left
    // up to this one. A change to either half now is a migration of its own.
    10,
    r#"
    CREATE TABLE sync_lattice (
        name   BLOB PRIMARY KEY,
        sealed BLOB NOT NULL
    ) WITHOUT ROWID;
    CREATE TABLE sync_state (
        key   TEXT PRIMARY KEY,
        value TEXT NOT NULL
    ) WITHOUT ROWID;
    CREATE TABLE sync_intents (
        seq    INTEGER PRIMARY KEY,
        sealed BLOB NOT NULL
    );
    CREATE TABLE sync_outbox (
        seq     INTEGER PRIMARY KEY,
        segment INTEGER NOT NULL,
        sealed  BLOB NOT NULL
    );
    CREATE INDEX idx_sync_outbox_segment ON sync_outbox(segment);
    CREATE TABLE sync_objects (
        key      TEXT PRIMARY KEY,
        salt     BLOB,
        records  INTEGER NOT NULL DEFAULT 0,
        complete INTEGER NOT NULL DEFAULT 0,
        seen_len INTEGER NOT NULL DEFAULT 0,
        stalls   INTEGER NOT NULL DEFAULT 0,
        failures INTEGER NOT NULL DEFAULT 0,
        verdict  TEXT
    ) WITHOUT ROWID;
    CREATE TABLE sync_content (
        name   BLOB PRIMARY KEY,
        sealed BLOB NOT NULL
    ) WITHOUT ROWID;
    CREATE TABLE sync_applied (
        name        BLOB PRIMARY KEY,
        fingerprint BLOB NOT NULL
    ) WITHOUT ROWID;

    -- ── 10, the BOARDS AND SNIPPETS half (stream BS) ──
    --
    -- Boards, their clips, and snippets (`docs/superpowers/specs/2026-10-29-boards-and-snippets-
    -- design.md` §2). Keep in step with `store::boards::SCHEMA` and `store::snippets::SCHEMA`, which
    -- `a_store_at_the_latest_version_holds_every_board_and_snippet_table` holds to this text.
    --
    -- A board's clips are references keyed by the clip's HASH, with no foreign key to `clips`: a
    -- clip copied on two Macs keeps a different id on each, and a membership synced in before its
    -- clip has to wait somewhere. The two triggers do what the cascade would: an erased clip leaves
    -- every board, and a re-keyed one (`clips::adopt_captioned_image`) takes its memberships along.
    -- `board_census` is the live unpinned clips on boards, each once, and their cost — what capture
    -- reads on every copy (`clips::boarded_unpinned_on`) — kept by triggers in the transaction of
    -- every write that moves it, as `clip_census` is (migration 9). A clip's own change is counted
    -- by its trigger, a membership's by the membership's; each asks the state after the other.
    -- Names are unique among LIVE rows only, so a board or snippet in its undo window does not hold
    -- its name. Nothing here touches an existing row: the migration costs the same on any history.
    CREATE TABLE boards (
        id         TEXT PRIMARY KEY,
        name       TEXT NOT NULL,
        fold       TEXT NOT NULL,
        position   TEXT NOT NULL,
        created_at TEXT NOT NULL,
        updated_at TEXT NOT NULL,
        deleted_at TEXT,
        meta_json  TEXT NOT NULL DEFAULT '{}'
    );
    CREATE UNIQUE INDEX idx_boards_fold    ON boards(fold) WHERE deleted_at IS NULL;
    CREATE INDEX        idx_boards_order   ON boards(position, id) WHERE deleted_at IS NULL;
    CREATE INDEX        idx_boards_deleted ON boards(deleted_at) WHERE deleted_at IS NOT NULL;
    CREATE TABLE board_clips (
        board_id  TEXT NOT NULL REFERENCES boards(id) ON DELETE CASCADE,
        clip_hash TEXT NOT NULL,
        position  TEXT NOT NULL,
        added_at  TEXT NOT NULL,
        PRIMARY KEY (board_id, clip_hash)
    ) WITHOUT ROWID;
    CREATE INDEX idx_board_clips_hash  ON board_clips(clip_hash);
    CREATE INDEX idx_board_clips_order ON board_clips(board_id, position, clip_hash);
    CREATE TABLE board_census (
        id   INTEGER PRIMARY KEY CHECK (id = 1),
        rows INTEGER NOT NULL,
        cost INTEGER NOT NULL
    );
    INSERT INTO board_census (id, rows, cost) VALUES (1, 0, 0);
    CREATE TRIGGER board_clips_follow_erasure AFTER DELETE ON clips BEGIN
        UPDATE board_census SET rows = rows - 1, cost = cost - old.cost
         WHERE id = 1 AND old.pinned = 0 AND old.deleted_at IS NULL
           AND EXISTS (SELECT 1 FROM board_clips WHERE clip_hash = old.hash);
        DELETE FROM board_clips WHERE clip_hash = old.hash;
    END;
    CREATE TRIGGER board_clips_follow_rekey AFTER UPDATE OF hash ON clips
    WHEN old.hash <> new.hash BEGIN
        UPDATE board_census SET rows = rows - 1, cost = cost - old.cost
         WHERE id = 1 AND old.pinned = 0 AND old.deleted_at IS NULL
           AND EXISTS (SELECT 1 FROM board_clips WHERE clip_hash = old.hash);
        UPDATE board_census SET rows = rows + 1, cost = cost + new.cost
         WHERE id = 1 AND new.pinned = 0 AND new.deleted_at IS NULL
           AND EXISTS (SELECT 1 FROM board_clips WHERE clip_hash = new.hash);
        INSERT OR IGNORE INTO board_clips (board_id, clip_hash, position, added_at)
            SELECT board_id, new.hash, position, added_at FROM board_clips WHERE clip_hash = old.hash;
        DELETE FROM board_clips WHERE clip_hash = old.hash;
    END;
    CREATE TRIGGER board_census_clip_added AFTER INSERT ON clips
    WHEN new.pinned = 0 AND new.deleted_at IS NULL
     AND EXISTS (SELECT 1 FROM board_clips WHERE clip_hash = new.hash) BEGIN
        UPDATE board_census SET rows = rows + 1, cost = cost + new.cost WHERE id = 1;
    END;
    CREATE TRIGGER board_census_clip_changed AFTER UPDATE OF pinned, deleted_at, cost ON clips
    WHEN old.hash = new.hash BEGIN
        UPDATE board_census
           SET rows = rows - (old.pinned = 0 AND old.deleted_at IS NULL) + (new.pinned = 0 AND new.deleted_at IS NULL),
               cost = cost - (old.pinned = 0 AND old.deleted_at IS NULL) * old.cost
                           + (new.pinned = 0 AND new.deleted_at IS NULL) * new.cost
         WHERE id = 1 AND EXISTS (SELECT 1 FROM board_clips WHERE clip_hash = new.hash);
    END;
    CREATE TRIGGER board_census_member_added AFTER INSERT ON board_clips
    WHEN NOT EXISTS (SELECT 1 FROM board_clips WHERE clip_hash = new.clip_hash AND board_id <> new.board_id) BEGIN
        UPDATE board_census
           SET rows = rows + 1, cost = cost + (SELECT c.cost FROM clips c WHERE c.hash = new.clip_hash)
         WHERE id = 1 AND EXISTS (SELECT 1 FROM clips c WHERE c.hash = new.clip_hash AND c.pinned = 0 AND c.deleted_at IS NULL);
    END;
    CREATE TRIGGER board_census_member_removed AFTER DELETE ON board_clips
    WHEN NOT EXISTS (SELECT 1 FROM board_clips WHERE clip_hash = old.clip_hash) BEGIN
        UPDATE board_census
           SET rows = rows - 1, cost = cost - (SELECT c.cost FROM clips c WHERE c.hash = old.clip_hash)
         WHERE id = 1 AND EXISTS (SELECT 1 FROM clips c WHERE c.hash = old.clip_hash AND c.pinned = 0 AND c.deleted_at IS NULL);
    END;
    CREATE TRIGGER board_census_member_rehashed AFTER UPDATE OF clip_hash ON board_clips
    WHEN old.clip_hash <> new.clip_hash BEGIN
        UPDATE board_census
           SET rows = rows - 1, cost = cost - (SELECT c.cost FROM clips c WHERE c.hash = old.clip_hash)
         WHERE id = 1 AND NOT EXISTS (SELECT 1 FROM board_clips WHERE clip_hash = old.clip_hash)
           AND EXISTS (SELECT 1 FROM clips c WHERE c.hash = old.clip_hash AND c.pinned = 0 AND c.deleted_at IS NULL);
        UPDATE board_census
           SET rows = rows + 1, cost = cost + (SELECT c.cost FROM clips c WHERE c.hash = new.clip_hash)
         WHERE id = 1 AND NOT EXISTS (SELECT 1 FROM board_clips WHERE clip_hash = new.clip_hash AND board_id <> new.board_id)
           AND EXISTS (SELECT 1 FROM clips c WHERE c.hash = new.clip_hash AND c.pinned = 0 AND c.deleted_at IS NULL);
    END;
    CREATE TABLE snippets (
        id         TEXT PRIMARY KEY,
        name       TEXT NOT NULL,
        fold       TEXT NOT NULL,
        body       TEXT NOT NULL DEFAULT '',
        secret     INTEGER NOT NULL DEFAULT 0,
        created_at TEXT NOT NULL,
        updated_at TEXT NOT NULL,
        used_at    TEXT,
        use_count  INTEGER NOT NULL DEFAULT 0,
        deleted_at TEXT,
        meta_json  TEXT NOT NULL DEFAULT '{}'
    );
    CREATE UNIQUE INDEX idx_snippets_fold    ON snippets(fold) WHERE deleted_at IS NULL;
    CREATE INDEX        idx_snippets_deleted ON snippets(deleted_at) WHERE deleted_at IS NOT NULL;
    "#,
), (
    // ── 11: 10's boards and snippets half again, for a history a pre-release build left at 10 ──
    //
    // 10 had three texts before 0.4.0 shipped, and every build that ran one stamped
    // `user_version = 10` ([`PRERELEASE_10`], then 10's own): the sync half alone (`da000c3`), then
    // boards and snippets without `board_census` (`01b4e98`), then all of it (`6eb9a8e`). A build at
    // 10 runs no migration on a history at 10, so a history an earlier build left there never got the
    // rest, and its first copy met no `board_census` — a plain error, on a schema that build did not
    // know, which `integrity::notice` calls damage; the next launch moved the whole history aside.
    // Editing 10 again could not reach those histories. A new number does.
    //
    // So this is 10's boards and snippets half once more, a no-op wherever it is already there, and
    // every one of those histories ends with the schema a new history gets (10 has just given a new
    // one all of it):
    // - tables and indexes `IF NOT EXISTS`, in 10's text to the byte. `sqlite_master` keeps a
    //   statement's text from the object's name on, so an object made here reads as one 10 made.
    // - every trigger dropped and made again in its final form: `01b4e98`'s erasure and re-key
    //   triggers did not count, and it had none of the census's.
    // - `board_census` counted from the boards as they stand, by `store::census`'s reading, frozen
    //   here: `01b4e98`'s boards were never counted, and a count is right whatever came before.
    // The sync half is the same in all three texts, so it is not repeated. Nothing here touches a clip
    // row: the count is one probe of `clips`' hash index per clip on a board, bounded by the boards'
    // caps rather than by the history. `migration_11_adds_nothing_to_the_schema_10_makes` holds this
    // text to 10's; the `upgrades_whole` tests open each history as its build left it.
    11,
    r#"
    CREATE TABLE IF NOT EXISTS boards (
        id         TEXT PRIMARY KEY,
        name       TEXT NOT NULL,
        fold       TEXT NOT NULL,
        position   TEXT NOT NULL,
        created_at TEXT NOT NULL,
        updated_at TEXT NOT NULL,
        deleted_at TEXT,
        meta_json  TEXT NOT NULL DEFAULT '{}'
    );
    CREATE UNIQUE INDEX IF NOT EXISTS idx_boards_fold    ON boards(fold) WHERE deleted_at IS NULL;
    CREATE INDEX        IF NOT EXISTS idx_boards_order   ON boards(position, id) WHERE deleted_at IS NULL;
    CREATE INDEX        IF NOT EXISTS idx_boards_deleted ON boards(deleted_at) WHERE deleted_at IS NOT NULL;
    CREATE TABLE IF NOT EXISTS board_clips (
        board_id  TEXT NOT NULL REFERENCES boards(id) ON DELETE CASCADE,
        clip_hash TEXT NOT NULL,
        position  TEXT NOT NULL,
        added_at  TEXT NOT NULL,
        PRIMARY KEY (board_id, clip_hash)
    ) WITHOUT ROWID;
    CREATE INDEX IF NOT EXISTS idx_board_clips_hash  ON board_clips(clip_hash);
    CREATE INDEX IF NOT EXISTS idx_board_clips_order ON board_clips(board_id, position, clip_hash);
    CREATE TABLE IF NOT EXISTS board_census (
        id   INTEGER PRIMARY KEY CHECK (id = 1),
        rows INTEGER NOT NULL,
        cost INTEGER NOT NULL
    );
    INSERT OR REPLACE INTO board_census (id, rows, cost)
        SELECT 1, COUNT(*), COALESCE(SUM(c.cost), 0)
          FROM (SELECT DISTINCT clip_hash FROM board_clips) m CROSS JOIN clips c ON c.hash = m.clip_hash
         WHERE c.pinned = 0 AND c.deleted_at IS NULL;
    DROP TRIGGER IF EXISTS board_clips_follow_erasure;
    CREATE TRIGGER board_clips_follow_erasure AFTER DELETE ON clips BEGIN
        UPDATE board_census SET rows = rows - 1, cost = cost - old.cost
         WHERE id = 1 AND old.pinned = 0 AND old.deleted_at IS NULL
           AND EXISTS (SELECT 1 FROM board_clips WHERE clip_hash = old.hash);
        DELETE FROM board_clips WHERE clip_hash = old.hash;
    END;
    DROP TRIGGER IF EXISTS board_clips_follow_rekey;
    CREATE TRIGGER board_clips_follow_rekey AFTER UPDATE OF hash ON clips
    WHEN old.hash <> new.hash BEGIN
        UPDATE board_census SET rows = rows - 1, cost = cost - old.cost
         WHERE id = 1 AND old.pinned = 0 AND old.deleted_at IS NULL
           AND EXISTS (SELECT 1 FROM board_clips WHERE clip_hash = old.hash);
        UPDATE board_census SET rows = rows + 1, cost = cost + new.cost
         WHERE id = 1 AND new.pinned = 0 AND new.deleted_at IS NULL
           AND EXISTS (SELECT 1 FROM board_clips WHERE clip_hash = new.hash);
        INSERT OR IGNORE INTO board_clips (board_id, clip_hash, position, added_at)
            SELECT board_id, new.hash, position, added_at FROM board_clips WHERE clip_hash = old.hash;
        DELETE FROM board_clips WHERE clip_hash = old.hash;
    END;
    DROP TRIGGER IF EXISTS board_census_clip_added;
    CREATE TRIGGER board_census_clip_added AFTER INSERT ON clips
    WHEN new.pinned = 0 AND new.deleted_at IS NULL
     AND EXISTS (SELECT 1 FROM board_clips WHERE clip_hash = new.hash) BEGIN
        UPDATE board_census SET rows = rows + 1, cost = cost + new.cost WHERE id = 1;
    END;
    DROP TRIGGER IF EXISTS board_census_clip_changed;
    CREATE TRIGGER board_census_clip_changed AFTER UPDATE OF pinned, deleted_at, cost ON clips
    WHEN old.hash = new.hash BEGIN
        UPDATE board_census
           SET rows = rows - (old.pinned = 0 AND old.deleted_at IS NULL) + (new.pinned = 0 AND new.deleted_at IS NULL),
               cost = cost - (old.pinned = 0 AND old.deleted_at IS NULL) * old.cost
                           + (new.pinned = 0 AND new.deleted_at IS NULL) * new.cost
         WHERE id = 1 AND EXISTS (SELECT 1 FROM board_clips WHERE clip_hash = new.hash);
    END;
    DROP TRIGGER IF EXISTS board_census_member_added;
    CREATE TRIGGER board_census_member_added AFTER INSERT ON board_clips
    WHEN NOT EXISTS (SELECT 1 FROM board_clips WHERE clip_hash = new.clip_hash AND board_id <> new.board_id) BEGIN
        UPDATE board_census
           SET rows = rows + 1, cost = cost + (SELECT c.cost FROM clips c WHERE c.hash = new.clip_hash)
         WHERE id = 1 AND EXISTS (SELECT 1 FROM clips c WHERE c.hash = new.clip_hash AND c.pinned = 0 AND c.deleted_at IS NULL);
    END;
    DROP TRIGGER IF EXISTS board_census_member_removed;
    CREATE TRIGGER board_census_member_removed AFTER DELETE ON board_clips
    WHEN NOT EXISTS (SELECT 1 FROM board_clips WHERE clip_hash = old.clip_hash) BEGIN
        UPDATE board_census
           SET rows = rows - 1, cost = cost - (SELECT c.cost FROM clips c WHERE c.hash = old.clip_hash)
         WHERE id = 1 AND EXISTS (SELECT 1 FROM clips c WHERE c.hash = old.clip_hash AND c.pinned = 0 AND c.deleted_at IS NULL);
    END;
    DROP TRIGGER IF EXISTS board_census_member_rehashed;
    CREATE TRIGGER board_census_member_rehashed AFTER UPDATE OF clip_hash ON board_clips
    WHEN old.clip_hash <> new.clip_hash BEGIN
        UPDATE board_census
           SET rows = rows - 1, cost = cost - (SELECT c.cost FROM clips c WHERE c.hash = old.clip_hash)
         WHERE id = 1 AND NOT EXISTS (SELECT 1 FROM board_clips WHERE clip_hash = old.clip_hash)
           AND EXISTS (SELECT 1 FROM clips c WHERE c.hash = old.clip_hash AND c.pinned = 0 AND c.deleted_at IS NULL);
        UPDATE board_census
           SET rows = rows + 1, cost = cost + (SELECT c.cost FROM clips c WHERE c.hash = new.clip_hash)
         WHERE id = 1 AND NOT EXISTS (SELECT 1 FROM board_clips WHERE clip_hash = new.clip_hash AND board_id <> new.board_id)
           AND EXISTS (SELECT 1 FROM clips c WHERE c.hash = new.clip_hash AND c.pinned = 0 AND c.deleted_at IS NULL);
    END;
    CREATE TABLE IF NOT EXISTS snippets (
        id         TEXT PRIMARY KEY,
        name       TEXT NOT NULL,
        fold       TEXT NOT NULL,
        body       TEXT NOT NULL DEFAULT '',
        secret     INTEGER NOT NULL DEFAULT 0,
        created_at TEXT NOT NULL,
        updated_at TEXT NOT NULL,
        used_at    TEXT,
        use_count  INTEGER NOT NULL DEFAULT 0,
        deleted_at TEXT,
        meta_json  TEXT NOT NULL DEFAULT '{}'
    );
    CREATE UNIQUE INDEX IF NOT EXISTS idx_snippets_fold    ON snippets(fold) WHERE deleted_at IS NULL;
    CREATE INDEX        IF NOT EXISTS idx_snippets_deleted ON snippets(deleted_at) WHERE deleted_at IS NOT NULL;
    "#,
), (
    // ── 12: malformed secrecy metadata fails closed in the search trigger ──
    //
    // Migration 12 was added during the 0.5.0 review run and no built app has run it yet. Amendment
    // 1'' therefore corrects this entry in place; after the first build containing it, this text is
    // frozen like every other migration (§1.6).
    //
    // Migration 5's trigger guarded only invalid JSON and a boolean `secret = true`. Rust's secrecy
    // parser also hides a non-object root, a wrong-typed secrecy boolean, and `derivedFromApps`
    // unless it is an array of strings. This trigger and backfill use that same semantic shape.
    //
    // Every JSON accessor is behind an outer `CASE json_valid` branch. The `json_each` input has a
    // nested safe fallback as well; SQLite does not promise boolean-expression short-circuiting.
    // A well-formed hidden row keeps only its already-scrubbed preview/name. Malformed metadata gets
    // an empty FTS body because none of its fields, including a purported label, can be trusted.
    12,
    r#"
    DROP TRIGGER IF EXISTS clip_search_secret;
    CREATE TRIGGER clip_search_secret AFTER UPDATE OF meta_json ON clips
    WHEN CASE
        WHEN NOT json_valid(new.meta_json) THEN 1
        WHEN json_type(new.meta_json) <> 'object' THEN 1
        WHEN COALESCE(json_type(new.meta_json, '$.secret') NOT IN ('true', 'false'), 0) THEN 1
        WHEN COALESCE(json_type(new.meta_json, '$.markedConcealed') NOT IN ('true', 'false'), 0) THEN 1
        WHEN COALESCE(json_type(new.meta_json, '$.derivedFromUncertain') NOT IN ('true', 'false'), 0) THEN 1
        WHEN COALESCE(json_type(new.meta_json, '$.derivedFromApps') <> 'array', 0) THEN 1
        WHEN EXISTS (
            SELECT 1
              FROM json_each(
                  CASE
                      WHEN json_valid(new.meta_json) THEN
                          CASE
                              WHEN json_type(new.meta_json) = 'object'
                               AND json_type(new.meta_json, '$.derivedFromApps') = 'array'
                                  THEN new.meta_json
                              ELSE '{"derivedFromApps":[]}'
                          END
                      ELSE '{"derivedFromApps":[]}'
                  END,
                  '$.derivedFromApps'
              )
             WHERE type <> 'text'
        ) THEN 1
        WHEN json_type(new.meta_json, '$.secret') = 'true' THEN 1
        ELSE 0
    END
    BEGIN
        DELETE FROM clip_search WHERE rowid = new.rowid;
        INSERT INTO clip_search (rowid, body)
            VALUES (
                new.rowid,
                CASE
                    WHEN NOT json_valid(new.meta_json) THEN ''
                    WHEN json_type(new.meta_json) <> 'object' THEN ''
                    WHEN COALESCE(json_type(new.meta_json, '$.secret') NOT IN ('true', 'false'), 0) THEN ''
                    WHEN COALESCE(json_type(new.meta_json, '$.markedConcealed') NOT IN ('true', 'false'), 0) THEN ''
                    WHEN COALESCE(json_type(new.meta_json, '$.derivedFromUncertain') NOT IN ('true', 'false'), 0) THEN ''
                    WHEN COALESCE(json_type(new.meta_json, '$.derivedFromApps') <> 'array', 0) THEN ''
                    WHEN EXISTS (
                        SELECT 1
                          FROM json_each(
                              CASE
                                  WHEN json_valid(new.meta_json) THEN
                                      CASE
                                          WHEN json_type(new.meta_json) = 'object'
                                           AND json_type(new.meta_json, '$.derivedFromApps') = 'array'
                                              THEN new.meta_json
                                          ELSE '{"derivedFromApps":[]}'
                                      END
                                  ELSE '{"derivedFromApps":[]}'
                              END,
                              '$.derivedFromApps'
                          )
                         WHERE type <> 'text'
                    ) THEN ''
                    ELSE new.preview_text
                END
            );
    END;

    DELETE FROM clip_search
     WHERE rowid IN (
        SELECT rowid
          FROM clips
         WHERE CASE
            WHEN NOT json_valid(meta_json) THEN 1
            WHEN json_type(meta_json) <> 'object' THEN 1
            WHEN COALESCE(json_type(meta_json, '$.secret') NOT IN ('true', 'false'), 0) THEN 1
            WHEN COALESCE(json_type(meta_json, '$.markedConcealed') NOT IN ('true', 'false'), 0) THEN 1
            WHEN COALESCE(json_type(meta_json, '$.derivedFromUncertain') NOT IN ('true', 'false'), 0) THEN 1
            WHEN COALESCE(json_type(meta_json, '$.derivedFromApps') <> 'array', 0) THEN 1
            WHEN EXISTS (
                SELECT 1
                  FROM json_each(
                      CASE
                          WHEN json_valid(meta_json) THEN
                              CASE
                                  WHEN json_type(meta_json) = 'object'
                                   AND json_type(meta_json, '$.derivedFromApps') = 'array'
                                      THEN meta_json
                                  ELSE '{"derivedFromApps":[]}'
                              END
                          ELSE '{"derivedFromApps":[]}'
                      END,
                      '$.derivedFromApps'
                  )
                 WHERE type <> 'text'
            ) THEN 1
            ELSE 0
         END
     );
    INSERT INTO clip_search (rowid, body)
        SELECT rowid, ''
          FROM clips
         WHERE CASE
            WHEN NOT json_valid(meta_json) THEN 1
            WHEN json_type(meta_json) <> 'object' THEN 1
            WHEN COALESCE(json_type(meta_json, '$.secret') NOT IN ('true', 'false'), 0) THEN 1
            WHEN COALESCE(json_type(meta_json, '$.markedConcealed') NOT IN ('true', 'false'), 0) THEN 1
            WHEN COALESCE(json_type(meta_json, '$.derivedFromUncertain') NOT IN ('true', 'false'), 0) THEN 1
            WHEN COALESCE(json_type(meta_json, '$.derivedFromApps') <> 'array', 0) THEN 1
            WHEN EXISTS (
                SELECT 1
                  FROM json_each(
                      CASE
                          WHEN json_valid(meta_json) THEN
                              CASE
                                  WHEN json_type(meta_json) = 'object'
                                   AND json_type(meta_json, '$.derivedFromApps') = 'array'
                                      THEN meta_json
                                  ELSE '{"derivedFromApps":[]}'
                              END
                          ELSE '{"derivedFromApps":[]}'
                      END,
                      '$.derivedFromApps'
                  )
                 WHERE type <> 'text'
            ) THEN 1
            ELSE 0
         END;
    "#,
), (
    // ── 13: the links' new scheme (0.5.1) ──
    //
    // 0.5.1 writes its links to a clip, a note and an attached file as `crate::links` spells them,
    // and reads no other spelling but in the provider gate (`bridge_0_5_0`, for the clip text this
    // leaves alone); 0.5.0 wrote them in the scheme below. So every stored text Dibs writes a link
    // into, or carries one into, is rewritten once, here:
    // - `messages.content`: a question's quoted context and @-chips, and an answer's citations —
    //   what the hide's sweep finds a hidden clip by (`conversations::redact_clip_on`);
    // - `conversations.title`, made from a thread's first question;
    // - `notes.title` and `notes.body`, and `snippets.body`: an answer kept as a note or a snippet;
    // - `saved_prompts.template`: a prompt, which may quote one.
    // And nothing else:
    // - never `clips.preview_text` or `clip_flavors`. A clip is what the user copied, and it is
    //   content-addressed (`clips.hash`, `board_clips.clip_hash`): rewriting its text would give it a
    //   new identity and take it off its boards. An old link inside a clip stays text;
    // - not the `meta_json` columns, which hold ids, not links;
    // - not `sync_*`, which hold sealed records, and no sync data exists to hold one;
    // - not `updated_at`: the rewrite is not an edit, and must not move a note in recency order.
    // `notes_fts_update` keeps the notes' search in step with the new text.
    13,
    r#"
    UPDATE messages
       SET content = replace(replace(replace(content,
               'magpie://clip/', 'dibs://clip/'), 'magpie://note/', 'dibs://note/'), 'magpie://file/', 'dibs://file/')
     WHERE content LIKE '%magpie://%';
    UPDATE conversations
       SET title = replace(replace(replace(title,
               'magpie://clip/', 'dibs://clip/'), 'magpie://note/', 'dibs://note/'), 'magpie://file/', 'dibs://file/')
     WHERE title LIKE '%magpie://%';
    UPDATE notes
       SET title = replace(replace(replace(title,
               'magpie://clip/', 'dibs://clip/'), 'magpie://note/', 'dibs://note/'), 'magpie://file/', 'dibs://file/'),
           body = replace(replace(replace(body,
               'magpie://clip/', 'dibs://clip/'), 'magpie://note/', 'dibs://note/'), 'magpie://file/', 'dibs://file/')
     WHERE title LIKE '%magpie://%' OR body LIKE '%magpie://%';
    UPDATE snippets
       SET body = replace(replace(replace(body,
               'magpie://clip/', 'dibs://clip/'), 'magpie://note/', 'dibs://note/'), 'magpie://file/', 'dibs://file/')
     WHERE body LIKE '%magpie://%';
    UPDATE saved_prompts
       SET template = replace(replace(replace(template,
               'magpie://clip/', 'dibs://clip/'), 'magpie://note/', 'dibs://note/'), 'magpie://file/', 'dibs://file/')
     WHERE template LIKE '%magpie://%';
    "#,
)];

/// **Migration 10 as pre-release builds ran it**, before it reached the text in [`MIGRATIONS`] —
/// every one stamped `user_version = 10`. Each is that commit's text to the byte (`git show
/// <commit>:src-tauri/src/store/migrations.rs`), never edited, because what it describes is what
/// such a build left on a Mac.
///
/// What reads them is `recovery`, which must know a schema one of them left as one Dibs wrote
/// ([`earlier_texts`], [`migrate_to_as`]): a plain error met on it is a repair that could not finish,
/// never damage, and moving the history aside for it is the loss 11 exists to prevent.
pub(super) const PRERELEASE_10: [(&str, &str); 2] = [
    // The sync half alone (S2, `feat(sync): SHARED FILES — migration 10's sync half…`), which the
    // sync streams' builds ran — s2-sync and s3-sync still have it.
    ("da000c3", r#"
    CREATE TABLE sync_lattice (
        name   BLOB PRIMARY KEY,
        sealed BLOB NOT NULL
    ) WITHOUT ROWID;
    CREATE TABLE sync_state (
        key   TEXT PRIMARY KEY,
        value TEXT NOT NULL
    ) WITHOUT ROWID;
    CREATE TABLE sync_intents (
        seq    INTEGER PRIMARY KEY,
        sealed BLOB NOT NULL
    );
    CREATE TABLE sync_outbox (
        seq     INTEGER PRIMARY KEY,
        segment INTEGER NOT NULL,
        sealed  BLOB NOT NULL
    );
    CREATE INDEX idx_sync_outbox_segment ON sync_outbox(segment);
    CREATE TABLE sync_objects (
        key      TEXT PRIMARY KEY,
        salt     BLOB,
        records  INTEGER NOT NULL DEFAULT 0,
        complete INTEGER NOT NULL DEFAULT 0,
        seen_len INTEGER NOT NULL DEFAULT 0,
        stalls   INTEGER NOT NULL DEFAULT 0,
        failures INTEGER NOT NULL DEFAULT 0,
        verdict  TEXT
    ) WITHOUT ROWID;
    CREATE TABLE sync_content (
        name   BLOB PRIMARY KEY,
        sealed BLOB NOT NULL
    ) WITHOUT ROWID;
    CREATE TABLE sync_applied (
        name        BLOB PRIMARY KEY,
        fingerprint BLOB NOT NULL
    ) WITHOUT ROWID;
    "#),
    // Boards and snippets added, but not `board_census`, and with the erasure and re-key triggers in
    // their first form (BS, `shared(migrations.rs): migration 10's boards and snippets half`).
    ("01b4e98", r#"
    CREATE TABLE sync_lattice (
        name   BLOB PRIMARY KEY,
        sealed BLOB NOT NULL
    ) WITHOUT ROWID;
    CREATE TABLE sync_state (
        key   TEXT PRIMARY KEY,
        value TEXT NOT NULL
    ) WITHOUT ROWID;
    CREATE TABLE sync_intents (
        seq    INTEGER PRIMARY KEY,
        sealed BLOB NOT NULL
    );
    CREATE TABLE sync_outbox (
        seq     INTEGER PRIMARY KEY,
        segment INTEGER NOT NULL,
        sealed  BLOB NOT NULL
    );
    CREATE INDEX idx_sync_outbox_segment ON sync_outbox(segment);
    CREATE TABLE sync_objects (
        key      TEXT PRIMARY KEY,
        salt     BLOB,
        records  INTEGER NOT NULL DEFAULT 0,
        complete INTEGER NOT NULL DEFAULT 0,
        seen_len INTEGER NOT NULL DEFAULT 0,
        stalls   INTEGER NOT NULL DEFAULT 0,
        failures INTEGER NOT NULL DEFAULT 0,
        verdict  TEXT
    ) WITHOUT ROWID;
    CREATE TABLE sync_content (
        name   BLOB PRIMARY KEY,
        sealed BLOB NOT NULL
    ) WITHOUT ROWID;
    CREATE TABLE sync_applied (
        name        BLOB PRIMARY KEY,
        fingerprint BLOB NOT NULL
    ) WITHOUT ROWID;

    -- ── 10, the BOARDS AND SNIPPETS half (stream BS) ──
    --
    -- Boards, their clips, and snippets (`docs/superpowers/specs/2026-10-29-boards-and-snippets-
    -- design.md` §2). Keep in step with `store::boards::SCHEMA` and `store::snippets::SCHEMA`, which
    -- `a_store_at_the_latest_version_holds_every_board_and_snippet_table` holds to this text.
    --
    -- A board's clips are references keyed by the clip's HASH, with no foreign key to `clips`: a
    -- clip copied on two Macs keeps a different id on each, and a membership synced in before its
    -- clip has to wait somewhere. The two triggers do what the cascade would: an erased clip leaves
    -- every board, and a re-keyed one (`clips::adopt_captioned_image`) takes its memberships along.
    -- Names are unique among LIVE rows only, so a board or snippet in its undo window does not hold
    -- its name. Nothing here touches an existing row: the migration costs the same on any history.
    CREATE TABLE boards (
        id         TEXT PRIMARY KEY,
        name       TEXT NOT NULL,
        fold       TEXT NOT NULL,
        position   TEXT NOT NULL,
        created_at TEXT NOT NULL,
        updated_at TEXT NOT NULL,
        deleted_at TEXT,
        meta_json  TEXT NOT NULL DEFAULT '{}'
    );
    CREATE UNIQUE INDEX idx_boards_fold    ON boards(fold) WHERE deleted_at IS NULL;
    CREATE INDEX        idx_boards_order   ON boards(position, id) WHERE deleted_at IS NULL;
    CREATE INDEX        idx_boards_deleted ON boards(deleted_at) WHERE deleted_at IS NOT NULL;
    CREATE TABLE board_clips (
        board_id  TEXT NOT NULL REFERENCES boards(id) ON DELETE CASCADE,
        clip_hash TEXT NOT NULL,
        position  TEXT NOT NULL,
        added_at  TEXT NOT NULL,
        PRIMARY KEY (board_id, clip_hash)
    ) WITHOUT ROWID;
    CREATE INDEX idx_board_clips_hash  ON board_clips(clip_hash);
    CREATE INDEX idx_board_clips_order ON board_clips(board_id, position, clip_hash);
    CREATE TRIGGER board_clips_follow_erasure AFTER DELETE ON clips BEGIN
        DELETE FROM board_clips WHERE clip_hash = old.hash;
    END;
    CREATE TRIGGER board_clips_follow_rekey AFTER UPDATE OF hash ON clips
    WHEN old.hash <> new.hash BEGIN
        INSERT OR IGNORE INTO board_clips (board_id, clip_hash, position, added_at)
            SELECT board_id, new.hash, position, added_at FROM board_clips WHERE clip_hash = old.hash;
        DELETE FROM board_clips WHERE clip_hash = old.hash;
    END;
    CREATE TABLE snippets (
        id         TEXT PRIMARY KEY,
        name       TEXT NOT NULL,
        fold       TEXT NOT NULL,
        body       TEXT NOT NULL DEFAULT '',
        secret     INTEGER NOT NULL DEFAULT 0,
        created_at TEXT NOT NULL,
        updated_at TEXT NOT NULL,
        used_at    TEXT,
        use_count  INTEGER NOT NULL DEFAULT 0,
        deleted_at TEXT,
        meta_json  TEXT NOT NULL DEFAULT '{}'
    );
    CREATE UNIQUE INDEX idx_snippets_fold    ON snippets(fold) WHERE deleted_at IS NULL;
    CREATE INDEX        idx_snippets_deleted ON snippets(deleted_at) WHERE deleted_at IS NOT NULL;
    "#),
];

/// Reads the schema version SQLite already thinks it's at, so callers can
/// tell "freshly created" (0) apart from "already migrated" without a schema
/// lookup — this is what makes `run_migrations` idempotent.
pub fn current_version(conn: &Connection) -> Result<u32> {
    let v: u32 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    Ok(v)
}

/// `Err(StoreError::NewerSchema)` when the database is at a version past `supported` — written
/// by a newer version of Dibs. A read of `PRAGMA user_version` and nothing else, so
/// `Store::open` can ask it before any pragma that writes.
pub(super) fn refuse_newer(conn: &Connection, supported: u32) -> Result<()> {
    let found = current_version(conn)?;
    if found > supported {
        return Err(StoreError::NewerSchema { found, supported, backup: None });
    }
    Ok(())
}

/// What a copy taken before migrating is called: `dibs.db.pre-v<N>`, `N` the version the
/// migrations were taking it to.
const BACKUP_INFIX: &str = ".pre-v";

/// How many copies taken before a migration are kept: the newest two.
const BACKUPS_KEPT: usize = 2;

/// `dibs.db.pre-v<target>`.
pub fn backup_path(db: &Path, target: u32) -> PathBuf {
    let mut name = db.as_os_str().to_os_string();
    name.push(format!("{BACKUP_INFIX}{target}"));
    PathBuf::from(name)
}

/// The copies beside `db`, newest migration first.
pub fn backups(db: &Path) -> Vec<(u32, PathBuf)> {
    let (Some(dir), Some(name)) = (db.parent(), db.file_name()) else {
        return Vec::new();
    };
    let prefix = format!("{}{BACKUP_INFIX}", name.to_string_lossy());
    let mut found: Vec<(u32, PathBuf)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .filter_map(|path| {
            let target = path.file_name()?.to_string_lossy().strip_prefix(&prefix)?.parse().ok()?;
            Some((target, path))
        })
        .collect();
    found.sort_by_key(|(target, _)| std::cmp::Reverse(*target));
    found
}

/// Copy the history aside before any pending migration runs — and only then.
///
/// **Why:** an update's first launch migrates the file, and if that build then fails to start
/// the handover's waiter brings the previous version back (`instance`), which now refuses the
/// file it was using a minute ago (`StoreError::NewerSchema`). Without a copy from before the
/// migration, the only way out was the build that had just failed. The copy is what
/// `usable_backup` finds for that older build, and what its alert tells the user to restore.
///
/// `VACUUM INTO`, SQLite's online, transactionally consistent copy — the backup API's result,
/// without a new rusqlite feature — and one that leaves out free pages, so clips erased before
/// it are not in it. Into a 0600 file made first (`private_files::create_file`), renamed into
/// place only once whole. **A copy that cannot be made stops the migration**
/// (`StoreError::Sqlite` — a full disk is `SQLITE_FULL`, and its alert says so): migrating
/// without it is the lockout this exists to prevent, and refusing leaves the file at a version
/// the previous build still opens.
///
/// On the main thread, in `setup`, before any window: seconds on a long history, and minutes when
/// the file is not in the page cache (`tests::the_copy_before_migrating_costs`; the table is on
/// `startup::UPGRADE_NOTICE_AFTER`), so the launch says it is upgrading once it has taken longer
/// than a moment (`startup::while_upgrading`). A kill or a full disk part-way leaves the history as
/// it was and no copy offered (`a_launch_killed_while_copying_…`, `a_copy_the_disk_cannot_finish_…`).
///
/// Nothing for a new database (version 0) or one already current. The newest
/// [`BACKUPS_KEPT`] are kept; and because each holds the history as it was, they are not kept
/// past the delete window ([`forget_backups`] from `trash::purge_trash`) and are erased with
/// everything else by "Erase everything now" and "Clear history when Dibs quits"
/// (`trash::forget_everything`).
pub(super) fn back_up_before_migrating(conn: &Connection, db: &Path) -> Result<Option<PathBuf>> {
    let version = current_version(conn)?;
    if version == 0 || version >= LATEST_VERSION {
        return Ok(None);
    }
    let target = backup_path(db, LATEST_VERSION);
    let mut partial = target.as_os_str().to_os_string();
    partial.push(".partial");
    let partial = PathBuf::from(partial);
    let _ = std::fs::remove_file(&partial);
    crate::private_files::create_file(&partial)?;
    let copied = conn
        .execute("VACUUM INTO ?1", [partial.to_string_lossy()])
        .map_err(StoreError::from)
        .and_then(|_| std::fs::rename(&partial, &target).map_err(StoreError::from));
    if let Err(e) = copied {
        let _ = std::fs::remove_file(&partial);
        tracing::error!("could not copy the history aside before migrating it: {e}");
        return Err(e);
    }
    tracing::info!("copied the history at version {version} to {} before migrating", target.display());
    for (_, older) in backups(db).into_iter().skip(BACKUPS_KEPT) {
        if let Err(e) = std::fs::remove_file(&older) {
            tracing::warn!("could not remove an older copy of the history, {}: {e}", older.display());
        }
    }
    Ok(Some(target))
}

/// What a database file's header says, read as bytes before anything opens it — so asking writes
/// nothing, not even the `-shm` a read-only connection to a WAL file would make.
struct Header {
    /// File format bytes 18 and 19 both 2: the file is in WAL mode, as every history Dibs has
    /// opened is (`Store::apply_pragmas`). 1 is a rollback-journal file — which is what `VACUUM
    /// INTO` writes, so a copy taken before a migration is one until something opens it.
    wal: bool,
    /// `PRAGMA user_version`, at offset 60, as of the last checkpoint.
    user_version: u32,
}

fn header(db: &Path) -> Option<Header> {
    use std::io::Read;
    let mut bytes = [0u8; 100];
    std::fs::File::open(db).ok()?.read_exact(&mut bytes).ok()?;
    if &bytes[..16] != b"SQLite format 3\0" {
        return None;
    }
    Some(Header {
        wal: bytes[18] == 2 && bytes[19] == 2,
        user_version: u32::from_be_bytes([bytes[60], bytes[61], bytes[62], bytes[63]]),
    })
}

/// Whether `db` is a copy [`back_up_before_migrating`] took, put back in the history's place by
/// hand — the newer-version alert's way back (`startup::for_database`) — and not yet opened: an
/// Dibs history in rollback-journal mode. Asked by `Store::open` before it switches the file to
/// WAL, which is what makes the answer `false` from then on.
pub(super) fn is_a_copy_put_back(db: &Path) -> bool {
    header(db).is_some_and(|h| !h.wal && h.user_version >= 1)
}

/// Whether opening `db` will migrate it — and so copy it aside first ([`back_up_before_migrating`]),
/// which on a large history takes longer than a handover waits for a successor
/// (`instance::report_opening_if_migrating`). Read from the header alone, before anything opens
/// the file.
pub fn will_migrate(db: &Path) -> bool {
    header(db).is_some_and(|h| (1..LATEST_VERSION).contains(&h.user_version))
}

/// The newest copy beside `db` that a build knowing versions up to `supported` can open: its
/// own `user_version` (read-only — the copy is a rollback-journal file, so nothing is created
/// beside it) is at least 1 and at most `supported`.
pub fn usable_backup(db: &Path, supported: u32) -> Option<PathBuf> {
    backups(db).into_iter().map(|(_, path)| path).find(|path| {
        rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .and_then(|copy| copy.query_row("PRAGMA user_version", [], |r| r.get::<_, u32>(0)))
            .is_ok_and(|version| (1..=supported).contains(&version))
    })
}

/// A copy [`back_up_before_migrating`] was killed while making: `dibs.db.pre-v<N>.partial`.
/// Never whole, so never one of [`backups`] and never offered as a way back.
const PARTIAL_SUFFIX: &str = ".partial";

/// The copies beside `db` that were never finished — a launch killed mid-`VACUUM INTO` (the
/// handover's SIGTERM is the likely one) leaves one, and [`backups`], which reads a version where
/// the name ends, never matched it.
fn partial_backups(db: &Path) -> Vec<PathBuf> {
    let (Some(dir), Some(name)) = (db.parent(), db.file_name()) else {
        return Vec::new();
    };
    let prefix = format!("{}{BACKUP_INFIX}", name.to_string_lossy());
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .filter(|path| {
            path.file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .and_then(|n| n.strip_prefix(&prefix)?.strip_suffix(PARTIAL_SUFFIX).map(str::to_owned))
                .is_some_and(|version| !version.is_empty() && version.bytes().all(|b| b.is_ascii_digit()))
        })
        .collect()
}

/// Remove the copies beside `db` — all of them, or those last written before `before`. Logged,
/// never fatal.
///
/// **And every unfinished one, whatever `before` says** ([`partial_backups`]). It holds as much of
/// the history as the copy had reached when it was killed — so an erase of everything that left
/// it left those clips on disk — and it is of no use as a way back. Nothing is making one when
/// this runs: copies are made only while the store opens, before the purge's first tick and
/// before any erase.
pub fn forget_backups(db: &Path, before: Option<std::time::SystemTime>) {
    for partial in partial_backups(db) {
        match std::fs::remove_file(&partial) {
            Ok(()) => tracing::info!("removed an unfinished copy of the history at {}", partial.display()),
            Err(e) => tracing::warn!("could not remove {}: {e}", partial.display()),
        }
    }
    for (_, copy) in backups(db) {
        let old = before.is_none_or(|before| {
            std::fs::metadata(&copy).and_then(|m| m.modified()).is_ok_and(|written| written < before)
        });
        if old {
            match std::fs::remove_file(&copy) {
                Ok(()) => tracing::info!("removed the copy of the history at {}", copy.display()),
                Err(e) => tracing::warn!("could not remove {}: {e}", copy.display()),
            }
        }
    }
}

/// Applies every migration newer than the database's current version, in
/// order. Safe to call on every startup — including ones where nothing has
/// changed — which is what lets `Store::open` call this unconditionally
/// instead of the caller having to know whether this is a first run.
pub fn run_migrations(conn: &Connection) -> Result<()> {
    apply(conn, MIGRATIONS)
}

/// Applies the migrations up to and including `version` to `conn`, a database with no schema yet —
/// on a scratch one, the schema Dibs writes at that version, from the migrations themselves
/// rather than a copy of them (`recovery`, which compares a history that will not open against
/// it). `false`, and nothing applied, for a version no migration ends at, which no build has
/// written.
///
/// Exact because this file is append-only: a shipped migration is never edited, so every history
/// at `user_version = N` holds the schema the first `N` migrations make, whichever builds ran them —
/// **except at 10**, which pre-release builds also stamped on the texts in [`PRERELEASE_10`]
/// ([`migrate_to_as`]). Not through [`apply`], whose "applied migration N" lines would put migrations
/// in the log of a launch that ran none on the user's history.
pub(super) fn migrate_to(conn: &Connection, version: u32) -> Result<bool> {
    migrate_with(conn, version, None)
}

/// [`migrate_to`], with `text` in place of migration `version`'s own: the schema a pre-release build
/// that ran `text` as `version` left ([`earlier_texts`]).
pub(super) fn migrate_to_as(conn: &Connection, version: u32, text: &str) -> Result<bool> {
    migrate_with(conn, version, Some(text))
}

/// The texts migration `version` had on pre-release builds before it reached the one in
/// [`MIGRATIONS`], each with the commit it is from: [`PRERELEASE_10`] for 10, none for any other.
pub(super) fn earlier_texts(version: u32) -> &'static [(&'static str, &'static str)] {
    match version {
        10 => &PRERELEASE_10,
        _ => &[],
    }
}

fn migrate_with(conn: &Connection, version: u32, last_text: Option<&str>) -> Result<bool> {
    let Some(last) = MIGRATIONS.iter().position(|(target, _)| *target == version) else {
        return Ok(false);
    };
    for (index, (target, sql)) in MIGRATIONS[..=last].iter().enumerate() {
        let sql = if index == last { last_text.unwrap_or(sql) } else { sql };
        conn.execute_batch(sql)
            .map_err(|source| StoreError::Migration { version: *target, source })?;
    }
    conn.pragma_update(None, "user_version", version)?;
    Ok(true)
}

/// The runner, over any list, so a test can hand it a migration that fails halfway.
///
/// **Every pending migration, and the version bump, in one transaction.** Why that matters
/// more now than when the runner was written: a handover waits for the next build to report
/// that it is capturing and then SIGTERMs it (`instance.rs`), and the first launch after an
/// update is exactly when migrations run. SQLite DDL is transactional and so is
/// `PRAGMA user_version`, so a launch killed or failing part-way rolls back whole and is
/// simply applied again on the next launch. `IMMEDIATE` takes the write lock up front, so a
/// second process cannot interleave writes between the statements of a migration.
///
/// One transaction for all of them, not one each (fx-mig's re-check, 2026-10-30): a 0.3.0
/// history's first launch of 0.4.0 runs two, 10 and 11, and one that stopped between them left
/// the history at 10 — which 0.3.0, the build the handover's waiter falls back to, refuses — and
/// the next launch, finding it at 10, copied it again over the copy at 9
/// ([`back_up_before_migrating`]), so 0.3.0's alert had nothing left to offer. Whole, a stopped
/// launch leaves the history at the version it started from: the previous release opens it as
/// it is, and the next launch's copy is of that version again
/// (`a_launch_whose_upgrade_stops_part_way_keeps_the_copy_the_previous_release_opens`).
///
/// A database already past the list's last entry is refused before anything runs
/// ([`refuse_newer`]): skipping every migration "already applied" and carrying on is how an
/// older build came to write into a newer schema.
fn apply(conn: &Connection, migrations: &[(u32, &str)]) -> Result<()> {
    let latest = migrations.last().map_or(0, |(version, _)| *version);
    refuse_newer(conn, latest)?;
    let version = current_version(conn)?;
    let pending: Vec<(u32, &str)> = migrations.iter().copied().filter(|(target, _)| *target > version).collect();
    let Some(&(last, _)) = pending.last() else {
        return Ok(());
    };

    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
    for (target, sql) in &pending {
        tx.execute_batch(sql)
            .map_err(|source| StoreError::Migration { version: *target, source })?;
    }
    tx.pragma_update(None, "user_version", last)?;
    tx.commit()?;
    for (target, _) in &pending {
        tracing::info!("applied migration {target}");
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Store;

    #[test]
    fn migrations_create_the_expected_tables() {
        let store = Store::open_in_memory().unwrap();
        let conn = store.conn();

        let mut names: Vec<String> = conn
            .prepare("SELECT name FROM sqlite_master WHERE type IN ('table','view') AND name NOT LIKE 'sqlite_%'")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        names.sort();

        for expected in [
            "clips",
            "clip_flavors",
            "clip_search",
            "clip_search_backfill",
            "action_usage",
            "conversations",
            "messages",
            "saved_prompts",
            "notes",
            "notes_fts",
            "query_latches",
            "boards",
            "board_clips",
            "board_census",
            "snippets",
        ] {
            assert!(names.contains(&expected.to_string()), "missing table {expected}; got {names:?}");
        }
    }

    #[test]
    fn the_index_nothing_queried_is_gone_rather_than_still_being_written_to() {
        // Migration 1 built `clips_fts` and three triggers to keep it current, and no
        // query in the app ever said `MATCH` against it. Every capture paid for it.
        // Migration 5 replaces it, so its absence is the assertion — a leftover table
        // would be a write on every insert for an index with no reader.
        let store = Store::open_in_memory().unwrap();
        let conn = store.conn();

        let leftovers: Vec<String> = conn
            .prepare("SELECT name FROM sqlite_master WHERE name LIKE 'clips_fts%'")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();

        assert!(leftovers.is_empty(), "clips_fts survived migration 5: {leftovers:?}");
    }

    #[test]
    fn migrations_are_idempotent() {
        let store = Store::open_in_memory().unwrap();
        // Running again must be a no-op, not an error — this is what makes
        // app restart safe.
        run_migrations(&store.conn()).unwrap();
        run_migrations(&store.conn()).unwrap();
        assert_eq!(current_version(&store.conn()).unwrap(), LATEST_VERSION);
    }

    #[test]
    fn the_search_index_matches_inside_a_word_and_not_only_at_one() {
        // The tokenizer choice, asserted at the schema level: `unicode61` would
        // answer 'brown' and refuse 'rown', which is a recall regression against the
        // `LIKE '%…%'` filter migration 5 replaces. `trigram` is what makes a phrase
        // query a substring search.
        let store = Store::open_in_memory().unwrap();
        let conn = store.conn();

        conn.execute(
            "INSERT INTO clips (id, kind, hash, preview_text, first_copied_at, last_copied_at, copy_count, pinned, meta_json)
             VALUES ('01', 'text', 'h1', 'x', '2026-09-14T10:00:00Z', '2026-09-14T10:00:00Z', 1, 0, '{}')",
            [],
        ).unwrap();
        // Written by hand, because the index is filled by `store::search` rather than
        // by an insert trigger: the full text is not in `clips` for a trigger to read.
        conn.execute(
            "INSERT INTO clip_search (rowid, body) VALUES ((SELECT rowid FROM clips WHERE id = '01'), 'the quick brown fox')",
            [],
        )
        .unwrap();

        let found: String = conn
            .query_row(
                "SELECT c.id FROM clip_search JOIN clips c ON c.rowid = clip_search.rowid
                  WHERE clip_search MATCH '\"rown f\"'",
                [],
                |r| r.get(0),
            )
            .unwrap();

        assert_eq!(found, "01");
    }

    #[test]
    fn migration_after_11_scrubs_every_malformed_secrecy_shape_in_wal_and_is_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("malformed-secrecy.db");
        let conn = Connection::open(&db).unwrap();
        let journal: String = conn
            .pragma_query_value(None, "journal_mode", |row| row.get(0))
            .unwrap();
        assert_ne!(journal.to_ascii_lowercase(), "wal", "the fixture did not choose its mode");
        conn.pragma_update(None, "journal_mode", "WAL").unwrap();
        assert!(migrate_to(&conn, 11).unwrap(), "the historical version-11 schema exists");

        let insert = |id: &str, hash: &str, body: &str| {
            conn.execute(
                "INSERT INTO clips (id, kind, hash, preview_text, first_copied_at, last_copied_at, copy_count, pinned, meta_json)
                 VALUES (?1, 'text', ?2, ?3, '2026-11-18T10:00:00Z', '2026-11-18T10:00:00Z', 1, 0, '{}')",
                [id, hash, body],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO clip_search (rowid, body) VALUES ((SELECT rowid FROM clips WHERE id = ?1), ?2)",
                [id, body],
            )
            .unwrap();
        };
        let hits = |term: &str| -> i64 {
            conn.query_row(
                "SELECT COUNT(*) FROM clip_search WHERE clip_search MATCH ?1",
                [format!("\"{term}\"")],
                |row| row.get(0),
            )
            .unwrap()
        };
        let malformed = [
            ("invalidjson", "{"),
            ("nullroot", "null"),
            ("arrayroot", "[]"),
            ("scalarroot", "\"metadata\""),
            ("wrongsecret", r#"{"secret":"true"}"#),
            ("nullsecret", r#"{"secret":null}"#),
            ("wrongmarked", r#"{"markedConcealed":"yes"}"#),
            ("wrongderivedflag", r#"{"derivedFromUncertain":1}"#),
            ("wrongapps", r#"{"derivedFromApps":"com.work"}"#),
            ("mixedapps", r#"{"derivedFromApps":["com.work",7]}"#),
        ];

        for (index, (term, meta)) in malformed.iter().enumerate() {
            let id = format!("malformed-{index:02}");
            insert(&id, &format!("hash-{index:02}"), term);
            conn.execute(
                "UPDATE clips SET meta_json = ?2 WHERE id = ?1",
                rusqlite::params![id, meta],
            )
                .unwrap();
            assert_eq!(
                hits(term),
                1,
                "version 11 is not the vulnerable premise for {meta}"
            );
        }
        insert("shown", "hash-shown", "showncontrol");

        run_migrations(&conn).unwrap();
        run_migrations(&conn).unwrap();

        assert_eq!(current_version(&conn).unwrap(), LATEST_VERSION);
        let mode: String = conn
            .pragma_query_value(None, "journal_mode", |row| row.get(0))
            .unwrap();
        assert_eq!(mode.to_ascii_lowercase(), "wal");
        for (term, meta) in &malformed {
            assert_eq!(hits(term), 0, "the upgrade left {meta} searchable");
        }
        assert_eq!(hits("showncontrol"), 1, "the malformed scrub removed a shown row");

        for (index, (term, meta)) in malformed.iter().enumerate() {
            let term = format!("fresh{term}");
            let id = format!("fresh-malformed-{index:02}");
            insert(&id, &format!("fresh-hash-{index:02}"), &term);
            conn.execute(
                "UPDATE clips SET meta_json = ?2 WHERE id = ?1",
                rusqlite::params![id, meta],
            )
                .unwrap();
            assert_eq!(hits(&term), 0, "the replacement trigger left {meta} searchable");
        }
    }

    #[test]
    fn deleting_a_clip_takes_its_search_index_entry_with_it() {
        // The trigger, at the level it is written. Eviction deletes in bulk from three
        // budgets, so an index entry left behind is a search hit for a row that is no
        // longer there.
        let store = Store::open_in_memory().unwrap();
        let conn = store.conn();

        conn.execute(
            "INSERT INTO clips (id, kind, hash, preview_text, first_copied_at, last_copied_at, copy_count, pinned, meta_json)
             VALUES ('01', 'text', 'h1', 'x', '2026-09-14T10:00:00Z', '2026-09-14T10:00:00Z', 1, 0, '{}')",
            [],
        ).unwrap();
        conn.execute(
            "INSERT INTO clip_search (rowid, body) VALUES ((SELECT rowid FROM clips WHERE id = '01'), 'findable')",
            [],
        )
        .unwrap();

        conn.execute("DELETE FROM clips WHERE id = '01'", []).unwrap();

        let left: i64 = conn
            .query_row("SELECT count(*) FROM clip_search", [], |r| r.get(0))
            .unwrap();
        assert_eq!(left, 0);
    }

    #[test]
    fn the_last_migration_is_the_one_user_version_reports() {
        // The criterion this file's task was amended to carry asks for
        // `LATEST_VERSION` and not for a literal, because three numbers in the
        // version it replaced were wrong. So this reads the constant and the
        // table and compares them to each other, which cannot go stale.
        let store = Store::open_in_memory().unwrap();
        assert_eq!(current_version(&store.conn()).unwrap(), LATEST_VERSION);
        let (last, _) = MIGRATIONS.last().expect("at least one migration");
        assert_eq!(*last, LATEST_VERSION, "the table's last version is the constant");
        let versions: Vec<u32> = MIGRATIONS.iter().map(|(v, _)| *v).collect();
        assert!(
            versions.windows(2).all(|w| w[0] + 1 == w[1]),
            "the versions are consecutive from 1: {versions:?}"
        );
    }

    #[test]
    fn the_search_index_folds_diacritics_at_the_tokenizer() {
        // The migration's whole subject, read off the schema SQLite actually
        // built rather than off the string this file passed it: a `CREATE VIRTUAL
        // TABLE` whose tokenizer argument SQLite ignored would still leave the
        // text in `sqlite_master`.
        let store = Store::open_in_memory().unwrap();
        let conn = store.conn();

        let sql: String = conn
            .query_row(
                "SELECT sql FROM sqlite_master WHERE name = 'clip_search'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(sql.contains("remove_diacritics"), "clip_search is still {sql}");

        conn.execute(
            "INSERT INTO clip_search (rowid, body) VALUES (1, '\u{c9}lys\u{e9}e Palace')",
            [],
        )
        .unwrap();

        let hits = |q: &str| -> i64 {
            conn.query_row(
                "SELECT count(*) FROM clip_search WHERE clip_search MATCH ?1",
                [format!("\"{q}\"")],
                |r| r.get(0),
            )
            .unwrap()
        };

        // The behaviour, not the option string.
        assert_eq!(hits("elysee"), 1, "an unaccented query reaches the accented row");
        assert_eq!(hits("\u{e9}lys\u{e9}e"), 1, "and so does the accented one");
        // The negative control: the probe can return 0, so the 1s are about the
        // fold and not about the query always matching.
        assert_eq!(hits("zzzz"), 0);
    }

    #[test]
    fn the_note_index_folded_diacritics_before_anybody_decided_it_should() {
        // `DIBS-M54` calls this "the single most load-bearing untested statement in
        // this file": `notes_fts` takes no `tokenize=` clause, so it inherits
        // `unicode61`'s defaults, and one of those defaults removes diacritics.
        // That spec could only measure it against a near-neighbour `sqlite3` on
        // `PATH`. This measures it against the SQLite this binary links, which is
        // the gap that spec names — and it matters to the task that just gave the
        // *clip* index a diacritic fold, because the note path is the one row type
        // that was already folding and must not be discovered by being broken.
        let store = Store::open_in_memory().unwrap();
        let conn = store.conn();

        conn.execute(
            "INSERT INTO notes (id, title, body, created_at, updated_at)
             VALUES ('n1', '\u{c9}lys\u{e9}e Palace', 'the foobar identifier and marmalade',
                     '2026-10-05T10:00:00Z', '2026-10-05T10:00:00Z')",
            [],
        )
        .unwrap();

        let hits = |q: &str| -> i64 {
            conn.query_row(
                "SELECT count(*) FROM notes_fts WHERE notes_fts MATCH ?1",
                [format!("\"{q}\"")],
                |r| r.get(0),
            )
            .unwrap()
        };

        assert_eq!(hits("elysee"), 1, "unicode61's default removes diacritics");
        assert_eq!(hits("\u{e9}lys\u{e9}e"), 1, "and the accented spelling still reaches it");
        assert_eq!(hits("MARMALADE"), 1, "and it folds case");
        // The two controls. `foobar` -> 1 beside `oobar` -> 0 is what shows the row
        // is reachable and that a *word* tokenizer is what refuses the fragment —
        // which is the asymmetry with the clip index that `DIBS-M54` records, and the
        // reason this migration's tokenizer is not the one the clip index uses.
        assert_eq!(hits("foobar"), 1);
        assert_eq!(hits("oobar"), 0, "unicode61 tokenizes words, so a fragment misses");
        assert_eq!(hits("zzzz"), 0, "and the probe can return 0");
    }

    #[test]
    fn deleting_a_clip_cascades_to_its_flavors() {
        let store = Store::open_in_memory().unwrap();
        let conn = store.conn();

        conn.execute(
            "INSERT INTO clips (id, kind, hash, preview_text, first_copied_at, last_copied_at, copy_count, pinned, meta_json)
             VALUES ('01', 'text', 'h1', 'x', '2026-09-14T10:00:00Z', '2026-09-14T10:00:00Z', 1, 0, '{}')",
            [],
        ).unwrap();
        conn.execute(
            "INSERT INTO clip_flavors (clip_id, uti, inline_blob, byte_size) VALUES ('01', 'public.utf8-plain-text', X'78', 1)",
            [],
        ).unwrap();

        conn.execute("DELETE FROM clips WHERE id = '01'", []).unwrap();

        let remaining: i64 = conn
            .query_row("SELECT COUNT(*) FROM clip_flavors", [], |r| r.get(0))
            .unwrap();
        assert_eq!(remaining, 0);
    }

    /// A migration that fails on its second statement leaves nothing behind: not its first
    /// statement's table, and not a version bump. Without the transaction the table
    /// survives and the next launch's `CREATE TABLE` (without IF NOT EXISTS) fails forever.
    #[test]
    fn a_migration_that_fails_halfway_leaves_the_schema_and_the_version_as_they_were() {
        let conn = Connection::open_in_memory().unwrap();
        let ok: &[(u32, &str)] = &[(1, "CREATE TABLE kept (x INTEGER);")];
        apply(&conn, ok).unwrap();

        let broken: &[(u32, &str)] = &[
            (1, "CREATE TABLE kept (x INTEGER);"),
            (2, "CREATE TABLE half (x INTEGER); INSERT INTO no_such_table VALUES (1);"),
        ];
        let err = apply(&conn, broken).unwrap_err();
        assert!(matches!(err, StoreError::Migration { version: 2, .. }), "{err:?}");

        let half: i64 = conn
            .query_row("SELECT COUNT(*) FROM sqlite_master WHERE name = 'half'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(half, 0, "the failed migration's first statement survived");
        assert_eq!(current_version(&conn).unwrap(), 1, "the version moved past a failed migration");

        // And it applies cleanly once fixed, which is what "applied again next launch" means.
        let fixed: &[(u32, &str)] = &[
            (1, "CREATE TABLE kept (x INTEGER);"),
            (2, "CREATE TABLE half (x INTEGER);"),
        ];
        apply(&conn, fixed).unwrap();
        assert_eq!(current_version(&conn).unwrap(), 2);
    }

    /// A real database at `version`, by the real migrations up to it, holding one clip.
    fn database_at(path: &Path, version: u32) {
        let conn = Connection::open(path).unwrap();
        let upto: Vec<(u32, &str)> = MIGRATIONS.iter().copied().filter(|(v, _)| *v <= version).collect();
        apply(&conn, &upto).unwrap();
        conn.execute(
            "INSERT INTO clips (id, kind, hash, preview_text, first_copied_at, last_copied_at)
             VALUES ('01', 'text', 'h1', 'before the upgrade', '2026-09-17T10:00:00Z', '2026-09-17T10:00:00Z')",
            [],
        )
        .unwrap();
    }

    fn read_only(path: &Path) -> Connection {
        Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap()
    }

    /// The update waiter's fallback met a history the update had just migrated and could not
    /// open it, with nothing to go back to. The launch that migrates now copies the file first —
    /// the copy is at the old version, holding the old rows, owner-only — and only a launch with
    /// a migration to run does: a current file or a new one makes no copy.
    #[test]
    fn the_history_is_copied_aside_before_a_pending_migration_and_only_then() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("dibs.db");
        database_at(&db, LATEST_VERSION - 1);

        let store = Store::open(&db).unwrap();

        let copy = backup_path(&db, LATEST_VERSION);
        assert_eq!(current_version(&store.conn()).unwrap(), LATEST_VERSION, "the premise: it migrated");
        let old = read_only(&copy);
        assert_eq!(current_version(&old).unwrap(), LATEST_VERSION - 1, "copied after the migration ran");
        let preview: String = old.query_row("SELECT preview_text FROM clips", [], |r| r.get(0)).unwrap();
        assert_eq!(preview, "before the upgrade");
        drop(old);
        assert_eq!(std::fs::metadata(&copy).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(usable_backup(&db, LATEST_VERSION - 1), Some(copy.clone()), "the older build finds it");
        assert_eq!(usable_backup(&db, LATEST_VERSION - 2), None, "an even older build cannot use it");
        drop(store);

        std::fs::remove_file(&copy).unwrap();
        drop(Store::open(&db).unwrap());
        assert!(backups(&db).is_empty(), "a current history was copied");
        let fresh = dir.path().join("fresh.db");
        drop(Store::open(&fresh).unwrap());
        assert!(backups(&fresh).is_empty(), "a new history was copied");
    }

    /// What a handover's successor asks before it opens the history, to tell the waiter a copy is
    /// coming (`instance::report_opening_if_migrating`): read from the header, writing nothing.
    #[test]
    fn a_pending_migration_is_read_from_the_header_and_nothing_is_written() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("dibs.db");
        assert!(!will_migrate(&db), "no history is no migration");
        database_at(&db, LATEST_VERSION - 1);
        let before = std::fs::read(&db).unwrap();
        assert!(will_migrate(&db));
        assert_eq!(std::fs::read(&db).unwrap(), before, "asking changed the file");
        assert!(!dir.path().join("dibs.db-shm").exists() && !dir.path().join("dibs.db-wal").exists());
        drop(Store::open(&db).unwrap());
        assert!(!will_migrate(&db), "a current history has nothing to migrate");
        std::fs::write(dir.path().join("empty.db"), b"").unwrap();
        assert!(!will_migrate(&dir.path().join("empty.db")));
    }

    #[test]
    fn the_newest_two_copies_are_kept() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("dibs.db");
        for older in [3, 5] {
            std::fs::write(backup_path(&db, older), b"an older copy").unwrap();
        }
        database_at(&db, LATEST_VERSION - 1);
        drop(Store::open(&db).unwrap());
        let kept: Vec<u32> = backups(&db).into_iter().map(|(v, _)| v).collect();
        assert_eq!(kept, vec![LATEST_VERSION, 5]);
    }

    /// Migrating without the copy is the lockout the copy exists to prevent, so a copy that
    /// cannot be made stops the launch with the file still at the version the previous build
    /// opens. The fixture puts a directory where the copy is written.
    #[test]
    fn a_copy_that_cannot_be_made_stops_the_migration_and_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("dibs.db");
        database_at(&db, LATEST_VERSION - 1);
        let mut partial = backup_path(&db, LATEST_VERSION).into_os_string();
        partial.push(".partial");
        std::fs::create_dir(&partial).unwrap();

        assert!(Store::open(&db).is_err(), "it migrated with no copy to go back to");

        let conn = read_only(&db);
        assert_eq!(current_version(&conn).unwrap(), LATEST_VERSION - 1);
        assert!(backups(&db).is_empty());
    }

    /// A database a newer build has migrated, opened by this one. The runner skipped every
    /// migration "already applied" and returned `Ok`, so the older build went on writing into a
    /// schema it does not know — through the update waiter's fallback, an older
    /// `DIBS_VERSION`, a lagging tap, or any worktree build sharing the data directory.
    #[test]
    fn the_runner_refuses_a_database_past_its_last_migration_and_runs_nothing() {
        let conn = Connection::open_in_memory().unwrap();
        conn.pragma_update(None, "user_version", 3).unwrap();
        let known: &[(u32, &str)] = &[(1, "CREATE TABLE one (x INTEGER);"), (2, "CREATE TABLE two (x INTEGER);")];

        let err = apply(&conn, known).unwrap_err();

        assert!(matches!(err, StoreError::NewerSchema { found: 3, supported: 2, .. }), "{err:?}");
        let tables: i64 = conn.query_row("SELECT COUNT(*) FROM sqlite_master", [], |r| r.get(0)).unwrap();
        assert_eq!(tables, 0, "a migration ran against a newer schema");
        assert_eq!(current_version(&conn).unwrap(), 3, "and the version is the newer build's still");
        // At the list's own last version it is simply up to date — the boundary is "past", not "at".
        conn.pragma_update(None, "user_version", 2).unwrap();
        apply(&conn, known).unwrap();
    }

    fn clip_indexes(conn: &Connection) -> Vec<String> {
        conn.prepare(
            "SELECT name FROM sqlite_master
              WHERE type = 'index' AND tbl_name = 'clips' AND name NOT LIKE 'sqlite_%'
              ORDER BY name",
        )
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(|r| r.unwrap())
        .collect()
    }

    #[test]
    fn a_populated_database_gains_the_composite_orders_and_loses_the_four_they_replace() {
        // DIBS-084 criterion 9, against a database that has already run 1-7 and holds
        // a row — the shape every user's file is in — rather than a fresh one, where
        // `CREATE INDEX` over an empty table would prove nothing about the upgrade.
        let conn = Connection::open_in_memory().unwrap();
        for (version, sql) in MIGRATIONS.iter().take_while(|(v, _)| *v <= 7) {
            conn.execute_batch(sql).unwrap();
            conn.pragma_update(None, "user_version", *version).unwrap();
        }
        conn.execute(
            "INSERT INTO clips (id, kind, hash, preview_text, first_copied_at, last_copied_at, copy_count, pinned, meta_json)
             VALUES ('01', 'text', 'h1', 'x', '2026-09-14T10:00:00Z', '2026-09-14T10:00:00Z', 1, 1, '{}')",
            [],
        )
        .unwrap();
        assert!(clip_indexes(&conn).contains(&"idx_clips_first_copied".to_string()));

        run_migrations(&conn).unwrap();

        // LATEST_VERSION and not 8: a later migration (s-undo's `clips.deleted_at`,
        // which is 9) must not turn this red. That 8 ran is what the indexes below
        // prove.
        assert_eq!(current_version(&conn).unwrap(), LATEST_VERSION);
        let names = clip_indexes(&conn);
        for want in [
            "idx_clips_pinned_copy_count",
            "idx_clips_pinned_first_copied",
            "idx_clips_pinned_last_copied",
        ] {
            assert!(names.contains(&want.to_string()), "missing {want}; got {names:?}");
        }
        // Gone rather than kept beside them: every statement that read one of these
        // either constrains `pinned` or orders by it first, so a composite serves it
        // at least as well, and a kept index is a b-tree write on every capture for
        // an order nobody asks for. `idx_clips_pinned` in particular is what made the
        // planner sort the pins (see `search::tests::plan`).
        for gone in [
            "idx_clips_copy_count",
            "idx_clips_first_copied",
            "idx_clips_last_copied",
            "idx_clips_pinned",
        ] {
            assert!(!names.contains(&gone.to_string()), "{gone} survived; got {names:?}");
        }
        let kept: i64 = conn.query_row("SELECT COUNT(*) FROM clips", [], |r| r.get(0)).unwrap();
        assert_eq!(kept, 1, "an index migration must not touch a row");

        // And the files' bytes get an index of their own, which the byte budget
        // sums after every capture (`clips::tests::the_bytes_on_disk_are_summed_off_an_index_of_the_files_alone`).
        let on_disk: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master
                  WHERE type = 'index' AND name = 'idx_clip_flavors_on_disk' AND tbl_name = 'clip_flavors'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(on_disk, 1, "migration 8 did not index the files' bytes");

        // And deletions leave the trigram index rather than tombstones in it
        // (`clips::tests::ten_thousand_clips_under_the_shipped_defaults_settle_at_the_byte_budget`).
        let secure: i64 = conn
            .query_row("SELECT v FROM clip_search_config WHERE k = 'secure-delete'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(secure, 1, "migration 8 did not switch the index to secure-delete");
        // And merges its segments at two, so a churning history's index stays near its merged
        // size (migration 9, `examples/cost_calibration.rs --residue`).
        let automerge: i64 = conn
            .query_row("SELECT v FROM clip_search_config WHERE k = 'automerge'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(automerge, 2, "migration 9 did not make the index merge sooner");
    }

    #[test]
    fn upgrading_to_the_delete_window_leaves_every_existing_clip_in_the_list() {
        // DIBS-M55's column, applied to a history that predates it. A default of
        // anything but NULL — or a migration that stamped existing rows — would make
        // an upgrade look like the user had deleted their whole history, and the
        // purge would then erase it a week later.
        //
        // Found by its statement rather than by its number, so a renumbering at merge
        // time (another stream may land a migration first) cannot make this test run
        // the wrong prefix.
        let window = MIGRATIONS
            .iter()
            .find(|(_, sql)| sql.contains("ADD COLUMN deleted_at"))
            .map(|(v, _)| *v)
            .expect("the delete-window migration exists");
        let conn = Connection::open_in_memory().unwrap();
        for (version, sql) in MIGRATIONS.iter().filter(|(v, _)| *v < window) {
            conn.execute_batch(sql).unwrap();
            conn.pragma_update(None, "user_version", *version).unwrap();
        }
        conn.execute(
            "INSERT INTO clips (id, kind, hash, preview_text, first_copied_at, last_copied_at, copy_count, pinned, meta_json)
             VALUES ('01', 'text', 'h1', 'x', '2026-09-14T10:00:00Z', '2026-09-14T10:00:00Z', 1, 0, '{}')",
            [],
        )
        .unwrap();

        run_migrations(&conn).unwrap();

        let deleted_at: Option<String> = conn
            .query_row("SELECT deleted_at FROM clips WHERE id = '01'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(deleted_at, None, "an upgraded clip is live, not in the window");
        assert_eq!(current_version(&conn).unwrap(), LATEST_VERSION);
    }

    #[test]
    fn an_upgraded_history_is_counted_by_its_census_from_the_first_launch() {
        // The census and the costs (migration 9) are seeded from the table as it stands, so a
        // history that predates them is costed and counted from the first launch after the
        // update. Seeded at zero, the byte budget would see an empty history and evict nothing
        // until the new copies alone filled it, and `clips::count` would say it was empty.
        // Each upgraded clip costs exactly what `clips::insert` would have stored for it
        // (`store::cost`): its row, its flavours — one inline, one in a file — and its index.
        let conn = Connection::open_in_memory().unwrap();
        for (version, sql) in MIGRATIONS.iter().take_while(|(v, _)| *v < 9) {
            conn.execute_batch(sql).unwrap();
            conn.pragma_update(None, "user_version", *version).unwrap();
        }
        for (id, hash, text) in [("01", "h1", "an upgraded clip"), ("02", "h2", "another, with a file")] {
            conn.execute(
                "INSERT INTO clips (id, kind, hash, preview_text, first_copied_at, last_copied_at, copy_count, pinned, meta_json)
                 VALUES (?1, 'text', ?2, ?3, '2026-09-14T10:00:00Z', '2026-09-14T10:00:00Z', 1, 0, '{\"lineCount\":1}')",
                [id, hash, text],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO clip_flavors (clip_id, uti, inline_blob, byte_size) VALUES (?1, 'public.utf8-plain-text', ?2, ?3)",
                rusqlite::params![id, text.as_bytes(), text.len() as i64],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO clip_search (rowid, body) VALUES ((SELECT rowid FROM clips WHERE id = ?1), ?2)",
                [id, text],
            )
            .unwrap();
        }
        conn.execute(
            "INSERT INTO clip_flavors (clip_id, uti, file_path, byte_size) VALUES ('02', 'public.png', '/blobs/02/1.bin', 90000)",
            [],
        )
        .unwrap();

        run_migrations(&conn).unwrap();

        let cost = |id: &str| -> u64 {
            conn.query_row("SELECT cost FROM clips WHERE id = ?1", [id], |r| r.get::<_, i64>(0))
                .unwrap() as u64
        };
        use crate::store::cost;
        let one = "an upgraded clip".len() as u64;
        let two = "another, with a file".len() as u64;
        let meta = r#"{"lineCount":1}"#.len() as u64;
        assert_eq!(cost("01"), cost::clip(one, meta, [cost::flavor(one, false)], one));
        assert_eq!(
            cost("02"),
            cost::clip(two, meta, [cost::flavor(two, false), cost::flavor(90_000, true)], two)
        );
        let census: (i64, i64, i64, i64) = conn
            .query_row("SELECT rows, held, live_cost, held_cost FROM clip_census", [], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })
            .unwrap();
        assert_eq!(census, (2, 0, (cost("01") + cost("02")) as i64, 0));
    }

    #[test]
    fn an_upgraded_history_mid_backfill_is_costed_as_the_backfill_will_cost_it() {
        // An upgrade from before migration 7 reaches 9 with its search index empty and its
        // backfill re-armed over the whole history. Charged no index for those rows, the total
        // rose by the index's share as the backfill caught up — up to doubling — and the budget
        // then trimmed what the upgrade had let the history hold (the verifier, round 4). Each is
        // charged the body the backfill will write instead: for ASCII text, which folding does
        // not change, the total the budget sees does not move when the backfill arrives.
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("dibs.db");
        {
            let conn = Connection::open(&db).unwrap();
            for (version, sql) in MIGRATIONS.iter().take_while(|(v, _)| *v < 9) {
                conn.execute_batch(sql).unwrap();
                conn.pragma_update(None, "user_version", *version).unwrap();
            }
            let add = |id: &str, text: &str, meta: &str| {
                let preview: String = text.chars().take(4_096).collect();
                conn.execute(
                    "INSERT INTO clips (id, kind, hash, preview_text, first_copied_at, last_copied_at, copy_count, pinned, meta_json)
                     VALUES (?1, 'text', ?1, ?2, '2026-09-14T10:00:00Z', '2026-09-14T10:00:00Z', 1, 0, ?3)",
                    [id, &preview, meta],
                )
                .unwrap();
                conn.execute(
                    "INSERT INTO clip_flavors (clip_id, uti, inline_blob, byte_size) VALUES (?1, 'public.utf8-plain-text', ?2, ?3)",
                    rusqlite::params![id, text.as_bytes(), text.len() as i64],
                )
                .unwrap();
            };
            for i in 0..40 {
                add(&format!("c{i:02}"), &"an upgraded clip of ordinary text. ".repeat(i + 1), "{}");
            }
            add("long", &"past the index's cap ".repeat(10_000), "{}");
            add("named", "a clip with a name", r#"{"label":"prod deploy token"}"#);
            add("hidden", "hunter2", r#"{"secret":true,"label":"bank"}"#);
            // As migration 7 re-arms it: everything below the newest row is still owed.
            conn.execute(
                "UPDATE clip_search_backfill SET next_rowid = (SELECT MAX(rowid) + 1 FROM clips), done = 0",
                [],
            )
            .unwrap();
        }

        let store = crate::store::Store::open(&db).unwrap();
        let before = crate::store::clips::total_bytes(&store).unwrap();
        let budget = crate::store::search::BackfillBudget {
            max_rows: 1_000,
            max_bytes: 64 << 20,
            time: std::time::Duration::from_secs(30),
        };
        while !crate::store::search::backfill_step(&store, &budget).unwrap().done {}
        let after = crate::store::clips::total_bytes(&store).unwrap();

        assert_eq!(after, before, "the backfill moved the total the budget sees");
        let indexed: i64 = store
            .conn()
            .query_row("SELECT COUNT(*) FROM clip_search", [], |r| r.get(0))
            .unwrap();
        assert_eq!(indexed, 43, "the premise: the backfill indexed every clip");
    }

    #[test]
    fn the_cost_backfill_is_the_costs_one_formula() {
        // Migration 9 costs the clips it finds with its own, frozen copy of `store::cost`'s SQL
        // spelling — a migration may not change once shipped, and the live spelling may. Until
        // it ships they are the same expression, character for character but for whitespace,
        // so an upgraded clip and a new one are costed alike.
        let migration = MIGRATIONS
            .iter()
            .find(|(_, sql)| sql.contains("ADD COLUMN cost"))
            .map(|(_, sql)| *sql)
            .expect("the cost migration exists");
        let start = migration.find("UPDATE clips SET cost =").expect("its backfill") + "UPDATE clips SET cost =".len();
        let backfill = &migration[start..start + migration[start..].find(';').unwrap()];
        let squash = |sql: &str| sql.split_whitespace().collect::<Vec<_>>().join(" ");
        assert_eq!(squash(backfill), squash(crate::store::cost::COST_SQL));
    }

    #[test]
    fn the_cost_backfill_of_an_upgraded_history_is_fast() {
        // Migration 9 runs at the first launch after the update, before a window is on screen,
        // over the whole history: one pass that reads each clip's flavours off their key and its
        // index body off FTS5's content table. Measured against what filling the history cost —
        // the inserts and their trigram index — so the bound is about the work, not this
        // machine. 100,000 clips are measured by `examples/cost_calibration.rs`.
        let n = 20_000;
        let conn = Connection::open_in_memory().unwrap();
        for (version, sql) in MIGRATIONS.iter().take_while(|(v, _)| *v < 9) {
            conn.execute_batch(sql).unwrap();
            conn.pragma_update(None, "user_version", *version).unwrap();
        }
        let filled = std::time::Instant::now();
        {
            let tx = rusqlite::Transaction::new_unchecked(&conn, rusqlite::TransactionBehavior::Immediate).unwrap();
            for i in 0..n {
                let id = format!("{i:036}");
                let text = format!("clip number {i} of an upgraded history, with some words in it");
                tx.execute(
                    "INSERT INTO clips (id, kind, hash, preview_text, first_copied_at, last_copied_at, copy_count, pinned, meta_json)
                     VALUES (?1, 'text', ?1, ?2, '2026-09-14T10:00:00Z', '2026-09-14T10:00:00Z', 1, 0, '{}')",
                    [&id, &text],
                )
                .unwrap();
                tx.execute(
                    "INSERT INTO clip_flavors (clip_id, uti, inline_blob, byte_size) VALUES (?1, 'public.utf8-plain-text', ?2, ?3)",
                    rusqlite::params![id, text.as_bytes(), text.len() as i64],
                )
                .unwrap();
                tx.execute("INSERT INTO clip_search (rowid, body) VALUES (last_insert_rowid(), ?1)", [&text])
                    .ok();
            }
            tx.commit().unwrap();
        }
        let filled = filled.elapsed();

        let migrated = std::time::Instant::now();
        run_migrations(&conn).unwrap();
        let migrated = migrated.elapsed();

        let costed: i64 = conn
            .query_row("SELECT COUNT(*) FROM clips WHERE cost > 600", [], |r| r.get(0))
            .unwrap();
        assert_eq!(costed, n as i64, "every upgraded clip is costed");
        assert!(
            migrated * 2 < filled,
            "migration 9 over {n} clips took {migrated:?}, against {filled:?} to fill them"
        );
    }

    // ── A history a pre-release build left at 10 ─────────────────────────────────────────────────
    //
    // Migration 10 had three texts before 0.4.0 shipped (`PRERELEASE_10`, then the one in
    // `MIGRATIONS`), every build that ran one stamped `user_version = 10`, and a build at 10 runs no
    // migration on a history at 10. So a history an earlier build left there never got the rest:
    // the first copy met no `board_census`, a plain error on a schema the build did not know, which
    // `integrity::notice` calls damage — and the next launch moved the whole history aside. Each test
    // builds the history exactly as its build left it, and opens it the way the launch does.

    use crate::contracts::{ClipKind, ClipSource};
    use crate::store::clips::{self, EvictionPolicy, FlavorBytes, NewClip, NewFlavor};
    use crate::store::{boards, census, cost, integrity, recovery, search, snippets};
    use crate::sync::crypto::NestKey;
    use crate::sync::persist::{ObjectState, SyncDb};

    /// Every text migration 10 has had, oldest first, with the commit it is from.
    fn every_text_10_had() -> Vec<(&'static str, &'static str)> {
        let last = MIGRATIONS.iter().find(|(v, _)| *v == 10).map(|(_, sql)| *sql).expect("migration 10");
        let mut texts = PRERELEASE_10.to_vec();
        texts.push(("6eb9a8e", last));
        texts
    }

    /// `sqlite_master`, every column but `rootpage` (where a b-tree happens to live), sorted.
    fn sqlite_master(conn: &Connection) -> Vec<(String, String, String, Option<String>)> {
        let mut stmt = conn.prepare("SELECT type, name, tbl_name, sql FROM sqlite_master").unwrap();
        let mut rows: Vec<_> = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        rows.sort();
        rows
    }

    /// The schema a new history gets.
    fn fresh_schema() -> Vec<(String, String, String, Option<String>)> {
        let conn = Connection::open_in_memory().unwrap();
        assert!(migrate_to(&conn, LATEST_VERSION).unwrap());
        sqlite_master(&conn)
    }

    /// A clip as `clips::insert` writes one — its row, its flavour, its search entry — on a bare
    /// connection: an earlier build's copy, with no store of this build's in the way.
    fn raw_clip(conn: &Connection, id: &str, hash: &str, text: &str, pinned: bool) {
        let body = search::prepare(text);
        let cost = cost::clip(text.len() as u64, 2, [cost::flavor(text.len() as u64, false)], body.len() as u64);
        conn.execute(
            "INSERT INTO clips (id, kind, hash, preview_text, first_copied_at, last_copied_at, copy_count, pinned, meta_json, cost)
             VALUES (?1, 'text', ?2, ?3, '2026-10-28T10:00:00Z', '2026-10-28T10:00:00Z', 1, ?4, '{}', ?5)",
            rusqlite::params![id, hash, text, pinned as i64, cost as i64],
        )
        .unwrap();
        let rowid = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO clip_flavors (clip_id, uti, inline_blob, byte_size) VALUES (?1, 'public.utf8-plain-text', ?2, ?3)",
            rusqlite::params![id, text.as_bytes(), text.len() as i64],
        )
        .unwrap();
        search::index_prepared(conn, rowid, &body).unwrap();
    }

    const OBJECT: &str = "devices/aa11bb22-cc33-dd44-ee55-ff6677889900/log-000001.dibs";

    fn object() -> ObjectState {
        ObjectState { salt: Some(vec![7; 32]), records: 3, complete: false, seen_len: 4096, stalls: 1, failures: 0, verdict: None }
    }

    fn has(conn: &Connection, name: &str) -> bool {
        conn.query_row("SELECT COUNT(*) FROM sqlite_master WHERE name = ?1", [name], |r| r.get::<_, i64>(0)).unwrap() == 1
    }

    /// `path` as a pre-release build that ran `text` as migration 10 left it, after some use:
    /// migrations 1–9 as they shipped, then `text`, each with its version bump in one transaction (the
    /// runner's way), in WAL as every history Dibs has opened is. Three clips, one pinned; where
    /// `text` made them, a board holding two of those clips and one whose clip has not arrived, a
    /// board in its undo window, and a snippet; and the sync engine's own state, written through its
    /// own API.
    fn left_at_10_by(path: &Path, text: &str, key: &NestKey) {
        let conn = Connection::open(path).unwrap();
        conn.pragma_update(None, "journal_mode", "WAL").unwrap();
        let mut ran: Vec<(u32, &str)> = MIGRATIONS.iter().copied().filter(|(v, _)| *v < 10).collect();
        ran.push((10, text));
        apply(&conn, &ran).unwrap();
        assert_eq!(current_version(&conn).unwrap(), 10);
        raw_clip(&conn, "c1", "h1", "a clip from before", false);
        raw_clip(&conn, "c2", "h2", "a clip on a board", false);
        raw_clip(&conn, "c3", "h3", "a pinned clip on a board", true);
        if has(&conn, "boards") {
            conn.execute_batch(&format!(
                "INSERT INTO boards (id, name, fold, position, created_at, updated_at)
                      VALUES ('b1', 'Acme', '{acme}', 'M', '2026-10-29T10:00:00Z', '2026-10-29T10:00:00Z');
                 INSERT INTO boards (id, name, fold, position, created_at, updated_at, deleted_at)
                      VALUES ('b2', 'Gone', '{gone}', 'N', '2026-10-29T10:00:00Z', '2026-10-29T10:00:00Z', '2026-10-29T11:00:00.000Z');
                 INSERT INTO board_clips (board_id, clip_hash, position, added_at)
                      VALUES ('b1', 'h2', 'M', '2026-10-29T10:00:00Z'),
                             ('b1', 'h3', 'N', '2026-10-29T10:00:00Z'),
                             ('b1', 'h-not-here-yet', 'O', '2026-10-29T10:00:00Z');
                 INSERT INTO snippets (id, name, fold, body, created_at, updated_at)
                      VALUES ('s1', 'sig', 'sig', 'Best, A', '2026-10-29T10:00:00Z', '2026-10-29T10:00:00Z');",
                acme = boards::fold_name("Acme"),
                gone = boards::fold_name("Gone"),
            ))
            .unwrap();
        }
        let sync = SyncDb::new(&conn, key.at_rest());
        sync.set_state("probe", "kept across the upgrade").unwrap();
        sync.push_intent(b"a change queued before the upgrade").unwrap();
        sync.set_object(OBJECT, &object()).unwrap();
    }

    fn previews(store: &Store) -> Vec<String> {
        let conn = store.conn();
        let mut stmt = conn.prepare("SELECT preview_text FROM clips ORDER BY rowid").unwrap();
        let rows = stmt.query_map([], |r| r.get(0)).unwrap().map(|r| r.unwrap()).collect();
        rows
    }

    fn board_census(store: &Store) -> (i64, i64) {
        store.conn().query_row("SELECT rows, cost FROM board_census WHERE id = 1", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap()
    }

    fn quarantined(dir: &Path) -> Vec<PathBuf> {
        std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.to_string_lossy().contains(".corrupt-"))
            .collect()
    }

    fn census_agrees(store: &Store, what: &str) {
        let drift = census::drifted(&store.conn()).unwrap();
        assert!(drift.is_empty(), "{what}: a census out of step with its tables: {drift:?}");
    }

    /// Open the history a pre-release build left at 10 by `text` the way the launch does, and hold
    /// what a person would notice: nothing moved aside; every clip, board, snippet and sync row it
    /// held; a copy, its eviction, a board, a snippet and a sync write that work, with no damage
    /// found; the schema a new history gets, and the census counted from the boards as they stand —
    /// and a next launch that is an ordinary one.
    fn upgrades_whole(commit: &str, text: &str) {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("dibs.db");
        let key = NestKey::generate().unwrap();
        left_at_10_by(&db, text, &key);
        let had_boards = has(&Connection::open(&db).unwrap(), "boards");

        let store = recovery::open_or_recover(&db).unwrap_or_else(|e| panic!("{commit}: the launch refused it: {e}"));
        assert!(store.recovery().is_none(), "{commit}: moved aside: {:?}", store.recovery());
        assert_eq!(current_version(&store.conn()).unwrap(), LATEST_VERSION, "{commit}");

        // Every row it held.
        assert_eq!(previews(&store), ["a clip from before", "a clip on a board", "a pinned clip on a board"], "{commit}");
        if had_boards {
            let ids: Vec<String> = store
                .conn()
                .prepare("SELECT id FROM boards ORDER BY id")
                .unwrap()
                .query_map([], |r| r.get(0))
                .unwrap()
                .map(|r| r.unwrap())
                .collect();
            assert_eq!(ids, ["b1", "b2"], "{commit}: a board, and one in its undo window");
            let members: i64 = store.conn().query_row("SELECT COUNT(*) FROM board_clips", [], |r| r.get(0)).unwrap();
            assert_eq!(members, 3, "{commit}: the memberships, one still waiting for its clip");
            let names: Vec<String> = snippets::list(&store).unwrap().into_iter().map(|s| s.name).collect();
            assert_eq!(names, ["sig"], "{commit}");
        }
        {
            let conn = store.conn();
            let sync = SyncDb::new(&conn, key.at_rest());
            assert_eq!(sync.state("probe").unwrap().as_deref(), Some("kept across the upgrade"), "{commit}");
            assert_eq!(sync.intent_count().unwrap(), 1, "{commit}: the queued change");
            assert_eq!(sync.object(OBJECT).unwrap(), object(), "{commit}: the read progress");
        }

        // What the first copy after the upgrade does — the write and the eviction pass, which reads
        // `board_census`, where the bug met the missing table — and what the boards, snippets and
        // sync UIs write.
        let new = clips::insert(
            &store,
            &NewClip {
                id: clips::new_id(),
                kind: ClipKind::Text,
                hash: "h-after".into(),
                preview_text: "copied after the upgrade".into(),
                source: ClipSource { bundle_id: None, app_name: None },
                meta: serde_json::json!({}),
                flavors: vec![NewFlavor {
                    uti: "public.utf8-plain-text".into(),
                    bytes: FlavorBytes::Inline(b"copied after the upgrade".to_vec()),
                }],
                copied_at: "2026-10-30T10:00:00Z".into(),
            },
        )
        .unwrap_or_else(|e| panic!("{commit}: the first copy failed: {e}"));
        let policy = EvictionPolicy { max_items: 1_000, max_total_bytes: 1 << 30, purge_after_days: 0 };
        clips::evict_sparing(&store, &policy, &new.id).unwrap_or_else(|e| {
            panic!("{commit}: the first copy's eviction failed: {e}; damage found: {:?}", store.damage())
        });
        clips::pinned_bytes(&store).unwrap_or_else(|e| panic!("{commit}: {e}"));
        let board = boards::create(&store, "After the upgrade").unwrap_or_else(|e| panic!("{commit}: {e:?}"));
        boards::add(&store, &board.id, std::slice::from_ref(&new.id)).unwrap_or_else(|e| panic!("{commit}: {e:?}"));
        assert_eq!(boards::clips(&store, &board.id).unwrap().len(), 1, "{commit}");
        snippets::create(&store, "after", "a snippet after the upgrade").unwrap_or_else(|e| panic!("{commit}: {e:?}"));
        SyncDb::new(&store.conn(), key.at_rest()).set_state("after", "written after the upgrade").unwrap();

        assert_eq!(sqlite_master(&store.conn()), fresh_schema(), "{commit}: not the schema a new history gets");
        // Counted from the boards as they stand: the live unpinned clips on a board — the old one and
        // the new — and neither the pinned one nor the membership whose clip has not arrived.
        let cost_of = |id: &str| -> i64 { store.conn().query_row("SELECT cost FROM clips WHERE id = ?1", [id], |r| r.get(0)).unwrap() };
        let expected = if had_boards { (2, cost_of("c2") + cost_of(&new.id)) } else { (1, cost_of(&new.id)) };
        assert_eq!(board_census(&store), expected, "{commit}");
        census_agrees(&store, commit);

        assert!(store.damage().is_none(), "{commit}: {:?}", store.damage());
        assert!(!integrity::marker_path(&db).exists(), "{commit}: marked for the next launch");
        assert!(quarantined(dir.path()).is_empty(), "{commit}: {:?}", quarantined(dir.path()));
        let copies = backups(&db);
        assert_eq!(copies.len(), 1, "{commit}: the copy taken before the repair: {copies:?}");
        assert_eq!(
            current_version(&read_only(&copies[0].1)).unwrap(),
            10,
            "{commit}: the copy is the history as the pre-release build left it"
        );
        drop(store);

        // The next launch is an ordinary one: nothing to migrate, copy, move or mark.
        let store = recovery::open_or_recover(&db).unwrap_or_else(|e| panic!("{commit}: the next launch: {e}"));
        assert!(store.recovery().is_none(), "{commit}: the next launch moved it aside");
        assert_eq!(current_version(&store.conn()).unwrap(), LATEST_VERSION);
        assert_eq!(backups(&db), copies, "{commit}: the next launch copied it again");
        assert_eq!(previews(&store).len(), 4, "{commit}");
        assert_eq!(boards::list(&store).unwrap().len(), if had_boards { 2 } else { 1 }, "{commit}: the live boards");
        assert_eq!(
            SyncDb::new(&store.conn(), key.at_rest()).state("after").unwrap().as_deref(),
            Some("written after the upgrade")
        );
        census_agrees(&store, commit);
        assert!(store.damage().is_none() && !integrity::marker_path(&db).exists(), "{commit}");
    }

    /// S2's text (`da000c3`), the sync streams' builds: the sync tables and nothing else.
    #[test]
    fn a_history_left_at_10_with_only_the_sync_tables_upgrades_whole() {
        let (commit, text) = PRERELEASE_10[0];
        assert_eq!(commit, "da000c3");
        upgrades_whole(commit, text);
    }

    /// BS's first text (`01b4e98`): boards and snippets, but no `board_census` and its two triggers
    /// that did not count.
    #[test]
    fn a_history_left_at_10_without_the_board_census_upgrades_whole() {
        let (commit, text) = PRERELEASE_10[1];
        assert_eq!(commit, "01b4e98");
        upgrades_whole(commit, text);
    }

    /// The final text (`6eb9a8e`, r040's): every r040 build since, the release candidates included.
    #[test]
    fn a_history_left_at_10_by_its_final_text_upgrades_whole() {
        let (commit, text) = *every_text_10_had().last().unwrap();
        upgrades_whole(commit, text);
    }

    /// A 0.3.0 history — schema 9, which every release before 0.4.0 left — upgrades as it always has:
    /// copied aside first, at 9, where 0.3.0's own alert finds the copy; then brought to the schema a
    /// new history gets, every clip kept, the census counted; and the next launch is an ordinary one.
    #[test]
    fn a_0_3_0_history_at_9_reaches_the_final_schema_with_its_copy_at_9() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("dibs.db");
        {
            let conn = Connection::open(&db).unwrap();
            conn.pragma_update(None, "journal_mode", "WAL").unwrap();
            let shipped: Vec<(u32, &str)> = MIGRATIONS.iter().copied().filter(|(v, _)| *v <= 9).collect();
            apply(&conn, &shipped).unwrap();
            raw_clip(&conn, "c1", "h1", "a clip from 0.3.0", false);
            raw_clip(&conn, "c2", "h2", "a pinned clip from 0.3.0", true);
        }

        let store = recovery::open_or_recover(&db).unwrap();
        assert!(store.recovery().is_none());
        assert_eq!(current_version(&store.conn()).unwrap(), LATEST_VERSION);
        assert_eq!(sqlite_master(&store.conn()), fresh_schema(), "not the schema a new history gets");
        assert_eq!(previews(&store), ["a clip from 0.3.0", "a pinned clip from 0.3.0"]);
        assert_eq!(board_census(&store), (0, 0));
        census_agrees(&store, "0.3.0");

        let copy = backup_path(&db, LATEST_VERSION);
        assert_eq!(backups(&db), vec![(LATEST_VERSION, copy.clone())]);
        let old = read_only(&copy);
        assert_eq!(current_version(&old).unwrap(), 9, "the copy is the 0.3.0 history");
        let kept: i64 = old.query_row("SELECT COUNT(*) FROM clips", [], |r| r.get(0)).unwrap();
        assert_eq!(kept, 2);
        drop(old);
        assert_eq!(usable_backup(&db, 9), Some(copy.clone()), "0.3.0's alert finds its way back");
        boards::create(&store, "Acme").unwrap();
        snippets::create(&store, "sig", "Best").unwrap();
        census_agrees(&store, "0.3.0, used");
        drop(store);

        let store = recovery::open_or_recover(&db).unwrap();
        assert!(store.recovery().is_none());
        assert_eq!(backups(&db), vec![(LATEST_VERSION, copy)], "the next launch copied it again");
        assert!(store.damage().is_none() && !integrity::marker_path(&db).exists());
    }

    /// 11 is 10's boards and snippets half again, for histories a pre-release build left at 10 with
    /// less of it — so on the schema 10's final text makes it changes nothing: the same objects, the
    /// same text. A change to 10's half that 11 does not repeat would leave those histories with a
    /// schema no new one has. And over every text 10 had, run twice, it ends at the same schema.
    #[test]
    fn migration_11_adds_nothing_to_the_schema_10_makes() {
        let at = |v: u32| {
            let conn = Connection::open_in_memory().unwrap();
            assert!(migrate_to(&conn, v).unwrap());
            sqlite_master(&conn)
        };
        assert_eq!(at(11), at(10));
        let eleven = MIGRATIONS.iter().find(|(v, _)| *v == 11).map(|(_, sql)| *sql).expect("migration 11");
        for (commit, text) in every_text_10_had() {
            let conn = Connection::open_in_memory().unwrap();
            assert!(migrate_to_as(&conn, 10, text).unwrap());
            conn.execute_batch(eleven).unwrap_or_else(|e| panic!("{commit}: {e}"));
            conn.execute_batch(eleven).unwrap_or_else(|e| panic!("{commit}: 11 a second time: {e}"));
            assert_eq!(sqlite_master(&conn), at(11), "{commit}");
        }
    }

    // ── What the copy before migrating costs ─────────────────────────────────────────────────────

    /// `examples/depth_probe.rs`'s PRNG (splitmix64), so this corpus is that one's.
    fn mix64(mut x: u64) -> u64 {
        x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = x;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// `depth_probe`'s text lengths, drawn from the shape of `src/fixtures/clips.json`: median 40
    /// bytes, p90 89, p99 155, one in a thousand at 8 KiB.
    fn fixture_len(r: u64) -> usize {
        let spread = ((r >> 10) % 1_000) as usize;
        match r % 1_000 {
            0..=499 => 7 + spread % 34,
            500..=899 => 41 + spread % 49,
            900..=989 => 90 + spread % 66,
            990..=998 => 156 + spread * 4,
            _ => 8_192,
        }
    }

    fn synth_text(seed: u64, len: usize) -> String {
        const WORDS: &[&str] = &[
            "the", "and", "clip", "paste", "token", "search", "window", "panel", "store", "index",
            "flavour", "pasteboard", "screenshot", "archive", "history", "trigram", "sqlite", "jackdaw",
            "https://example.com/path", "fn main() {", "SELECT * FROM clips", "#1f2937",
            "user@example.com", "2026-10-07", "0f1e2d3c4b5a69788796a5b4c3d2e1f0",
        ];
        let mut out = String::with_capacity(len + 32);
        let mut r = mix64(seed);
        while out.len() < len {
            r = mix64(r);
            out.push_str(WORDS[(r % WORDS.len() as u64) as usize]);
            out.push(' ');
        }
        out.truncate(len);
        out
    }

    /// Fill `db`, at schema 9, with `n` clips as `clips::insert` stores them, in one transaction.
    /// `depth_probe`'s "real" mix: the fixture's text lengths, a pin in every 166, and one clip in
    /// 100 a screenshot whose two 7.6 MB flavours are files — rows that name them, never bytes in the
    /// database, so the copy does not carry them. `heavy` makes one clip in 50 a 4–64 KiB text
    /// besides — logs, code, a document — inline, as everything under 64 KiB is.
    fn fill_at_9(db: &Path, n: u64, heavy: bool) {
        let conn = Connection::open(db).unwrap();
        conn.pragma_update(None, "journal_mode", "WAL").unwrap();
        conn.pragma_update(None, "synchronous", "NORMAL").unwrap();
        let shipped: Vec<(u32, &str)> = MIGRATIONS.iter().copied().filter(|(v, _)| *v <= 9).collect();
        apply(&conn, &shipped).unwrap();
        let tx = rusqlite::Transaction::new_unchecked(&conn, rusqlite::TransactionBehavior::Immediate).unwrap();
        {
            let mut clip = tx
                .prepare(
                    "INSERT INTO clips (id, kind, hash, preview_text, first_copied_at, last_copied_at, copy_count, pinned, meta_json, cost)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?5, 1, ?6, '{}', ?7)",
                )
                .unwrap();
            let mut inline = tx
                .prepare("INSERT INTO clip_flavors (clip_id, uti, inline_blob, byte_size) VALUES (?1, 'public.utf8-plain-text', ?2, ?3)")
                .unwrap();
            let mut on_disk = tx
                .prepare("INSERT INTO clip_flavors (clip_id, uti, file_path, byte_size) VALUES (?1, ?2, ?3, 7600000)")
                .unwrap();
            let mut index = tx.prepare("INSERT INTO clip_search (rowid, body) VALUES (?1, ?2)").unwrap();
            for i in 0..n {
                let r = mix64(i);
                let id = format!("{:032x}", (u128::from(i) << 64) | u128::from(r));
                let hash = format!("{:064x}", mix64(i ^ 0x0D15_EA5E));
                let at = crate::store::clips::iso8601(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_760_000_000 + i));
                let pinned = (i % 166 == 0) as i64;
                if i % 100 == 0 {
                    let preview = "TIFF image 2880×1800";
                    let body = search::prepare(preview);
                    let cost = cost::clip(preview.len() as u64, 2, [cost::flavor(7_600_000, true), cost::flavor(7_600_000, true)], body.len() as u64);
                    clip.execute(rusqlite::params![id, "image", hash, preview, at, pinned, cost as i64]).unwrap();
                    let rowid = tx.last_insert_rowid();
                    for uti in ["public.tiff", "public.png"] {
                        on_disk.execute(rusqlite::params![id, uti, format!("/blobs/{id}/{uti}.bin")]).unwrap();
                    }
                    index.execute(rusqlite::params![rowid, body]).unwrap();
                    continue;
                }
                let len = if heavy && i % 50 == 1 { 4_096 + ((r >> 20) % 61_440) as usize } else { fixture_len(r) };
                let text = synth_text(i, len);
                let preview = crate::store::clips::truncate_on_char_boundary(&text, crate::contracts::PREVIEW_TEXT_MAX_BYTES);
                let body = search::prepare(&text);
                let cost = cost::clip(preview.len() as u64, 2, [cost::flavor(text.len() as u64, false)], body.len() as u64);
                clip.execute(rusqlite::params![id, "text", hash, preview, at, pinned, cost as i64]).unwrap();
                let rowid = tx.last_insert_rowid();
                inline.execute(rusqlite::params![id, text.as_bytes(), text.len() as i64]).unwrap();
                index.execute(rusqlite::params![rowid, body]).unwrap();
            }
        }
        tx.commit().unwrap();
        let _: (i64, i64, i64) = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap();
    }

    /// Ask the kernel to forget the file's cached pages, so the next read of it is from the disk —
    /// what the first launch after an update meets when the history has not been read since boot.
    /// Linux only (`posix_fadvise`); elsewhere the measurement is of a warm cache, and says so.
    fn uncache(path: &Path) -> bool {
        #[cfg(target_os = "linux")]
        {
            use std::os::fd::AsRawFd;
            let file = std::fs::File::open(path).unwrap();
            file.sync_all().unwrap();
            // SAFETY: a valid descriptor, the whole file, and an advice that changes no data.
            unsafe { libc::posix_fadvise(file.as_raw_fd(), 0, 0, libc::POSIX_FADV_DONTNEED) == 0 }
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = path;
            false
        }
    }

    /// What the copy before migrating costs on a 0.3.0 history (schema 9) — the one launch that pays
    /// for it, on the main thread, before any window — and what the whole open costs around it, at
    /// `DIBS_MIGRATE_CLIPS` clips (default 100,000) of `fill_at_9`'s mix (`DIBS_MIGRATE_MIX=heavy`
    /// for the heavier one), in a directory under `DIBS_MIGRATE_DIR` (default the system's temp
    /// directory). Each measured twice: once with the file's pages dropped from the page cache, once
    /// warm. Prints; asserts only that the copy is the whole history at 9.
    ///
    /// `DIBS_MIGRATE_CLIPS=1000000 cargo test --lib store::migrations::tests::the_copy_before_migrating_costs -- --ignored --nocapture`
    #[test]
    #[ignore = "a measurement: builds a large schema-9 history"]
    fn the_copy_before_migrating_costs() {
        let n: u64 = std::env::var("DIBS_MIGRATE_CLIPS").ok().and_then(|v| v.parse().ok()).unwrap_or(100_000);
        let heavy = std::env::var("DIBS_MIGRATE_MIX").is_ok_and(|m| m == "heavy");
        let root = std::env::var_os("DIBS_MIGRATE_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let dir = tempfile::tempdir_in(root).unwrap();
        let db = dir.path().join("dibs.db");
        let mix = if heavy { "heavy" } else { "real" };
        let mib = |p: &Path| std::fs::metadata(p).map(|m| m.len() as f64 / 1048576.0).unwrap_or(0.0);

        let t = std::time::Instant::now();
        fill_at_9(&db, n, heavy);
        eprintln!("[migrate] {n} clips, {mix}: filled in {:.1?}, {:.0} MiB", t.elapsed(), mib(&db));

        for pass in ["cold", "warm"] {
            let cold = pass == "cold" && uncache(&db);
            let conn = Connection::open(&db).unwrap();
            conn.pragma_update(None, "journal_mode", "WAL").unwrap();
            let t = std::time::Instant::now();
            let copy = back_up_before_migrating(&conn, &db).unwrap().expect("a history at 9 is copied");
            let copied = t.elapsed();
            drop(conn);
            let old = read_only(&copy);
            assert_eq!(current_version(&old).unwrap(), 9);
            let rows: i64 = old.query_row("SELECT COUNT(*) FROM clips", [], |r| r.get(0)).unwrap();
            assert_eq!(rows, n as i64, "the copy is the whole history");
            drop(old);
            eprintln!(
                "[migrate] {n} clips, {mix}, {}: the copy (VACUUM INTO) {:.2?}, {:.0} MiB from {:.0} MiB",
                if cold { "cold" } else { "warm" },
                copied,
                mib(&copy),
                mib(&db)
            );
            std::fs::remove_file(&copy).unwrap();
        }

        // The whole open, as the launch does it — the check (skipped past 64 MiB), the copy, 10 and
        // 11 — cold, once: it migrates the file.
        let cold = uncache(&db);
        let t = std::time::Instant::now();
        let store = recovery::open_or_recover(&db).unwrap();
        let opened = t.elapsed();
        assert!(store.recovery().is_none());
        assert_eq!(current_version(&store.conn()).unwrap(), LATEST_VERSION);
        drop(store);
        eprintln!(
            "[migrate] {n} clips, {mix}, {}: the whole open (check, copy, migrations 10 and 11) {:.2?}",
            if cold { "cold" } else { "warm" },
            opened
        );
    }

    // ── A launch that cannot finish the copy ─────────────────────────────────────────────────────
    //
    // The copy is the one step of a 0.3.0 history's first 0.4.0 launch that writes in proportion to
    // the history, so it is where a full disk lands, and the longest step a quit, a crash or the
    // handover's SIGTERM can land in. Either way the history must still be the 0.3.0 one, whole,
    // which 0.3.0 opens; and the next launch with room must make the copy and migrate.

    const COPY_CHILD_DB: &str = "DIBS_COPY_CHILD_DB";
    const COPY_CHILD_LIMIT: &str = "DIBS_COPY_CHILD_LIMIT";

    /// Run the ignored test `name` of this binary as a process of its own, for `db`.
    fn run_copy_child(name: &str, db: &Path, limit: Option<u64>) -> std::process::Command {
        let mut child = std::process::Command::new(std::env::current_exe().unwrap());
        child
            .args([name, "--exact", "--ignored", "--nocapture", "--test-threads=1"])
            .env(COPY_CHILD_DB, db)
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        if let Some(limit) = limit {
            child.env(COPY_CHILD_LIMIT, limit.to_string());
        }
        child
    }

    /// The child half of the copy tests: open the history the parent names, as the launch does —
    /// under a limit on the size of any file it writes, when the parent sets one (a disk that fills
    /// while the copy is written: `write` fails, as on a full disk, instead of the signal that would
    /// end the process) — and say how it went.
    #[test]
    #[ignore = "the child half of the copy tests, which run it as a process of their own"]
    fn copy_child_process() {
        let Some(db) = std::env::var_os(COPY_CHILD_DB).map(PathBuf::from) else {
            return;
        };
        if let Some(limit) = std::env::var(COPY_CHILD_LIMIT).ok().and_then(|l| l.parse::<u64>().ok()) {
            // SAFETY: plain libc calls on this process alone, before any thread of its own is started.
            unsafe {
                libc::signal(libc::SIGXFSZ, libc::SIG_IGN);
                let rl = libc::rlimit { rlim_cur: limit as libc::rlim_t, rlim_max: limit as libc::rlim_t };
                assert_eq!(libc::setrlimit(libc::RLIMIT_FSIZE, &rl), 0, "the limit could not be set");
            }
        }
        match Store::open(&db) {
            Ok(store) => println!("child: opened at {}", current_version(&store.conn()).unwrap()),
            Err(e) => println!("child: refused: {}", crate::store::recovery::classify(&e)),
        }
    }

    /// What must be true of a 0.3.0 history after a launch that did not finish its copy: still at 9,
    /// sound, every clip there, and no copy offered as a way back.
    fn still_the_0_3_0_history(db: &Path, n: i64, what: &str) {
        let conn = read_only(db);
        assert_eq!(current_version(&conn).unwrap(), 9, "{what}: the history is not at 9");
        let check: String = conn.query_row("PRAGMA integrity_check", [], |r| r.get(0)).unwrap();
        assert_eq!(check, "ok", "{what}");
        let rows: i64 = conn.query_row("SELECT COUNT(*) FROM clips", [], |r| r.get(0)).unwrap();
        assert_eq!(rows, n, "{what}: clips lost");
        drop(conn);
        assert!(backups(db).is_empty(), "{what}: a copy that was never finished is offered: {:?}", backups(db));
    }

    /// And the next launch, with room and time, makes the copy and migrates — leaving no unfinished
    /// copy behind.
    fn the_next_launch_copies_and_migrates(db: &Path, n: i64, what: &str) {
        let store = Store::open(db).unwrap_or_else(|e| panic!("{what}: the next launch: {e}"));
        assert_eq!(current_version(&store.conn()).unwrap(), LATEST_VERSION, "{what}");
        drop(store);
        let copy = backup_path(db, LATEST_VERSION);
        let old = read_only(&copy);
        assert_eq!(current_version(&old).unwrap(), 9, "{what}");
        let rows: i64 = old.query_row("SELECT COUNT(*) FROM clips", [], |r| r.get(0)).unwrap();
        assert_eq!(rows, n, "{what}: the copy is not the whole history");
        assert!(partial_backups(db).is_empty(), "{what}: {:?}", partial_backups(db));
    }

    /// The disk fills while the copy is written: the launch refuses, as a disk problem and never as
    /// damage, the history is the 0.3.0 one byte for byte, and the half-made copy is gone.
    #[test]
    fn a_copy_the_disk_cannot_finish_leaves_the_0_3_0_history_whole() {
        const LIMIT: u64 = 256 * 1024;
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("dibs.db");
        fill_at_9(&db, 3_000, false);
        let size = std::fs::metadata(&db).unwrap().len();
        assert!(size > 4 * LIMIT, "the premise: the copy runs past the limit ({size} bytes)");
        let before = std::fs::read(&db).unwrap();

        let out = run_copy_child("store::migrations::tests::copy_child_process", &db, Some(LIMIT)).output().unwrap();
        let said = String::from_utf8_lossy(&out.stdout);
        assert!(said.contains("child: refused"), "the launch went on without its copy: {said}");
        assert!(
            said.contains("child: refused: disk full") || said.contains("child: refused: io error"),
            "refused as something other than a disk problem — what the alert says depends on it: {said}"
        );

        assert_eq!(std::fs::read(&db).unwrap(), before, "the history was written to");
        still_the_0_3_0_history(&db, 3_000, "a full disk");
        assert!(partial_backups(&db).is_empty(), "the half-made copy holds the space: {:?}", partial_backups(&db));
        the_next_launch_copies_and_migrates(&db, 3_000, "a full disk");
    }

    /// The launch is killed while the copy is written — the handover's SIGTERM, a force-quit, a
    /// crash: the history is the 0.3.0 one, whole, the copy is never offered half-made, and the
    /// next launch makes it whole. Killed when the copy has begun to be written, which is an event,
    /// not a time; a round whose copy finished first proves nothing and is run again from a fresh
    /// 0.3.0 file.
    #[test]
    fn a_launch_killed_while_copying_leaves_the_0_3_0_history_whole() {
        let dir = tempfile::tempdir().unwrap();
        let pristine = dir.path().join("pristine.db");
        fill_at_9(&pristine, 20_000, false);
        let db = dir.path().join("dibs.db");
        let mut partial = backup_path(&db, LATEST_VERSION).into_os_string();
        partial.push(PARTIAL_SUFFIX);
        let partial = PathBuf::from(partial);

        let mut mid_copy = 0;
        for round in 0..20 {
            // The `-wal` too: one a kill left holding a commit of 10 would be read into the fresh file.
            let sidecars = [dir.path().join("dibs.db-wal"), dir.path().join("dibs.db-shm")];
            for f in [&db, &partial, &backup_path(&db, LATEST_VERSION), &sidecars[0], &sidecars[1]] {
                let _ = std::fs::remove_file(f);
            }
            std::fs::copy(&pristine, &db).unwrap();
            let mut child = run_copy_child("store::migrations::tests::copy_child_process", &db, None)
                .stdout(std::process::Stdio::null())
                .spawn()
                .unwrap();
            // Begun: bytes in the copy, wherever it is being written — the `.partial` this build
            // writes it to, or the copy's own name, where one written in place would be.
            let finished = backup_path(&db, LATEST_VERSION);
            let killed = loop {
                if [&partial, &finished].iter().any(|f| std::fs::metadata(f).is_ok_and(|m| m.len() > 0)) {
                    child.kill().unwrap();
                    break true;
                }
                if child.try_wait().unwrap().is_some() {
                    break false;
                }
                std::thread::sleep(std::time::Duration::from_micros(200));
            };
            let _ = child.wait();
            // A copy under its own name is one offered as the way back (`usable_backup`): whatever
            // the kill interrupted, it is a whole one, at 9 — never half of one.
            if finished.exists() {
                let whole = rusqlite::Connection::open_with_flags(&finished, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
                    .and_then(|old| {
                        let version: u32 = old.query_row("PRAGMA user_version", [], |r| r.get(0))?;
                        let rows: i64 = old.query_row("SELECT COUNT(*) FROM clips", [], |r| r.get(0))?;
                        Ok((version, rows))
                    });
                assert!(
                    matches!(whole, Ok((9, 20_000))),
                    "round {round}: the copy offered as the way back is not the whole history at 9: {whole:?}"
                );
            }
            if !killed || finished.exists() || current_version(&read_only(&db)).unwrap() != 9 {
                continue;
            }
            mid_copy += 1;
            let what = format!("round {round}, killed mid-copy");
            still_the_0_3_0_history(&db, 20_000, &what);
            the_next_launch_copies_and_migrates(&db, 20_000, &what);
            if mid_copy == 3 {
                break;
            }
        }
        assert!(mid_copy > 0, "no kill landed while the copy was being written");
    }

    // ── The re-check of fx-mig ───────────────────────────────────────────────────────────────────

    /// A 0.3.0 history's first launch of this build runs two migrations after its copy, 10 and 11.
    /// One whose upgrade stopped between them — 11 failing (a full disk, a lock), or the launch
    /// killed — left the history at 10, which 0.3.0 does not open; and the next launch, finding a
    /// history at 10, copied it again, at 10, over the copy at 9. 0.3.0's alert then had no copy to
    /// offer: the lockout the copy exists to prevent. Whatever stops a launch's upgrade, the copy the
    /// previous release opens is still there when the next launch has finished it.
    #[test]
    fn a_launch_whose_upgrade_stops_part_way_keeps_the_copy_the_previous_release_opens() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("dibs.db");
        database_at(&db, 9);
        let stopped_at = {
            // The first launch, as `Store::open` runs it: the copy, then the migrations — 11 failing.
            let conn = Connection::open(&db).unwrap();
            conn.pragma_update(None, "journal_mode", "WAL").unwrap();
            back_up_before_migrating(&conn, &db).unwrap().expect("the premise: a history at 9 is copied");
            let eleven_fails: Vec<(u32, &str)> = MIGRATIONS
                .iter()
                .map(|&(v, sql)| if v == 11 { (v, "SELECT * FROM a_table_no_build_made;") } else { (v, sql) })
                .collect();
            assert!(matches!(apply(&conn, &eleven_fails), Err(StoreError::Migration { version: 11, .. })));
            current_version(&conn).unwrap()
        };

        // The next launch finishes it.
        let store = Store::open(&db).unwrap();
        assert_eq!(current_version(&store.conn()).unwrap(), LATEST_VERSION);
        drop(store);
        let back = usable_backup(&db, 9).expect("0.3.0 is left with no copy of its history it can open");
        let old = read_only(&back);
        assert_eq!(current_version(&old).unwrap(), 9);
        let preview: String = old.query_row("SELECT preview_text FROM clips", [], |r| r.get(0)).unwrap();
        assert_eq!(preview, "before the upgrade");
        // And until then the history was the one 0.3.0 opens as it is: a launch's upgrade is whole or
        // not at all.
        assert_eq!(stopped_at, 9, "the stopped launch left the history at neither end");
    }

    /// An r040 tester's history: 0.3.0's at 9, copied to `pre-v10` and taken to 10 by an r040 build;
    /// then this build copies it, at 10, to the latest migration backup and takes it through 12.
    /// Both copies are kept, and each build the update waiter may fall back to finds the one it
    /// opens — 0.3.0 the copy at 9, an r040 build the one at 10.
    #[test]
    fn a_history_an_r040_build_upgraded_keeps_a_way_back_for_0_3_0_and_for_r040() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("dibs.db");
        database_at(&db, 9);
        {
            let conn = Connection::open(&db).unwrap();
            conn.pragma_update(None, "journal_mode", "WAL").unwrap();
            let r040 = backup_path(&db, 10);
            crate::private_files::create_file(&r040).unwrap();
            conn.execute("VACUUM INTO ?1", [r040.to_string_lossy()]).unwrap();
            let up_to_10: Vec<(u32, &str)> = MIGRATIONS.iter().copied().filter(|(v, _)| *v <= 10).collect();
            apply(&conn, &up_to_10).unwrap();
        }
        drop(Store::open(&db).unwrap());

        let kept: Vec<u32> = backups(&db).into_iter().map(|(v, _)| v).collect();
        assert_eq!(kept, vec![LATEST_VERSION, 10]);
        let version_of = |copy: PathBuf| current_version(&read_only(&copy)).unwrap();
        assert_eq!(usable_backup(&db, 9).map(version_of), Some(9), "0.3.0's way back");
        assert_eq!(usable_backup(&db, 10).map(version_of), Some(10), "an r040 build's way back");
    }

    /// 11 replaces `01b4e98`'s two triggers, which moved memberships and counted nothing, and adds the
    /// census's five. So on a history that text left — with a held clip on a board, a clip on two
    /// boards, and a membership on a board in its undo window besides — every kind of write after the
    /// upgrade keeps `board_census` what the boards hold: a boarded clip pinned and unpinned, held and
    /// put back, re-costed, re-keyed and erased; a membership added on a second board and removed from
    /// its last; and the clip a membership was waiting for, arriving.
    #[test]
    fn after_11_every_write_keeps_the_board_census_on_a_history_01b4e98_left() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("dibs.db");
        let key = NestKey::generate().unwrap();
        let (commit, text) = PRERELEASE_10[1];
        left_at_10_by(&db, text, &key);
        {
            let conn = Connection::open(&db).unwrap();
            raw_clip(&conn, "c4", "h4", "a held clip on a board", false);
            conn.execute_batch(
                "UPDATE clips SET deleted_at = '2026-10-29T12:00:00.000Z' WHERE id = 'c4';
                 INSERT INTO board_clips (board_id, clip_hash, position, added_at)
                      VALUES ('b1', 'h4', 'P', '2026-10-29T10:00:00Z'),
                             ('b2', 'h2', 'M', '2026-10-29T10:00:00Z'),
                             ('b2', 'h1', 'N', '2026-10-29T10:00:00Z');",
            )
            .unwrap();
        }

        let store = recovery::open_or_recover(&db).unwrap();
        assert!(store.recovery().is_none(), "{commit}: moved aside");
        assert_eq!(current_version(&store.conn()).unwrap(), LATEST_VERSION);
        let cost_of = |id: &str| -> i64 { store.conn().query_row("SELECT cost FROM clips WHERE id = ?1", [id], |r| r.get(0)).unwrap() };
        assert_eq!(board_census(&store), (2, cost_of("c1") + cost_of("c2")), "{commit}: h1 and h2, each once");
        census_agrees(&store, "upgraded");

        for (what, sql) in [
            ("pinned", "UPDATE clips SET pinned = 1 WHERE id = 'c2'"),
            ("unpinned", "UPDATE clips SET pinned = 0 WHERE id = 'c2'"),
            ("held", "UPDATE clips SET deleted_at = '2026-10-30T10:00:00.000Z' WHERE id = 'c1'"),
            ("put back", "UPDATE clips SET deleted_at = NULL WHERE id = 'c4'"),
            ("re-costed", "UPDATE clips SET cost = cost + 7 WHERE id = 'c2'"),
            ("re-keyed", "UPDATE clips SET hash = 'h2-rekeyed' WHERE id = 'c2'"),
            (
                "on a second board",
                "INSERT INTO board_clips (board_id, clip_hash, position, added_at) VALUES ('b2', 'h4', 'Q', '2026-10-30T10:00:00Z')",
            ),
            ("off one board", "DELETE FROM board_clips WHERE board_id = 'b1' AND clip_hash = 'h4'"),
            ("off its last", "DELETE FROM board_clips WHERE board_id = 'b2' AND clip_hash = 'h4'"),
            ("erased", "DELETE FROM clips WHERE id = 'c2'"),
        ] {
            store.conn().execute_batch(sql).unwrap_or_else(|e| panic!("{what}: {e}"));
            census_agrees(&store, what);
        }
        raw_clip(&store.conn(), "c5", "h-not-here-yet", "the clip a membership waited for", false);
        census_agrees(&store, "arrived");
        assert_eq!(board_census(&store), (1, cost_of("c5")), "only the clip that arrived is live, unpinned and on a board");
    }

    fn column_exists(conn: &Connection, table: &str, column: &str) -> bool {
        conn.prepare(&format!("PRAGMA table_info({table})"))
            .unwrap()
            .query_map([], |row| row.get::<_, String>(1))
            .unwrap()
            .any(|name| name.is_ok_and(|name| name == column))
    }

    fn put_historical_rows(conn: &Connection, version: u32) -> (String, String) {
        let live_id = format!("live-{version}");
        let hidden_id = format!("hidden-{version}");
        for (id, hash, preview, meta, cost) in [
            (&live_id, format!("live-hash-{version}"), "ordinary searchable row", "{}", 701_i64),
            (
                &hidden_id,
                format!("hidden-hash-{version}"),
                "Private item",
                r#"{"secret":true,"label":"bank"}"#,
                809_i64,
            ),
        ] {
            if column_exists(conn, "clips", "cost") {
                conn.execute(
                    "INSERT INTO clips
                        (id, kind, hash, preview_text, first_copied_at, last_copied_at, meta_json, cost)
                     VALUES (?1, 'text', ?2, ?3, '2026-11-01T10:00:00Z',
                             '2026-11-01T10:00:00Z', ?4, ?5)",
                    rusqlite::params![id, hash, preview, meta, cost],
                )
                .unwrap();
            } else {
                conn.execute(
                    "INSERT INTO clips
                        (id, kind, hash, preview_text, first_copied_at, last_copied_at, meta_json)
                     VALUES (?1, 'text', ?2, ?3, '2026-11-01T10:00:00Z',
                             '2026-11-01T10:00:00Z', ?4)",
                    rusqlite::params![id, hash, preview, meta],
                )
                .unwrap();
            }
            let path = format!("/chosen/blobs/{version}/{id}.bin");
            conn.execute(
                "INSERT INTO clip_flavors (clip_id, uti, file_path, byte_size)
                 VALUES (?1, 'public.utf8-plain-text', ?2, 23)",
                rusqlite::params![id, path],
            )
            .unwrap();
        }
        if has(conn, "clip_search") {
            for (id, body) in [(&live_id, "ordinary searchable row"), (&hidden_id, "bank")] {
                conn.execute(
                    "INSERT INTO clip_search (rowid, body)
                     VALUES ((SELECT rowid FROM clips WHERE id = ?1), ?2)",
                    rusqlite::params![id, body],
                )
                .unwrap();
            }
        }
        (live_id, hidden_id)
    }

    fn assert_historical_rows_survived(store: &Store, version: u32, live_id: &str, hidden_id: &str) {
        let conn = store.conn();
        assert_eq!(current_version(&conn).unwrap(), LATEST_VERSION, "fixture {version}");
        assert_eq!(sqlite_master(&conn), fresh_schema(), "fixture {version}: schema drifted");
        assert_eq!(
            conn.query_row("SELECT COUNT(*) FROM clips", [], |row| row.get::<_, i64>(0)).unwrap(),
            2,
            "fixture {version}: a clip was lost"
        );
        let hidden: (String, i64) = conn
            .query_row(
                "SELECT preview_text, json_extract(meta_json, '$.secret') FROM clips WHERE id = ?1",
                [hidden_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(hidden, ("Private item".into(), 1), "fixture {version}: hidden state changed");
        let paths: Vec<String> = conn
            .prepare("SELECT file_path FROM clip_flavors ORDER BY clip_id")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .map(|row| row.unwrap())
            .collect();
        assert_eq!(
            paths,
            [
                format!("/chosen/blobs/{version}/{hidden_id}.bin"),
                format!("/chosen/blobs/{version}/{live_id}.bin"),
            ],
            "fixture {version}: an external flavor reference changed"
        );
        drop(conn);
        census_agrees(store, &format!("fixture {version}"));
    }

    /// Every schema version that a release can have left on disk is a fixture, not merely the
    /// newest predecessor. This catches a migration that accidentally assumes a column, index or
    /// trigger introduced later than the history it is upgrading.
    #[test]
    fn every_historical_schema_migrates_twice_without_losing_hidden_rows_or_file_references() {
        for version in 1..LATEST_VERSION {
            let dir = tempfile::tempdir().unwrap();
            let db = dir.path().join(format!("history-v{version}.db"));
            let (live_id, hidden_id) = {
                let conn = Connection::open(&db).unwrap();
                assert!(migrate_to(&conn, version).unwrap(), "fixture {version} exists");
                let ids = put_historical_rows(&conn, version);
                conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)").unwrap();
                ids
            };

            let store = Store::open(&db).unwrap_or_else(|error| panic!("fixture {version}: {error}"));
            assert_historical_rows_survived(&store, version, &live_id, &hidden_id);
            run_migrations(&store.conn()).unwrap();
            run_migrations(&store.conn()).unwrap();
            assert_historical_rows_survived(&store, version, &live_id, &hidden_id);
        }
    }

    /// A production history is in WAL mode, and committed rows can exist only in its sidecar when
    /// an update begins. The migration copy and the migration itself must both see those rows.
    #[test]
    fn a_wal_bearing_historical_fixture_keeps_uncheckpointed_rows_in_the_copy_and_the_upgrade() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("history-v8.db");
        let writer = Connection::open(&db).unwrap();
        writer.pragma_update(None, "journal_mode", "WAL").unwrap();
        writer.pragma_update(None, "wal_autocheckpoint", 0).unwrap();
        assert!(migrate_to(&writer, 8).unwrap());
        let (live_id, hidden_id) = put_historical_rows(&writer, 8);
        let wal = db.with_file_name("history-v8.db-wal");
        assert!(std::fs::metadata(&wal).is_ok_and(|meta| meta.len() > 0), "the fixture has no WAL");

        let store = Store::open(&db).unwrap();
        assert_historical_rows_survived(&store, 8, &live_id, &hidden_id);
        let copy = read_only(&backup_path(&db, LATEST_VERSION));
        assert_eq!(current_version(&copy).unwrap(), 8);
        assert_eq!(
            copy.query_row("SELECT COUNT(*) FROM clips", [], |row| row.get::<_, i64>(0)).unwrap(),
            2,
            "the pre-migration copy omitted rows committed in the WAL"
        );
        drop(copy);
        run_migrations(&store.conn()).unwrap();
        drop(store);
        drop(writer);

        let store = Store::open(&db).unwrap();
        assert_historical_rows_survived(&store, 8, &live_id, &hidden_id);
    }

    /// Migrations that do not replace the search index must leave a bounded backfill's cursor and
    /// completed rows alone. Restarting the migration runner must not restart or skip the work.
    #[test]
    fn a_partially_backfilled_history_keeps_its_cursor_and_completed_rows_across_two_runs() {
        let conn = Connection::open_in_memory().unwrap();
        assert!(migrate_to(&conn, 8).unwrap());
        let (live_id, hidden_id) = put_historical_rows(&conn, 8);
        conn.execute("DELETE FROM clip_search WHERE rowid = (SELECT rowid FROM clips WHERE id = ?1)", [&hidden_id])
            .unwrap();
        let cursor: i64 = conn
            .query_row("SELECT rowid FROM clips WHERE id = ?1", [&hidden_id], |row| row.get(0))
            .unwrap();
        conn.execute(
            "UPDATE clip_search_backfill SET next_rowid = ?1, done = 0 WHERE id = 1",
            [cursor],
        )
        .unwrap();

        run_migrations(&conn).unwrap();
        run_migrations(&conn).unwrap();

        assert_eq!(
            conn.query_row(
                "SELECT next_rowid, done FROM clip_search_backfill WHERE id = 1",
                [],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
            )
            .unwrap(),
            (cursor, 0)
        );
        assert_eq!(
            conn.query_row(
                "SELECT COUNT(*) FROM clip_search
                 WHERE rowid = (SELECT rowid FROM clips WHERE id = ?1)",
                [&live_id],
                |row| row.get::<_, i64>(0),
            )
            .unwrap(),
            1,
            "a completed backfill row was discarded"
        );
    }

    // ── 13: the links' new scheme ───────────────────────────────────────────────────────────────

    /// Migration 13 (0.5.1) moves the links Dibs stored in 0.5.0's scheme to `crate::links`'s, in
    /// every text it writes one into or carries one into, and never in a clip's (Review Focus 4).
    /// Catches a rewrite that misses a column — a kept answer whose citations would draw as blocked
    /// links, and whose hidden clip's link the hide's sweep could no longer find — and one that
    /// reaches a clip, whose text is its identity: rewritten, it would no longer be the clip its hash
    /// and its board name. And catches a rewrite that moves a note in recency order, or leaves its
    /// search on the words it no longer holds.
    #[test]
    fn the_link_migration_rewrites_every_stored_link_and_never_a_clips_text() {
        use crate::bridge_0_5_0::OLD_LINK_SCHEME;
        use crate::links::{CLIP, FILE, NOTE};
        // Each text with `<clip>`, `<note>` and `<file>` where its links go, spelled either way.
        let spelled = |text: &str, clip: &str, note: &str, file: &str| {
            text.replace("<clip>", clip).replace("<note>", note).replace("<file>", file)
        };
        let old = |text: &str| {
            let (clip, note, file) =
                (format!("{OLD_LINK_SCHEME}clip/"), format!("{OLD_LINK_SCHEME}note/"), format!("{OLD_LINK_SCHEME}file"));
            spelled(text, &clip, &note, &file)
        };
        let new = |text: &str| spelled(text, CLIP, NOTE, FILE);
        const ANSWER: &str = "See [the parcel](<clip>c1), [Parcels](<note>n1) and [Q3.pdf](<file>/Users/me/Q3.pdf).";
        const TITLE: &str = "What is <clip>c1?";
        const NOTE_TITLE: &str = "From <note>n0";
        const NOTE_BODY: &str = "UPS 1Z999, from [the email](<clip>c1)";
        const SNIPPET: &str = "Tracking: [UPS](<clip>c1)";
        const PROMPT: &str = "Compare {{selection}} with <clip>c1";
        const COPIED: &str = "see <clip>abc";
        const HASH: &str = "h-copied-link";
        const NOTE_EDITED: &str = "2026-12-01T09:00:00.000Z";

        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("dibs.db");
        database_at(&db, 12);
        let conn = Connection::open(&db).unwrap();
        raw_clip(&conn, "c-copied", HASH, &old(COPIED), false);
        conn.execute_batch(&format!(
            "INSERT INTO boards (id, name, fold, position, created_at, updated_at)
                  VALUES ('b1', 'Acme', '{acme}', 'M', '2026-12-01T09:00:00Z', '2026-12-01T09:00:00Z');
             INSERT INTO board_clips (board_id, clip_hash, position, added_at)
                  VALUES ('b1', '{HASH}', 'M', '2026-12-01T09:00:00Z');",
            acme = boards::fold_name("Acme"),
        ))
        .unwrap();
        conn.execute(
            "INSERT INTO conversations (id, title, provider, model, created_at, updated_at)
             VALUES ('k1', ?1, 'anthropic', 'm', '2026-12-01T09:00:00Z', '2026-12-01T09:00:00Z')",
            [old(TITLE)],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO messages (id, conversation_id, role, content, created_at)
             VALUES ('m1', 'k1', 'assistant', ?1, '2026-12-01T09:00:00Z')",
            [old(ANSWER)],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO notes (id, title, body, created_at, updated_at) VALUES ('n1', ?1, ?2, ?3, ?3)",
            [old(NOTE_TITLE), old(NOTE_BODY), NOTE_EDITED.to_owned()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO snippets (id, name, fold, body, created_at, updated_at)
             VALUES ('s1', 'track', 'track', ?1, '2026-12-01T09:00:00Z', '2026-12-01T09:00:00Z')",
            [old(SNIPPET)],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO saved_prompts (id, keyword, title, template) VALUES ('p1', 'cmp', 'Compare', ?1)",
            [old(PROMPT)],
        )
        .unwrap();
        // The clip as it is before the launch, byte for byte: its row, its flavour, its board.
        fn clip_of(conn: &Connection) -> (String, String, Vec<u8>, Vec<(String, String)>) {
            let (text, hash): (String, String) = conn
                .query_row("SELECT preview_text, hash FROM clips WHERE id = 'c-copied'", [], |r| Ok((r.get(0)?, r.get(1)?)))
                .unwrap();
            let inline: Vec<u8> =
                conn.query_row("SELECT inline_blob FROM clip_flavors WHERE clip_id = 'c-copied'", [], |r| r.get(0)).unwrap();
            let boarded = conn
                .prepare("SELECT board_id, clip_hash FROM board_clips ORDER BY board_id")
                .unwrap()
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
                .unwrap()
                .map(|r| r.unwrap())
                .collect();
            (text, hash, inline, boarded)
        }
        fn notes_matching(conn: &Connection, word: &str) -> i64 {
            conn.query_row("SELECT COUNT(*) FROM notes_fts WHERE notes_fts MATCH ?1", [word], |r| r.get(0)).unwrap()
        }
        let old_word = OLD_LINK_SCHEME.trim_end_matches("://");
        let before = clip_of(&conn);
        assert_eq!(before.0, old(COPIED), "the premise: the clip's text holds an old link");
        assert_eq!(notes_matching(&conn, old_word), 1, "the premise: the note is found by the old scheme's word");
        drop(conn);

        let store = Store::open(&db).unwrap();
        let conn = store.conn();
        assert!(current_version(&conn).unwrap() >= 13, "the premise: it migrated");

        let text = |sql: &str| -> String { conn.query_row(sql, [], |r| r.get(0)).unwrap() };
        assert_eq!(text("SELECT content FROM messages WHERE id = 'm1'"), new(ANSWER), "a kept answer");
        assert_eq!(text("SELECT title FROM conversations WHERE id = 'k1'"), new(TITLE), "a thread's title");
        assert_eq!(text("SELECT title FROM notes WHERE id = 'n1'"), new(NOTE_TITLE), "a note's title");
        assert_eq!(text("SELECT body FROM notes WHERE id = 'n1'"), new(NOTE_BODY), "a note's body");
        assert_eq!(text("SELECT body FROM snippets WHERE id = 's1'"), new(SNIPPET), "a snippet's body");
        assert_eq!(text("SELECT template FROM saved_prompts WHERE id = 'p1'"), new(PROMPT), "a saved prompt");

        assert_eq!(clip_of(&conn), before, "a clip's text, flavour, hash or board changed");
        assert_eq!(before.1, HASH);
        assert_eq!(before.3, [("b1".to_owned(), HASH.to_owned())]);

        assert_eq!(notes_matching(&conn, "dibs"), 1, "the note's search does not know its new links");
        assert_eq!(notes_matching(&conn, old_word), 0, "the note is still found by words it no longer holds");
        assert_eq!(text("SELECT updated_at FROM notes WHERE id = 'n1'"), NOTE_EDITED, "the rewrite moved the note in recency");
    }
}
