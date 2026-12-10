//! The synthetic text corpus, shared by `depth_probe` (the store measured alone) and `seed_history`
//! (the 100,000-clip history the whole-app numbers are measured on, `docs/numbers.md`), so the two
//! describe histories of one shape. Included by `#[path = "support/mix.rs"] mod mix;`; a file in a
//! folder of `examples/` with no `main.rs` is not an example of its own.

/// Deterministic, dependency-free PRNG (splitmix64). Deterministic because a
/// measurement nobody can reproduce is an anecdote, and dependency-free because
/// adding `rand` to a serialised `Cargo.toml` is a handback this does not need.
pub fn mix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = x;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// Draw a plain-text length from the shape of `src/fixtures/clips.json`.
///
/// Measured over its 999 records: min 7, median 40, p90 89, p99 155, and a
/// single outlier at 8,192, with every record under `INLINE_BLOB_MAX_BYTES` so
/// nothing in the fixture spills to disk. The buckets below reproduce those
/// percentiles, interpolating the nine records between p99 and that one outlier
/// rather than pretending the tail is flat. All 999 fixture clips together hold about 56 KB of text, which
/// is why the fixture itself cannot be the corpus: 100,000 copies of it is 5.7
/// MB and proves nothing about depth. Only its *shape* is borrowed.
pub fn text_len(r: u64) -> usize {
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

pub const WORDS: &[&str] = &[
    "the", "and", "clip", "paste", "token", "search", "window", "panel", "store", "index",
    "flavour", "pasteboard", "screenshot", "archive", "history", "trigram", "sqlite", "jackdaw",
    "https://example.com/path", "fn main() {", "SELECT * FROM clips", "#1f2937",
    "user@example.com", "2026-10-07", "0f1e2d3c4b5a69788796a5b4c3d2e1f0",
];

/// `len` bytes of words drawn by `seed`, starting with `prefix` when there is one — `depth_probe`'s
/// canary — in which case the text is at least the prefix and a space long: truncating to `len`
/// would cut the phrase in half, and a search for it would find nothing.
pub fn synth_text(seed: u64, len: usize, prefix: Option<&str>) -> String {
    let floor = prefix.map_or(0, |p| p.len() + 1);
    let target = len.max(floor);
    let mut out = String::with_capacity(target + 32);
    if let Some(prefix) = prefix {
        out.push_str(prefix);
        out.push(' ');
    }
    let mut r = mix64(seed);
    while out.len() < target {
        r = mix64(r);
        out.push_str(WORDS[(r % WORDS.len() as u64) as usize]);
        out.push(' ');
    }
    // Every entry of WORDS is ASCII, and so is each caller's prefix, so a byte truncation is a
    // char boundary. Asserted rather than assumed, because a non-ASCII word added
    // to WORDS later would turn this into a panic in the middle of a long run.
    debug_assert!(out.is_char_boundary(target));
    out.truncate(target);
    out
}
