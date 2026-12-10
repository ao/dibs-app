//! `cost_calibration` — how closely the byte budget's additive cost (`store::cost`) tracks what
//! the clipboard history really occupies.
//!
//! The budget is a sum of per-clip costs so that every computation on it is exact arithmetic;
//! the price is that a clip's database pages are estimated rather than counted. This measures
//! the estimate against the truth: SQLite's own page count for the history's b-trees (`dbstat`,
//! the clipboard tables and their indexes — not notes, not chats) plus the bytes of the files
//! under `blobs/`.
//!
//! ```text
//! cargo run -j 2 --example cost_calibration -- [--sizes 1000,10000,100000] [--shapes]
//! ```
//!
//! Three tables:
//!
//! 1. **Per shape** (`--shapes`): one kind of clip at one length, a few hundred of them over a
//!    small history — what each costs against what each occupies, so the spread the one
//!    `INDEX_BYTES_PER_BYTE` stands for is visible.
//! 2. **Per mix**, at each size (`--mixes realistic,text,random,prose`): a history filled from
//!    empty, then the same history churned — twice as many clips again copied in at a byte budget
//!    equal to its cost, measured every half, so eviction removes the oldest after every copy and
//!    the pages it leaves behind, and the search index's merge cycle, are in the measure.
//! 3. **The backfill**: migration 9's `UPDATE clips SET cost = …` over the largest history.
//!
//! `--residue` instead churns one text history three times over and prints each b-tree, then
//! what an FTS5 `optimize` gives back — where the gap between the costs and the pages lives
//! (the index's unmerged segments; `--automerge N` and `--merge-after N` try FTS5's knobs).
//!
//! Every store is created under `std::env::temp_dir()` (run it with `TMPDIR` pointed at
//! scratch), and the path is refused if it is anywhere near the live store.

use dibs_lib::contracts::{ClipKind, ClipSource, INLINE_BLOB_MAX_BYTES, PREVIEW_TEXT_MAX_BYTES};
use dibs_lib::store::clips::{self, EvictionPolicy, FlavorBytes, NewClip, NewFlavor};
use dibs_lib::store::Store;
use std::path::{Path, PathBuf};
use std::time::Instant;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let sizes: Vec<u64> = args
        .iter()
        .position(|a| a == "--sizes")
        .and_then(|i| args.get(i + 1))
        .map(|list| list.split(',').map(|n| n.parse().expect("a size")).collect())
        .unwrap_or_else(|| vec![1_000, 10_000, 100_000]);
    let root = std::env::temp_dir().join(format!("cost-calibration-{}", std::process::id()));
    refuse_live_store(&root);
    std::fs::create_dir_all(&root).unwrap();

    if args.iter().any(|a| a == "--shapes") {
        shapes(&root);
    }
    if args.iter().any(|a| a == "--residue") {
        residue(&root, sizes[0]);
        let _ = std::fs::remove_dir_all(&root);
        return;
    }
    println!("\n## mixes: Σcost against pages in use (history b-trees) + file bytes");
    println!("mix,n,phase,clips,files_mib,db_actual_mib,db_cost_mib,db_err_pct,total_actual_mib,total_cost_mib,total_err_pct,file_alloc_mib");
    let mixes: Vec<Mix> = args
        .iter()
        .position(|a| a == "--mixes")
        .and_then(|i| args.get(i + 1))
        .map(|list| {
            list.split(',')
                .map(|m| match m {
                    "realistic" => Mix::Realistic,
                    "text" => Mix::TextOnly,
                    "random" => Mix::Random,
                    "prose" => Mix::LongProse,
                    other => panic!("no mix {other:?}"),
                })
                .collect()
        })
        .unwrap_or_else(|| vec![Mix::Realistic, Mix::TextOnly, Mix::Random, Mix::LongProse]);
    for &n in &sizes {
        for &mix in &mixes {
            run_mix(&root, mix, n);
        }
    }
    backfill(&root, *sizes.iter().max().unwrap());
    let _ = std::fs::remove_dir_all(&root);
}

// ── what the history occupies ────────────────────────────────────────────────

/// Pages of the clipboard history's own b-trees, from `dbstat`.
fn db_pages(store: &Store) -> u64 {
    let conn = store.conn();
    conn.query_row(
        "SELECT COALESCE(SUM(d.pgsize), 0) FROM sqlite_schema s
           JOIN dbstat d ON d.name = s.name AND d.aggregate = TRUE
          WHERE s.rootpage > 0 AND s.tbl_name LIKE 'clip%'",
        [],
        |r| r.get::<_, i64>(0),
    )
    .unwrap() as u64
}

/// (bytes, bytes allocated) of every file under `dir`.
fn files(dir: &Path) -> (u64, u64) {
    use std::os::unix::fs::MetadataExt;
    let (mut bytes, mut alloc) = (0, 0);
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&d) else { continue };
        for e in entries.flatten() {
            let Ok(m) = e.metadata() else { continue };
            if m.is_dir() {
                stack.push(e.path());
            } else {
                bytes += m.len();
                alloc += m.blocks() * 512;
            }
        }
    }
    (bytes, alloc)
}

/// Σ cost, and Σ of the file bytes inside it, over every live clip.
fn costs(store: &Store) -> (u64, u64) {
    let conn = store.conn();
    let total: i64 = conn
        .query_row("SELECT COALESCE(SUM(cost), 0) FROM clips WHERE deleted_at IS NULL", [], |r| r.get(0))
        .unwrap();
    let files: i64 = conn
        .query_row(
            "SELECT COALESCE(SUM(byte_size), 0) FROM clip_flavors WHERE file_path IS NOT NULL",
            [],
            |r| r.get(0),
        )
        .unwrap();
    (total as u64, files as u64)
}

fn mib(n: u64) -> f64 {
    n as f64 / 1_048_576.0
}

fn pct(estimate: u64, actual: u64) -> f64 {
    (estimate as f64 - actual as f64) / actual.max(1) as f64 * 100.0
}

// ── table 1: per shape ───────────────────────────────────────────────────────

fn shapes(root: &Path) {
    println!("## per shape: one clip, over a 200-clip history");
    println!("shape,len,actual_per_clip,cost_per_clip,err_pct");
    let lens: &[usize] = &[8, 40, 100, 400, 1_000, 4_096, 16_384, 65_535, 131_072, 1 << 20];
    for shape in [Shape::Prose, Shape::Code, Shape::Url, Shape::Hex, Shape::Cjk, Shape::Base64, Shape::Ascii] {
        for &len in lens {
            let m = (4_000_000 / (len * 10).max(1)).clamp(20, 2_000);
            let dir = root.join(format!("shape-{shape:?}-{len}"));
            std::fs::create_dir_all(&dir).unwrap();
            let store = Store::open(&dir.join("dibs.db")).unwrap();
            let mut seed = 1;
            for i in 0..200 {
                let body = text(Shape::Prose, 60, &mut seed);
                clips::insert(&store, &text_clip(&dir, i, &body, i)).unwrap();
            }
            let (c0, _) = costs(&store);
            let a0 = db_pages(&store) + files(&dir.join("blobs")).0;
            for i in 0..m as u64 {
                let body = text(shape, len, &mut seed);
                clips::insert(&store, &text_clip(&dir, 10_000 + i, &body, 10_000 + i)).unwrap();
            }
            let (c1, _) = costs(&store);
            let a1 = db_pages(&store) + files(&dir.join("blobs")).0;
            let actual = (a1 - a0) / m as u64;
            let cost = (c1 - c0) / m as u64;
            println!("{shape:?},{len},{actual},{cost},{:.1}", pct(cost, actual));
            drop(store);
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
}

// ── table 2: per mix ─────────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq)]
enum Mix {
    /// Clipboard-shaped: mostly short text of every kind, a long text one clip in a hundred, a
    /// screenshot one in fifty, a pin one in a hundred.
    Realistic,
    /// The same text, no images: the database alone.
    TextOnly,
    /// Random printable ASCII of every length — the shape the index costs most for.
    Random,
    /// Documents: prose of 4 KB to 1 MB.
    LongProse,
}

fn run_mix(root: &Path, mix: Mix, n: u64) {
    let dir = root.join(format!("mix-{mix:?}-{n}"));
    std::fs::create_dir_all(&dir).unwrap();
    let store = Store::open(&dir.join("dibs.db")).unwrap();
    let empty = db_pages(&store);
    let mut seed = n ^ 0x5eed;
    let started = Instant::now();
    for i in 0..n {
        let clip = mixed_clip(&dir, mix, i, &mut seed);
        clips::insert(&store, &clip).unwrap();
        if i % 100 == 7 && mix != Mix::Random {
            clips::set_pinned(&store, &clip.id, true).unwrap();
        }
    }
    let fill = started.elapsed();
    report(&store, &dir, mix, n, "filled", empty);

    // Churn: the budget is what the history costs now, and twice as many again are copied in,
    // each followed by the eviction a capture runs, to rest — measured every half.
    let (budget, _) = costs(&store);
    let policy = EvictionPolicy {
        max_total_bytes: budget,
        ..EvictionPolicy::UNLIMITED
    };
    let mut i = n;
    for step in 1..=4 {
        for _ in 0..n / 2 {
            let clip = mixed_clip(&dir, mix, i, &mut seed);
            let id = clip.id.clone();
            clips::insert(&store, &clip).unwrap();
            while clips::evict_sparing(&store, &policy, &id).unwrap().backlog {}
            i += 1;
        }
        report(&store, &dir, mix, n, &format!("churn {:.1}n", step as f64 / 2.0), empty);
    }
    eprintln!("… {mix:?} {n}: filled in {:.1} s", fill.as_secs_f64());
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

fn report(store: &Store, dir: &Path, mix: Mix, n: u64, phase: &str, empty: u64) {
    let db = db_pages(store);
    let (file_bytes, alloc) = files(&dir.join("blobs"));
    let (cost, cost_files) = costs(store);
    let db_cost = cost - cost_files;
    let clips = clips::count(store).unwrap();
    println!(
        "{mix:?},{n},{phase},{clips},{:.1},{:.2},{:.2},{:.1},{:.2},{:.2},{:.1},{:.1}",
        mib(file_bytes),
        mib(db - empty),
        mib(db_cost),
        pct(db_cost, db - empty),
        mib(db + file_bytes),
        mib(cost),
        pct(cost, db + file_bytes),
        mib(alloc),
    );
}

fn mixed_clip(dir: &Path, mix: Mix, i: u64, seed: &mut u64) -> NewClip {
    let r = next(seed);
    match mix {
        Mix::Random => {
            let len = [40, 400, 4_000, 40_000, 131_072][(r % 5) as usize];
            text_clip(dir, i, &text(Shape::Ascii, len, seed), i)
        }
        Mix::LongProse => {
            let len = [4_096, 16_384, 65_535, 200_000, 1 << 20][(r % 5) as usize];
            text_clip(dir, i, &text(Shape::Prose, len, seed), i)
        }
        Mix::Realistic | Mix::TextOnly => {
            if mix == Mix::Realistic && i % 50 == 3 {
                return image_clip(dir, i, seed);
            }
            let shape = [
                Shape::Prose, Shape::Prose, Shape::Prose, Shape::Prose, Shape::Code, Shape::Code,
                Shape::Url, Shape::Url, Shape::Url, Shape::Hex, Shape::Base64, Shape::Ascii, Shape::Cjk,
            ][(r % 13) as usize];
            let len = if i % 100 == 11 {
                [4_096, 16_384, 65_535, 200_000][((r >> 8) % 4) as usize]
            } else {
                text_len(r >> 16)
            };
            text_clip(dir, i, &text(shape, len, seed), i)
        }
    }
}

/// The shape of `src/fixtures/clips.json`, as `depth_probe` draws it: median 40, p99 155.
fn text_len(r: u64) -> usize {
    let pick = r % 1_000;
    let spread = ((r >> 10) % 1_000) as usize;
    match pick {
        0..=499 => 7 + spread % 34,
        500..=899 => 41 + spread % 49,
        900..=989 => 90 + spread % 66,
        990..=998 => 156 + spread * 4,
        _ => 8_192,
    }
}

// ── where churn leaves pages ─────────────────────────────────────────────────

/// Pages per history b-tree.
fn trees(store: &Store) -> Vec<(String, u64)> {
    let conn = store.conn();
    let mut stmt = conn
        .prepare(
            "SELECT s.name, d.pgsize FROM sqlite_schema s
               JOIN dbstat d ON d.name = s.name AND d.aggregate = TRUE
              WHERE s.rootpage > 0 AND s.tbl_name LIKE 'clip%' ORDER BY s.name",
        )
        .unwrap();
    let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? as u64))).unwrap();
    rows.map(|r| r.unwrap()).collect()
}

/// A text history of `n` at its budget, churned 3n, its b-trees after each n/2 — and then what
/// an FTS5 `optimize` gives back.
fn residue(root: &Path, n: u64) {
    let dir = root.join("residue");
    std::fs::create_dir_all(&dir).unwrap();
    let store = Store::open(&dir.join("dibs.db")).unwrap();
    let flag = |name: &str| -> Option<i64> {
        let args: Vec<String> = std::env::args().collect();
        args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).map(|v| v.parse().unwrap())
    };
    if let Some(n) = flag("--automerge") {
        store.conn().execute(&format!("INSERT INTO clip_search(clip_search, rank) VALUES('automerge', {n})"), []).unwrap();
    }
    if let Some(n) = flag("--crisismerge") {
        store.conn().execute(&format!("INSERT INTO clip_search(clip_search, rank) VALUES('crisismerge', {n})"), []).unwrap();
    }
    let merge_after = flag("--merge-after");
    {
        let conn = store.conn();
        let mut stmt = conn.prepare("SELECT k, v FROM clip_search_config").unwrap();
        let rows: Vec<String> = stmt
            .query_map([], |r| Ok(format!("{}={:?}", r.get::<_, String>(0)?, r.get::<_, rusqlite::types::Value>(1)?)))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        println!("config: {rows:?} merge_after={merge_after:?}");
    }
    let mut seed = 99;
    for i in 0..n {
        clips::insert(&store, &mixed_clip(&dir, Mix::TextOnly, i, &mut seed)).unwrap();
    }
    let (budget, _) = costs(&store);
    let policy = EvictionPolicy { max_total_bytes: budget, ..EvictionPolicy::UNLIMITED };
    let show = |label: &str, store: &Store| {
        let (cost, files) = costs(store);
        let t = trees(store);
        let db: u64 = t.iter().map(|(_, n)| n).sum();
        let line: Vec<String> = t.iter().map(|(name, b)| format!("{name}={:.2}", mib(*b))).collect();
        println!("{label}: clips {} db {:.2} MiB, Σcost−files {:.2} MiB ({:+.1}%) | {}", clips::count(store).unwrap(), mib(db), mib(cost - files), pct(cost - files, db), line.join(" "));
    };
    show("filled", &store);
    let started = Instant::now();
    let mut i = n;
    for step in 1..=6 {
        for _ in 0..n / 2 {
            let clip = mixed_clip(&dir, Mix::TextOnly, i, &mut seed);
            let id = clip.id.clone();
            clips::insert(&store, &clip).unwrap();
            while clips::evict_sparing(&store, &policy, &id).unwrap().backlog {}
            if let Some(pages) = merge_after {
                store.conn().execute(&format!("INSERT INTO clip_search(clip_search, rank) VALUES('merge', {pages})"), []).unwrap();
            }
            i += 1;
        }
        show(&format!("churn {:.1}n", step as f64 / 2.0), &store);
        if step == 4 {
            store.conn().execute("INSERT INTO clip_search(clip_search, rank) VALUES('merge', -2000)", []).unwrap();
            show("  one merge of -2000 pages", &store);
        }
    }
    println!("churned {} copies in {:.1} s", i - n, started.elapsed().as_secs_f64());
    store.conn().execute_batch("INSERT INTO clip_search(clip_search) VALUES('optimize');").unwrap();
    show("after optimize", &store);
}

// ── table 3: the backfill ────────────────────────────────────────────────────

fn backfill(root: &Path, n: u64) {
    let dir = root.join("backfill");
    std::fs::create_dir_all(&dir).unwrap();
    let store = Store::open(&dir.join("dibs.db")).unwrap();
    let mut seed = 7;
    for i in 0..n {
        let clip = mixed_clip(&dir, Mix::TextOnly, i, &mut seed);
        clips::insert(&store, &clip).unwrap();
    }
    let conn = store.conn();
    // Migration 9's backfill statement, run again over a history of `n`: the same work.
    let started = Instant::now();
    conn.execute_batch(
        "UPDATE clips SET cost = 600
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
                END) / 2;",
    )
    .unwrap();
    let took = started.elapsed();
    println!("\n## backfill\nn,ms\n{n},{:.0}", took.as_secs_f64() * 1000.0);
    drop(conn);
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

// ── clips ────────────────────────────────────────────────────────────────────

fn source() -> ClipSource {
    ClipSource { bundle_id: Some("com.apple.Safari".into()), app_name: Some("Safari".into()) }
}

fn at(i: u64) -> String {
    let s = 1_780_000_000 + i;
    let (d, rem) = (s / 86_400, s % 86_400);
    // Days since 2026-05-28 (1_780_000_000 is then); a month of 28 days is close enough for an
    // ordering that only has to be increasing.
    format!("2026-{:02}-{:02}T{:02}:{:02}:{:02}Z", 1 + (d / 28) % 12, 1 + d % 28, rem / 3_600, (rem / 60) % 60, rem % 60)
}

fn text_clip(dir: &Path, i: u64, body: &str, t: u64) -> NewClip {
    let id = clips::new_id();
    let flavor = store_flavor(dir, &id, 0, "public.utf8-plain-text", body.as_bytes());
    let lines = body.lines().count().max(1);
    NewClip {
        id,
        kind: ClipKind::Text,
        hash: format!("{:064x}", mix64(i ^ 0xABCDEF)),
        preview_text: truncate(body, PREVIEW_TEXT_MAX_BYTES),
        source: source(),
        meta: serde_json::json!({ "charCount": body.chars().count(), "lineCount": lines }),
        flavors: vec![flavor],
        copied_at: at(t),
    }
}

/// A screenshot as macOS puts it on the pasteboard: a TIFF and a PNG of it, in files, and a
/// thumbnail of 4–16 KB in the metadata.
fn image_clip(dir: &Path, i: u64, seed: &mut u64) -> NewClip {
    let id = clips::new_id();
    let png = (64 + next(seed) % 192) as usize * 1024;
    let flavors = vec![
        store_flavor(dir, &id, 0, "public.tiff", &vec![0x43u8; png * 2]),
        store_flavor(dir, &id, 1, "public.png", &vec![0x42u8; png]),
    ];
    let thumb = (4 + next(seed) % 12) as usize * 1024;
    let thumbnail = format!("data:image/jpeg;base64,{}", text(Shape::Base64, thumb, seed));
    NewClip {
        id,
        kind: ClipKind::Image,
        hash: format!("{:064x}", mix64(i ^ 0xABCDEF)),
        preview_text: "TIFF image 2880×1800".into(),
        source: source(),
        meta: serde_json::json!({"format": "public.tiff", "byteSize": png * 2, "width": 2880, "height": 1800, "thumbnail": thumbnail}),
        flavors,
        copied_at: at(i),
    }
}

/// `capture::pipeline::store_flavors`' rule: a file at `INLINE_BLOB_MAX_BYTES` and over.
fn store_flavor(dir: &Path, id: &str, index: usize, uti: &str, bytes: &[u8]) -> NewFlavor {
    if (bytes.len() as u64) < INLINE_BLOB_MAX_BYTES {
        return NewFlavor { uti: uti.into(), bytes: FlavorBytes::Inline(bytes.to_vec()) };
    }
    let blob_dir: PathBuf = clips::blob_dir_for(&dir.join("blobs"), id);
    std::fs::create_dir_all(&blob_dir).unwrap();
    let path = blob_dir.join(format!("{index}-{}.bin", uti.replace('.', "-")));
    std::fs::write(&path, bytes).unwrap();
    NewFlavor { uti: uti.into(), bytes: FlavorBytes::OnDisk { path, byte_size: bytes.len() as u64 } }
}

fn truncate(text: &str, max: usize) -> String {
    let mut end = text.len().min(max);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

fn refuse_live_store(path: &Path) {
    let text = path.to_string_lossy();
    assert!(
        !text.contains(dibs_lib::bridge_0_5_0::OLD_BUNDLE_ID) && !text.contains("Library/Application Support"),
        "refusing to measure at {text}: it is near the live store"
    );
}

// ── text ─────────────────────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug)]
enum Shape {
    Prose,
    Code,
    Url,
    Hex,
    Cjk,
    Base64,
    Ascii,
}

fn mix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = x;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

fn next(seed: &mut u64) -> u64 {
    *seed = mix64(*seed);
    *seed
}

const WORDS: &[&str] = &[
    "the", "of", "and", "to", "in", "is", "that", "for", "it", "as", "was", "with", "be", "by", "on",
    "not", "he", "this", "are", "or", "his", "from", "at", "which", "but", "have", "an", "had",
    "they", "you", "were", "their", "one", "all", "we", "can", "her", "has", "there", "been", "if",
    "more", "when", "will", "would", "who", "so", "no", "clipboard", "history", "window", "search",
    "paste", "copy", "jackdaw", "screenshot", "meeting", "tomorrow", "project", "deadline", "review",
    "please", "thanks", "report", "budget", "design", "server", "deploy", "branch", "commit",
    "release", "customer", "invoice", "address", "street", "account", "password", "network",
    "morning", "evening", "weekend", "question", "answer", "problem", "solution", "example",
];

fn text(shape: Shape, len: usize, seed: &mut u64) -> String {
    let mut out = String::with_capacity(len + 64);
    let word = |seed: &mut u64| WORDS[(next(seed) % WORDS.len() as u64) as usize];
    match shape {
        Shape::Prose => {
            while out.len() < len {
                out.push_str(word(seed));
                out.push(if next(seed) % 12 == 0 { '\n' } else { ' ' });
            }
        }
        Shape::Code => {
            while out.len() < len {
                let (id, f, a, b) = (next(seed) % 400, word(seed), next(seed) % 50, next(seed) % 1_000);
                out.push_str(&format!("    let var_{id} = {f}_call(arg_{a}, {b});\n"));
            }
        }
        Shape::Url => {
            while out.len() < len {
                let (a, b, q, n) = (word(seed), word(seed), next(seed), next(seed) % 100_000);
                out.push_str(&format!("https://example.com/{a}/{b}?id={q:x}&q={n}\n"));
            }
        }
        Shape::Hex => {
            while out.len() < len {
                out.push(b"0123456789abcdef"[(next(seed) % 16) as usize] as char);
            }
        }
        Shape::Base64 => {
            const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
            while out.len() < len {
                out.push(A[(next(seed) % 64) as usize] as char);
            }
        }
        Shape::Ascii => {
            while out.len() < len {
                out.push((0x21 + (next(seed) % 94) as u8) as char);
            }
        }
        Shape::Cjk => {
            while out.len() + 3 <= len.max(3) {
                out.push(char::from_u32(0x4E00 + (next(seed) % 2_500) as u32).unwrap());
            }
        }
    }
    let mut end = out.len().min(len.max(1));
    while !out.is_char_boundary(end) {
        end -= 1;
    }
    out.truncate(end);
    out
}
