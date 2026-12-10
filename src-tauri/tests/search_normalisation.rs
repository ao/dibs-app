//! What this build's search does to ten hostile inputs, in four modes — measured,
//! committed, and compared byte for byte on every run.
//!
//! ## Why this file is a snapshot rather than a set of expectations
//!
//! **✱ Its premise came true on 2026-10-05 and this paragraph is the record of it.**
//! It read: *"Nothing in this tree normalises a query or a stored body… The consequence
//! is that which normal form the source application happened to produce decides
//! whether a user's own vocabulary reaches their own history. That is not a bug this
//! file fixes; it is a behaviour this file writes down… so that the first change to the
//! fold shows up here as a diff rather than as a user report."*
//!
//! It did. `T-05.3` landed `store::normalize` and the migration that recreates
//! `clip_search` as `fts5(body, tokenize = 'trigram remove_diacritics 1')`, so a stored
//! body is now width-folded and composed at write time and a query is folded the same
//! way before it reaches the index. **Four of this file's ten tests went red**, which
//! is this file working: three were expectations of the unfolded behaviour and are
//! re-recorded below with the decision that superseded each, and the fourth is the
//! snapshot itself.
//!
//! **Two of the four were red for a reason that was NOT the fold working**, and
//! separating those from the three took measuring rather than reading. A full-width
//! query reached **zero** rows where the unfolded build reached one, because the body
//! was folded and the query was not; and a `regex` pattern reached **zero** rows,
//! because the scan's only haystack had become the folded body while `regex`'s needle
//! folds nothing. Both were repaired rather than re-recorded. **A snapshot diff does
//! not tell you which of its lines is an improvement** — that is a reading, and this
//! file is where the reading is written down.
//!
//! What remains true, and is why this is still a snapshot: the fold is a *decision*
//! (`D14` P1, `DIBS-M54`) and not a universal, so the next change to it must show up
//! here as a diff too. Every re-recorded test below quotes what it used to assert.
//!
//! ## The ten inputs are fixed elsewhere
//!
//! They are named in the epic task that commissioned this file, deliberately, so that
//! two authors cannot measure two different things. Changing one of them changes what
//! the snapshot means, so the constants below carry the code points rather than the
//! rendered glyphs wherever the two spellings look identical on screen — an NFC
//! `café` and an NFD `café` are the same picture and a different string, which is the
//! whole subject.
//!
//! ## How to read the snapshot
//!
//! `src-tauri/tests/snapshots/search-normalisation.txt` holds one data line per
//! (input, query, mode) triple: ten inputs, one designated query each, four modes.
//! The `row-count` column is the number of rows the *whole ten-clip store* returned,
//! which is the measurement — it is not "did this input match", because a query
//! derived from one hostile input frequently reaches another, and that collision is
//! the finding. Which modes returned the input's own row is recorded separately, in
//! the comment block the same generator writes, so a reader never has to infer it.
//!
//! Regenerate deliberately, one snapshot at a time:
//!
//! ```sh
//! DIBS_SNAPSHOT=search-normalisation cargo test -j 2 --test search_normalisation
//! ```
//!
//! There is no blanket refresh, for `40-validation/screenshot-policy.md` §10.2's
//! reason: a command that rewrites every baseline is how a suite stops being
//! evidence.

use dibs_lib::capture::classify::UTI_TEXT;
use dibs_lib::contracts::{ClipKind, ClipSource, PREVIEW_TEXT_MAX_BYTES};
use dibs_lib::store::clips::{insert, new_id, FlavorBytes, NewClip, NewFlavor};
use dibs_lib::store::search::{search, SearchMode, SortBy, SEARCH_TEXT_MAX_BYTES};
use dibs_lib::store::Store;
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

// ── the ten inputs ───────────────────────────────────────────────────────────

/// `café au lait` with a precomposed U+00E9.
const NFC_CAFE: &str = "caf\u{e9} au lait";
/// The same text, `e` followed by a combining acute U+0301. One byte longer.
const NFD_CAFE: &str = "cafe\u{301} au lait";
/// `CAFÉ AU LAIT` with a precomposed U+00C9 — the upper case of `NFC_CAFE`.
const UPPER_CAFE: &str = "CAF\u{c9} AU LAIT";
/// `marmalade` in the U+FF41..U+FF5A full-width Latin block.
const FULLWIDTH: &str = "\u{ff4d}\u{ff41}\u{ff52}\u{ff4d}\u{ff41}\u{ff4c}\u{ff41}\u{ff44}\u{ff45}";
/// The same nine letters in ASCII.
const ASCII_MARMALADE: &str = "marmalade";
/// `한글 테스트`, precomposed syllables from the U+AC00 block.
const HANGUL_SYL: &str = "\u{d55c}\u{ae00} \u{d14c}\u{c2a4}\u{d2b8}";
/// The same five syllables written as conjoining jamo (U+1100/U+1160/U+11A8 blocks):
/// 한 = 한, 글 = 글, 테 = 테, 스 = 스, 트 = 트. Thirteen chars where
/// [`HANGUL_SYL`] is six.
const HANGUL_JAMO: &str = "\u{1112}\u{1161}\u{11ab}\u{1100}\u{1173}\u{11af} \u{1110}\u{1166}\u{1109}\u{1173}\u{1110}\u{1173}";
/// `微信 支付` — two two-character Han words, which is the shape of an ordinary CJK
/// query and shorter than a trigram.
const HAN: &str = "\u{5fae}\u{4fe1} \u{652f}\u{4ed8}";
/// A body with U+0022 in it, so the FTS5 phrase quoting has something to escape.
const QUOTED: &str = "he said \"hello\"";

/// `LONG`'s total size: 4 MiB of ASCII.
const LONG_BYTES: usize = 4 * 1024 * 1024;
/// Where `needle-inside-the-cap` begins — 72 bytes short of
/// [`SEARCH_TEXT_MAX_BYTES`], so the whole needle is inside the index's cap.
const INSIDE_AT: usize = 131_000;
/// Where `needle-past-the-cap` begins — 23x past the cap.
const PAST_AT: usize = 3_000_000;
const NEEDLE_INSIDE: &str = "needle-inside-the-cap";
const NEEDLE_PAST: &str = "needle-past-the-cap";

/// The filler is a single repeated character, and that is a choice with a reason.
///
/// Prose filler makes `fuzzy` and `mixed` unreadable: a subsequence matcher finds
/// `c a f e` scattered across 131 KB of English without difficulty, so every count in
/// the snapshot would be one larger for a reason that is about the filler rather than
/// about the input under test. `x` carries no letter any of the ten queries needs,
/// which is the same fixture choice `DIBS-066` criteria 9 and 10 already make.
const FILLER: char = 'x';

const ID_NFC: &str = "NFC-cafe";
const ID_NFD: &str = "NFD-cafe";
const ID_UPPER: &str = "UPPER-CAFE";
const ID_FULLWIDTH: &str = "FULLWIDTH";
const ID_ASCII: &str = "ASCII";
const ID_HANGUL_SYL: &str = "HANGUL-SYL";
const ID_HANGUL_JAMO: &str = "HANGUL-JAMO";
const ID_HAN: &str = "HAN";
const ID_QUOTED: &str = "QUOTED";
const ID_LONG: &str = "LONG";

/// One designated query per input, so the snapshot's forty lines are ten inputs by
/// four modes and every line names the input the query was derived from.
///
/// Each query is the hostile half of its own input: the accented spelling for the
/// precomposed clip, the unaccented one for the decomposed clip, the full-width
/// letters for the full-width clip, the two-character word for the CJK clip. The
/// additional queries the criteria below need — `cafe` against the precomposed clip,
/// `needle-past-the-cap` against `LONG` — are asserted in their own tests rather than
/// added to the snapshot, because the line format is one query per input.
fn designated_query(id: &str) -> &'static str {
    match id {
        ID_NFC => "caf\u{e9}",
        ID_NFD => "cafe",
        ID_UPPER => "CAF\u{c9}",
        ID_FULLWIDTH => "\u{ff4d}\u{ff41}\u{ff52}\u{ff4d}\u{ff41}\u{ff4c}\u{ff41}\u{ff44}\u{ff45}",
        ID_ASCII => "marmalade",
        ID_HANGUL_SYL => "\u{d55c}\u{ae00}",
        ID_HANGUL_JAMO => "\u{1112}\u{1161}\u{11ab}\u{1100}\u{1173}\u{11af}",
        ID_HAN => "\u{5fae}\u{4fe1}",
        ID_QUOTED => "\"hello\"",
        ID_LONG => NEEDLE_INSIDE,
        other => panic!("no designated query for input {other:?}"),
    }
}

// The two offsets exist only to straddle `SEARCH_TEXT_MAX_BYTES`, and both sides of
// that relationship are constants — so this is a compile error rather than a test
// failure. A fixture that had drifted to the same side of the cap as its sibling would
// otherwise make criterion 7 assert the same thing twice and report it as two.
const _: () = assert!(
    INSIDE_AT + NEEDLE_INSIDE.len() <= SEARCH_TEXT_MAX_BYTES,
    "the fixture's \"inside\" needle is not inside SEARCH_TEXT_MAX_BYTES"
);
const _: () = assert!(
    PAST_AT > SEARCH_TEXT_MAX_BYTES,
    "the fixture's \"past\" needle is not past SEARCH_TEXT_MAX_BYTES"
);

/// `LONG`'s body: filler, the reachable needle, filler, the unreachable needle, filler.
fn long_input() -> String {
    let mut text = String::with_capacity(LONG_BYTES);
    text.extend(std::iter::repeat_n(FILLER, INSIDE_AT));
    text.push_str(NEEDLE_INSIDE);
    text.extend(std::iter::repeat_n(FILLER, PAST_AT - text.len()));
    text.push_str(NEEDLE_PAST);
    text.extend(std::iter::repeat_n(FILLER, LONG_BYTES - text.len()));

    assert_eq!(text.len(), LONG_BYTES, "LONG is not 4 MiB");
    assert_eq!(
        text.find(NEEDLE_INSIDE),
        Some(INSIDE_AT),
        "the inside needle moved"
    );
    assert_eq!(
        text.find(NEEDLE_PAST),
        Some(PAST_AT),
        "the past needle moved"
    );
    text
}

/// The ten inputs in the order the snapshot lists them.
fn inputs() -> Vec<(&'static str, String)> {
    vec![
        (ID_NFC, NFC_CAFE.to_owned()),
        (ID_NFD, NFD_CAFE.to_owned()),
        (ID_UPPER, UPPER_CAFE.to_owned()),
        (ID_FULLWIDTH, FULLWIDTH.to_owned()),
        (ID_ASCII, ASCII_MARMALADE.to_owned()),
        (ID_HANGUL_SYL, HANGUL_SYL.to_owned()),
        (ID_HANGUL_JAMO, HANGUL_JAMO.to_owned()),
        (ID_HAN, HAN.to_owned()),
        (ID_QUOTED, QUOTED.to_owned()),
        (ID_LONG, long_input()),
    ]
}

// ── the store under measurement ──────────────────────────────────────────────

/// The four modes, in `static MODES`' order (`src-tauri/src/store/search.rs:187-191`).
///
/// Named as strings and parsed through the public `SearchMode::parse`, so the
/// snapshot's `mode` column is coupled to the table the settings schema offers rather
/// than to a list written out here. A fifth mode, or a renamed one, fails
/// [`the_mode_column_names_only_modes_this_build_parses`] before it reaches a data
/// line.
const MODE_NAMES: [&str; 4] = ["exact", "fuzzy", "regex", "mixed"];

fn modes() -> Vec<(&'static str, SearchMode)> {
    MODE_NAMES
        .iter()
        .map(|name| {
            let mode = SearchMode::parse(name)
                .unwrap_or_else(|err| panic!("this build cannot parse mode {name:?}: {err}"));
            (*name, mode)
        })
        .collect()
}

/// Largest prefix of `text` that is at most `max` bytes and ends on a char boundary.
///
/// `clips::truncate_on_char_boundary` is `pub(super)`, so an integration test cannot
/// call it. This is the same rule for the same reason: a preview cut mid-character is
/// not a `String`.
fn preview(text: &str) -> String {
    let max = PREVIEW_TEXT_MAX_BYTES;
    if text.len() <= max {
        return text.to_owned();
    }
    let mut end = max;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

/// A store holding exactly the named inputs, as text clips with no name and no
/// secret, one second apart so `SortBy::FirstCopiedAt` is a total order.
///
/// Returns the store and the clip id each input was given, because the criteria below
/// assert *which* row came back and not merely how many.
fn store_holding(wanted: &[&str]) -> (Store, BTreeMap<&'static str, String>) {
    let store = Store::open_in_memory().expect("in-memory store");
    let mut ids = BTreeMap::new();

    for (index, (id, text)) in inputs()
        .into_iter()
        .filter(|(id, _)| wanted.contains(id))
        .enumerate()
    {
        let clip_id = new_id();
        let clip = NewClip {
            id: clip_id.clone(),
            kind: ClipKind::Text,
            hash: format!("hash-{id}"),
            preview_text: preview(&text),
            source: ClipSource {
                bundle_id: Some("com.apple.Safari".into()),
                app_name: Some("Safari".into()),
            },
            meta: serde_json::json!({}),
            flavors: vec![NewFlavor {
                uti: UTI_TEXT.into(),
                bytes: FlavorBytes::Inline(text.into_bytes()),
            }],
            copied_at: format!("2026-09-17T10:00:{:02}Z", index + 1),
        };
        insert(&store, &clip).expect("insert");
        ids.insert(id, clip_id);
    }

    assert_eq!(
        ids.len(),
        wanted.len(),
        "store_holding was asked for an input that is not one of the ten"
    );
    (store, ids)
}

/// Clip ids a query returns, in the order the surface would draw them.
fn found(store: &Store, mode: SearchMode, query: &str) -> Vec<String> {
    search(store, mode, query, SortBy::FirstCopiedAt, 50)
        .expect("search")
        .into_iter()
        .map(|clip| clip.id)
        .collect()
}

/// How many rows the **trigram index alone** holds for `query`, asked of the index
/// directly.
///
/// This is how `DIBS-082` criterion 1 states the same fact — "the trigram index
/// contributed 0 of them, because 2 < `TRIGRAM_MIN_CHARS`" — and it has to be asked
/// of `clip_search` rather than inferred from `search`'s answer, because `search`
/// merges the index with a scan and the merged count cannot tell you which half
/// found a row.
///
/// The phrase is built the way `fts_phrase` builds it
/// (`src-tauri/src/store/search.rs:677-679`): quoted, with inner quotes doubled, so
/// every character the user typed is data rather than FTS5 syntax.
fn index_rows(store: &Store, query: &str) -> i64 {
    let conn = store.conn();
    let phrase = format!("\"{}\"", query.replace('"', "\"\""));
    conn.query_row(
        "SELECT COUNT(*) FROM clip_search WHERE clip_search MATCH ?1",
        [phrase],
        |row| row.get(0),
    )
    .expect("the index query itself must run; a failure here is not an absence")
}

// ── criterion 1: the snapshot ────────────────────────────────────────────────

fn snapshot_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("snapshots")
        .join("search-normalisation.txt")
}

/// A line that carries a measurement, as opposed to a comment or a blank.
fn is_data_line(line: &str) -> bool {
    !line.is_empty() && !line.starts_with('#')
}

fn render_snapshot() -> String {
    let (store, ids) = store_holding(&[
        ID_NFC,
        ID_NFD,
        ID_UPPER,
        ID_FULLWIDTH,
        ID_ASCII,
        ID_HANGUL_SYL,
        ID_HANGUL_JAMO,
        ID_HAN,
        ID_QUOTED,
        ID_LONG,
    ]);

    // input-id by clip id, so a result set can be reported in the vocabulary the
    // ten inputs are named in rather than as uuids nobody can read.
    let named: BTreeMap<&str, &str> = ids
        .iter()
        .map(|(id, clip)| (clip.as_str(), *id))
        .collect();

    let mut data = String::new();
    let mut found_by: Vec<(&str, Vec<&str>)> = Vec::new();
    let mut cross: Vec<(&str, &str, Vec<&str>)> = Vec::new();

    for (id, _) in inputs() {
        let query = designated_query(id);
        let own = &ids[id];
        let mut by = Vec::new();
        for (name, mode) in modes() {
            let rows = found(&store, mode, query);
            if rows.iter().any(|row| row == own) {
                by.push(name);
            }
            data.push_str(&format!("{id}\t{query}\t{name}\t{}\n", rows.len()));
            cross.push((id, name, rows.iter().map(|row| named[row.as_str()]).collect()));
        }
        found_by.push((id, by));
    }

    let mut out = String::new();
    out.push_str(concat!(
        "# What this build's search does to ten hostile inputs, in four modes.\n",
        "#\n",
        "# Generated by `cargo test --test search_normalisation`, which also compares this\n",
        "# file byte for byte and fails on a one-byte difference. Never edit by hand:\n",
        "#\n",
        "#   DIBS_SNAPSHOT=search-normalisation cargo test -j 2 --test search_normalisation\n",
        "#\n",
        "# Columns, tab separated: <input-id> <query> <mode> <row-count>.\n",
        "#\n",
        "# `row-count` is the number of rows a store holding ALL TEN inputs returned for that\n",
        "# (query, mode). It is not \"did this input match\" — a query derived from one hostile\n",
        "# input often reaches another, and that collision is the finding. Which modes returned\n",
        "# the input's own row is recorded at the foot of this file.\n",
        "#\n",
        "# Nothing here normalises. The scan folds case and nothing else (search.rs:607, :615,\n",
        "# :624, :642, :658) and the index is `fts5(body, tokenize = 'trigram')` with no\n",
        "# `remove_diacritics` (migrations.rs:258-261, re-created at :363-366). So a count that\n",
        "# reaches one spelling of a word and not the other is this build's behaviour, not a\n",
        "# defect in the fixture.\n",
        "#\n",
    ));
    out.push_str(&data);

    out.push_str("#\n# Which modes returned the input's own row:\n#\n");
    for (id, by) in found_by {
        let modes = if by.is_empty() {
            "none".to_owned()
        } else {
            by.join(" ")
        };
        out.push_str(&format!("#   {id}: {modes}\n"));
    }

    // The cross-reach, which is what the row-count column is counting and the part a
    // matching contract has to be written from: a query derived from one input
    // reaching a *different* input is the fold this build applies, stated as the two
    // spellings it joins rather than as a number.
    out.push_str("#\n# Which inputs each (designated query, mode) reached:\n#\n");
    for (id, mode, reached) in cross {
        let rows = if reached.is_empty() {
            "none".to_owned()
        } else {
            reached.join(" ")
        };
        out.push_str(&format!("#   {id} / {mode} -> {rows}\n"));
    }
    out
}

#[test]
fn ten_hostile_inputs_are_measured_in_four_modes() {
    let rendered = render_snapshot();

    let data: Vec<&str> = rendered.lines().filter(|line| is_data_line(line)).collect();
    assert_eq!(
        data.len(),
        40,
        "ten inputs by four modes is forty data lines, and this rendered {}",
        data.len()
    );
    for line in &data {
        let fields: Vec<&str> = line.split('\t').collect();
        assert_eq!(
            fields.len(),
            4,
            "a data line is <input-id>\\t<query>\\t<mode>\\t<row-count>, and this is {line:?}"
        );
        fields[3]
            .parse::<usize>()
            .unwrap_or_else(|_| panic!("the row-count column of {line:?} is not an integer"));
    }

    let path = snapshot_path();
    if std::env::var("DIBS_SNAPSHOT").as_deref() == Ok("search-normalisation") {
        fs::create_dir_all(path.parent().expect("snapshots directory")).expect("mkdir");
        fs::write(&path, &rendered).expect("write the snapshot");
        panic!(
            "wrote {} — re-run without DIBS_SNAPSHOT to assert against it",
            path.display()
        );
    }

    let committed = fs::read_to_string(&path).unwrap_or_else(|err| {
        panic!(
            "{} is missing or unreadable ({err}). Generate it with \
             DIBS_SNAPSHOT=search-normalisation cargo test -j 2 --test search_normalisation",
            path.display()
        )
    });

    // Byte for byte. A `lines()` comparison would pass on a file whose trailing
    // newline had been eaten by an editor, and the criterion is one byte.
    assert_eq!(
        committed.as_bytes(),
        rendered.as_bytes(),
        "{} no longer matches what this build measures. Diff it, decide whether the change is \
         intended, and regenerate with DIBS_SNAPSHOT=search-normalisation",
        path.display()
    );
}

#[test]
fn the_mode_column_names_only_modes_this_build_parses() {
    // The snapshot's `mode` column is worthless if it can name a mode the store
    // cannot run. `MODES` is private, so this asserts the property rather than the
    // table: every name in the column parses, and a name that is not in the table
    // does not.
    for name in MODE_NAMES {
        assert!(
            SearchMode::parse(name).is_ok(),
            "the snapshot names a mode this build cannot parse: {name}"
        );
    }
    let refused = SearchMode::parse("normalised").expect_err("a fifth mode must not parse");
    for name in MODE_NAMES {
        assert!(
            refused.contains(name),
            "the refusal must name every mode that works, and it omits {name}: {refused}"
        );
    }
}

// ── criterion 2: exact reaches BOTH spellings of café, one way ───────────────
//
// ✱ RE-RECORDED 2026-10-05, and the direction of the change is the point. This read
// "exact reaches one spelling of café, never both" and asserted that `cafe` reached
// only the decomposed row, "whose bytes literally contain it". That was a true
// measurement of a build with no fold, and `D14`'s P1 is the decision that it was the
// wrong behaviour: *type it without accents to find both spellings; type the accent to
// find exactly that.* `T-05.3` implemented P1, so the first half of this test inverted
// and the second half is unchanged — which is exactly the asymmetry P1 asks for, and
// the reason the recall half is tested here and the precision half beside it.
//
// This file's header says it is a snapshot and not a set of expectations, and that
// "the first change to the fold shows up here as a diff rather than as a user report".
// It did. The old assertion is quoted rather than deleted so that a reader can see
// which way the behaviour moved.

#[test]
fn an_unaccented_query_reaches_both_spellings_and_an_accented_one_reaches_its_own() {
    let (store, ids) = store_holding(&[ID_NFC, ID_NFD]);

    let mut both = found(&store, SearchMode::Exact, "cafe");
    both.sort();
    let mut want = vec![ids[ID_NFC].clone(), ids[ID_NFD].clone()];
    want.sort();
    assert_eq!(
        both, want,
        "`cafe` must reach BOTH spellings — `D14` P1's recall half, implemented by \
         T-05.3. Before the fold it reached only the decomposed row, whose bytes \
         literally contain it."
    );

    // And the accented query reaches both as well, which took measuring twice to
    // believe. **`compose` makes an NFD row and an NFC row ONE STRING in the index**,
    // so there is nothing for the narrowing to exclude: both rows' indexed text is
    // `caf` + U+00E9 whatever the source application produced. The old test asserted
    // `café` reached "the precomposed spelling and nothing else" — true of raw bytes,
    // and the index no longer holds raw bytes.
    //
    // **`D14` P1's precision half is intact and is no longer demonstrable from these
    // two fixtures.** "Type the accent to find exactly that" distinguishes an accented
    // row from an UNACCENTED one, and neither of these two is unaccented — they are
    // two encodings of the same accented word, which a user cannot tell apart and
    // should not have to. The narrowing is asserted against a genuinely unaccented row
    // by `store::search::tests::an_accented_query_still_narrows_after_the_fold`, which
    // holds `café` and `cafe` and shows the accented query reaching one of them.
    //
    // The ten fixtures have no plain-ASCII `cafe` row, so this file cannot show it.
    // Recorded rather than patched with an eleventh input: changing an input changes
    // what the whole snapshot means, which this file's header says in its own words.
    let mut accented = found(&store, SearchMode::Exact, "caf\u{e9}");
    accented.sort();
    assert_eq!(
        accented, want,
        "`café` (U+00E9) reaches both, because compose made the two encodings one \
         string — not a failure of P1's precision half but the absence of an \
         unaccented row to exclude"
    );
}

// ── criterion 3: the scanning modes and the fold ─────────────────────────────
//
// ✱ RE-RECORDED 2026-10-05. This asserted that `cafe` reached ONLY the decomposed
// spelling in all three scanning modes, on the true reasoning that `c a f e` is a
// subsequence of `cafe` + U+0301 and is not one of `caf` + U+00E9, because U+00E9
// lowercases to itself and never to `e`. The reasoning still holds about the raw
// bytes; what changed is which bytes the scan reads. The index now stores
// `normalize::for_index(body)`, which composes, so the decomposed row's indexed text
// IS `caf` + U+00E9 — and `regex`, which folds nothing, is the mode that tells the two
// haystacks apart.

#[test]
fn the_scanning_modes_split_on_whether_they_fold() {
    let (store, ids) = store_holding(&[ID_NFC, ID_NFD]);
    let mut want_both = vec![ids[ID_NFC].clone(), ids[ID_NFD].clone()];
    want_both.sort();

    // The subsequence modes fold, so `cafe` reaches both spellings. `D14` P1 again.
    for mode in [SearchMode::Fuzzy, SearchMode::Mixed] {
        let mut got = found(&store, mode, "cafe");
        got.sort();
        assert_eq!(
            got, want_both,
            "{mode:?} must reach both spellings once the fold composes the index"
        );
    }

    // `regex` folds nothing — that is its whole contract, and it is why the scan keeps
    // the raw preview beside the folded body. `cafe` is a literal that appears in the
    // decomposed row's raw bytes and not in the precomposed row's, so regex reaches
    // exactly one. **This is the assertion that would have caught the regression where
    // regex reached ZERO rows**, which the snapshot measured before the raw haystack
    // was restored.
    assert_eq!(
        found(&store, SearchMode::Regex, "cafe"),
        vec![ids[ID_NFD].clone()],
        "regex must reach exactly the decomposed spelling: it folds nothing, so it \
         matches the literal bytes the user copied"
    );
}

// ── criterion 4: full width and ASCII are ONE string to the index ────────────
//
// ✱ RE-RECORDED 2026-10-05, and this one was a measurement promoted into a
// requirement. It read "full width and ASCII are two strings" and asserted that
// neither spelling's query ever reached the other's clip, in any mode. That is what a
// build with no fold does, and `DIBS-M54`'s width fold is the decision that it was
// wrong: a Japanese user who typed a clip full-width and searches for it half-width is
// looking for their own clip. The three folding modes now reach both; `regex`, which
// folds nothing, still reaches exactly the spelling it was given.
//
// **Both halves of this test failed for DIFFERENT reasons and only one of them was
// intended.** The ASCII query reaching both is the fold working. The full-width query
// reaching NOTHING was a regression: the query was handed to the index raw while the
// body had been folded, so `ｍａｒｍａｌａｄｅ` found zero rows where the pre-fold build
// found one. The second assertion below is what pins that repair.

#[test]
fn the_folding_modes_join_full_width_to_ascii_and_regex_does_not() {
    let (store, ids) = store_holding(&[ID_FULLWIDTH, ID_ASCII]);
    let mut want_both = vec![ids[ID_ASCII].clone(), ids[ID_FULLWIDTH].clone()];
    want_both.sort();

    for mode in [SearchMode::Exact, SearchMode::Fuzzy, SearchMode::Mixed] {
        let mut from_ascii = found(&store, mode, "marmalade");
        from_ascii.sort();
        assert_eq!(
            from_ascii, want_both,
            "{mode:?}: an ASCII query must reach the full-width clip too — the write \
             side of the width fold"
        );

        let mut from_wide = found(&store, mode, designated_query(ID_FULLWIDTH));
        from_wide.sort();
        assert_eq!(
            from_wide, want_both,
            "{mode:?}: a full-width query must reach BOTH — the query side of the same \
             fold, which is the half that was missing and returned zero rows"
        );
    }

    // **regex reaches both too, and the reason is a trade this test is the record of.**
    //
    // `regex`'s needle folds nothing — that is its contract. Its HAYSTACK is the folded
    // index body OR the raw preview, a union, and the union is why it reaches both: the
    // full-width clip's folded body contains the literal `marmalade`.
    //
    // The alternative was the raw preview alone, which keeps regex literal in both
    // directions and costs it every clip longer than the 4 KiB preview cap — reach it
    // HAD before the fold, when the index stored raw text. So the choice was: regex
    // matches a fold-equivalent of the clip, or regex stops seeing most of a long one.
    // The union never returns fewer rows than the pre-fold build and never returns
    // zero; the alternative silently halves what a power user's pattern can reach.
    //
    // The residual, named: a pattern whose literal the fold rewrites still meets only
    // folded text beyond 4 KiB. Closing that needs a raw full-text column, which is a
    // migration nothing has scheduled.
    // And the union is ONE-WAY, which is the measured shape and mirrors `D14` P1's
    // one-wayness for accents: a pattern reaches a clip whose FOLDED form contains it,
    // so the ASCII pattern reaches the full-width clip and the full-width pattern does
    // not reach the ASCII one.
    let mut from_ascii_rx = found(&store, SearchMode::Regex, "marmalade");
    from_ascii_rx.sort();
    assert_eq!(
        from_ascii_rx, want_both,
        "regex `marmalade`: reaches the full-width clip too, through its folded body"
    );

    assert_eq!(
        found(&store, SearchMode::Regex, designated_query(ID_FULLWIDTH)),
        vec![ids[ID_FULLWIDTH].clone()],
        "regex, full-width pattern: reaches its OWN clip through the raw preview, and \
         not the ASCII one, whose folded body holds no full-width characters. \
         Crucially not ZERO rows, which is what it returned while the folded body was \
         the only haystack the scan read."
    );
}

// ── criteria 5 and 6: where a CJK query is answered from ─────────────────────

#[test]
fn a_two_character_hangul_query_is_answered_by_the_scan_and_not_by_the_index() {
    let (store, ids) = store_holding(&[ID_HANGUL_SYL, ID_HANGUL_JAMO]);

    // The absence first, then the positive control, because a zero from a broken
    // probe looks exactly like a zero from a working one. Both are the same
    // statement against the same table in the same store: only the character count
    // of the phrase differs.
    assert_eq!(
        index_rows(&store, designated_query(ID_HANGUL_SYL)),
        0,
        "a 2-character phrase must produce no trigram and therefore no index row"
    );
    assert_eq!(
        index_rows(&store, "\u{d14c}\u{c2a4}\u{d2b8}"),
        1,
        "the control: a 3-character phrase over the same table must find its row, or the \
         zero above is about the probe rather than about the query length"
    );

    // And the clip is still found, because `search` routes a query shorter than
    // TRIGRAM_MIN_CHARS to the bounded scan (`search.rs:355`, `:374`).
    assert_eq!(
        found(&store, SearchMode::Exact, designated_query(ID_HANGUL_SYL)),
        vec![ids[ID_HANGUL_SYL].clone()],
        "the precomposed query must reach the precomposed clip and not the jamo one"
    );
    assert_eq!(
        found(&store, SearchMode::Exact, designated_query(ID_HANGUL_JAMO)),
        vec![ids[ID_HANGUL_JAMO].clone()],
        "the jamo query must reach the jamo clip and not the precomposed one"
    );
}

#[test]
fn a_three_character_hangul_query_is_answered_by_the_index() {
    let (store, ids) = store_holding(&[ID_HANGUL_SYL]);
    let three = "\u{d14c}\u{c2a4}\u{d2b8}";
    assert_eq!(three.chars().count(), 3, "the fixture query is not 3 chars");

    assert_eq!(
        index_rows(&store, three),
        1,
        "3 characters is one trigram, so the index must hold the row"
    );
    assert_eq!(
        found(&store, SearchMode::Exact, three),
        vec![ids[ID_HANGUL_SYL].clone()]
    );
}

#[test]
fn a_two_character_han_query_is_also_below_the_trigram_floor() {
    // The same measurement for the language the floor was found in. `微信` is an
    // ordinary query, not an edge case, and it is unanswerable by the index.
    let (store, ids) = store_holding(&[ID_HAN]);

    assert_eq!(index_rows(&store, designated_query(ID_HAN)), 0);
    assert_eq!(
        index_rows(&store, "\u{5fae}\u{4fe1} "),
        1,
        "the control: the same word plus the following space is 3 characters and is indexed"
    );
    assert_eq!(
        found(&store, SearchMode::Exact, designated_query(ID_HAN)),
        vec![ids[ID_HAN].clone()],
        "the scan must still answer it"
    );
}

// ── criterion 7: the index cap, 23x past it ──────────────────────────────────

#[test]
fn a_needle_inside_the_index_cap_is_reachable_and_one_past_it_is_not() {
    let (store, ids) = store_holding(&[ID_LONG]);
    let long = &ids[ID_LONG];

    for (name, mode) in modes() {
        assert_eq!(
            found(&store, mode, NEEDLE_INSIDE),
            vec![long.clone()],
            "{name}: the needle 72 bytes short of SEARCH_TEXT_MAX_BYTES must be reachable"
        );
        assert!(
            found(&store, mode, NEEDLE_PAST).is_empty(),
            "{name}: a needle at byte {PAST_AT} is past SEARCH_TEXT_MAX_BYTES \
             ({SEARCH_TEXT_MAX_BYTES}) and must be unreachable"
        );
    }

    // The empty query lists everything, so the clip whose middle is unsearchable is
    // still a clip the user can see and paste.
    assert!(
        found(&store, SearchMode::Exact, "").contains(long),
        "an empty query must list LONG among its rows"
    );
}

// ── criterion 8: a quoted phrase is data, not FTS5 syntax ────────────────────

#[test]
fn a_query_wrapped_in_double_quotes_is_searched_for_literally() {
    let (store, ids) = store_holding(&[ID_QUOTED]);
    let quoted = vec![ids[ID_QUOTED].clone()];

    // `fts_phrase` doubles the inner quote (`search.rs:677-679`), so `"hello"`
    // reaches the index as the seven-character string rather than as a syntax error.
    assert_eq!(found(&store, SearchMode::Exact, "\"hello\""), quoted);
    assert_eq!(found(&store, SearchMode::Regex, "\"hello\""), quoted);

    // The control that makes the two above about the quotes: the same word without
    // them also matches, so a zero from the quoted query would have been about the
    // quoting and not about the word.
    assert_eq!(found(&store, SearchMode::Exact, "hello"), quoted);
}
