//! The calculator: a query in, at most one answer out.
//!
//! ## The finding worth copying from the competition
//!
//! The nearest competitor's calculator is reported to be around 2,300 lines, and
//! the shape of it is the finding: most of that size is a committed corpus of
//! strings that must *not* calculate. The design follows from the corpus, not the
//! other way around, and it is this — **a calculator that hijacks a launcher query
//! is worse than no calculator**.
//!
//! The failure is asymmetric, which is the part worth being precise about. A
//! missed calculation costs one keystroke: the user types `=`, or opens
//! Spotlight. A *stolen* query costs the user the thing they were looking for —
//! they type `Screen Time`, the calculator claims a row, and the app is pushed
//! down the list or off it. Only the second one is a bug the user cannot work
//! around, because they cannot tell the calculator to stop guessing.
//!
//! So [`evaluate`] returns `Option<CalcResult>` and `None` is the *default*
//! answer. Returning `Some` for something the user meant as a search is the only
//! failure mode this module treats as serious; returning `None` for a real
//! calculation is a papercut.
//!
//! ## Five gates, each of which alone can refuse the query
//!
//! They run in this order, cheapest first, and they are deliberately redundant —
//! most strings in [`tests::NEVER_A_CALCULATION`] are caught by two or three:
//!
//! 1. **Length.** Longer than [`MAX_QUERY_BYTES`] and there is nothing to think
//!    about. This is what makes a pathological input (a 10,000-character paste, a
//!    10,000-deep parenthesis nest) an O(1) rejection instead of a stack
//!    overflow.
//! 2. **A calculation contains an ASCII digit.** There are no constants (`pi`,
//!    `e`) and no word-only operators, so a query with no ASCII digit cannot have
//!    an answer. This is the *"an all-ASCII-letters query is never a
//!    calculation"* gate, generalised: it is what makes `Safari`, `FaceTime`,
//!    `Screen Time`, `Notes`, `Xcode`, `pi`, `e`, `x`, `todo`, `prod deploy
//!    token`, `-` and `+` free.
//! 3. **Shapes that are never arithmetic.** [`SHAPES`] — one row per shape, each
//!    with the example that motivated it. `2026-09-17` evaluates to 2000 in a
//!    naive calculator, and `192.168.1.1`, `#ff00aa` and `9/17/2026` are all
//!    strings a launcher sees constantly.
//! 4. **Every word must be a word this module knows.** Unit aliases, base names
//!    and [`KEYWORDS`], and nothing else. `1password`, `version 2.0`,
//!    `1-800-FLOWERS`, `3 of clubs`, `Python 3.12` and `iPhone 15 Pro` all die
//!    here. Numeric literals — including `0xff`, whose letters are part of the
//!    number — are skipped before the words are collected.
//! 5. **There must be something to compute.** A binary operator, a base prefix, a
//!    `%`, or a conversion keyword. Without this gate, typing `42` or `2026` in
//!    the launcher produces a row that restates the query, and `-5` produces a row
//!    that restates it with a sign.
//!
//! ## What is deliberately not here
//!
//! Currency and dates now have answers — in `answers/`, the router that wraps this module and
//! asks it first. The reasons below are why they are *there* and not here: each needs something
//! this pure function must not have (a rate table with an age, a clock), so each lives in a
//! grammar of its own with its own corpora, and this module still refuses them.
//!
//! **Currency.** `100 usd in eur` needs a network call and a rate source, which
//! means a cache, a staleness policy, a failure mode, and a decision about which
//! provider's rate is the answer. None of that belongs in a pure function, and a
//! currency conversion that is silently a week old is a wrong answer rather than a
//! missing one. `usd` and `eur` are therefore unknown words and gate 4 refuses
//! them — the query falls through to search, which is the honest behaviour.
//!
//! **Date arithmetic** (`today + 30 days`). It needs a clock, and every other
//! function in this module is pure. Doing it properly means a second entry point
//! that takes the date as an argument (`evaluate_on(query, today)`) so the tests
//! stay deterministic, plus decisions about what `+ 1 month` means at the end of
//! January. `today` is an unknown word, so gate 4 refuses it today.
//!
//! **Implicit multiplication** (`2(3+4)`). It is the feature that turns
//! `1 800 FLOWERS`-shaped strings into arithmetic, and the gates above are worth
//! more than the convenience.
//!
//! **Scientific notation in input** (`1e3`). `e` would have to become a known
//! word, and then a stray `e` — a far more common typo than a deliberate exponent
//! — stops being caught by gate 4.

// ─── The result ──────────────────────────────────────────────────────────────

/// One answer, in the three forms the row needs.
///
/// `display` and `copy` are separate fields because they have different jobs and
/// the same value cannot do both: `1/3` must *show* `0.3333333333` (a row is one
/// line) and must *copy* `0.333333333333` (a paste into a spreadsheet must not
/// be silently rounded to what happened to fit). Collapsing them would have to
/// pick one, and either choice is wrong somewhere.
///
/// Those two strings are ten and twelve significant digits — `DISPLAY_DIGITS` and
/// `COPY_DIGITS` in this module, never literals here — so the example is only ever as
/// true as they are. It went stale when D8 lowered `COPY_DIGITS` from 15 to 12
/// (`dd6703a`), because nothing checks a doc comment; the only thing that can keep this
/// paragraph honest is `the_row_rounds_and_the_copy_does_not`, which asserts both
/// strings outright.
///
/// It no longer crosses IPC on its own: `answers::Answer` carries it to the row (`display` is
/// the answer's `text`, `copy` its `value_to_paste`, `explanation` its `subtitle`), since calc
/// became the first grammar of `answers/`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalcResult {
    /// What the row shows: `"4"`, `"2.6455 lb"`, `"0xff"`.
    pub display: String,
    /// What ↵ copies. Often the same; for `1/3` the row rounds and this does not.
    pub copy: String,
    /// Which gate matched, for the row's subtitle: `"Arithmetic"`,
    /// `"15% of 340"`, `"kg → lb"`.
    pub explanation: String,
}

/// Queries longer than this are not calculations.
///
/// 256 bytes is roughly four times the longest thing in
/// [`tests::ALWAYS_A_CALCULATION`], and it is the bound that makes every other
/// function here safe by construction: token count, recursion depth and word
/// count are all below it, so no input can drive the parser deep enough to
/// overflow a stack. A clipboard manager sees multi-megabyte pastes, and this is
/// the first thing that looks at them.
pub const MAX_QUERY_BYTES: usize = 256;

/// The deepest nesting [`Parser`] will descend.
///
/// Redundant with [`MAX_QUERY_BYTES`] — 256 bytes cannot express 65 nested
/// parentheses *and* an operand — and kept anyway, because the day someone raises
/// the byte cap is not the day they should discover the parser was the thing
/// holding the stack together.
const MAX_DEPTH: u32 = 64;

/// The largest integer an `f64` holds without losing a digit (2^53).
///
/// Anything above it is *rejected*, never truncated and never wrapped: `0xffff_
/// ffff_ffff_ffff` has 20 significant digits and an `f64` keeps 15, so
/// converting it would print a number that is confidently wrong. No row is the
/// honest answer.
const MAX_EXACT_INTEGER: u64 = 1 << 53;

// ─── The entry point ─────────────────────────────────────────────────────────

/// Answer `query`, or return `None` to leave the launcher alone.
///
/// `None` means "not a calculation" *and* "a calculation with no representable
/// answer" — division by zero, an overflowing power, `1.5 in hex`. Both produce
/// no row rather than an error row, because a row that says "cannot divide by
/// zero" occupies the slot the user's actual search wanted while they are still
/// mid-type: `10/` is a keystroke on the way to `10/4`.
pub fn evaluate(query: &str) -> Option<CalcResult> {
    let query = query.trim();

    // Gate 1: length. Before anything that allocates or scans.
    if query.len() > MAX_QUERY_BYTES {
        return None;
    }
    // Gate 2: an ASCII digit. The all-letters gate, generalised.
    if !query.bytes().any(|b| b.is_ascii_digit()) {
        return None;
    }
    // Gate 3: shapes that contain digits and operators and are still not sums.
    if has_a_shape(query) {
        return None;
    }
    // Gate 4: every word is one this module knows.
    if !every_word_is_known(query) {
        return None;
    }
    // Gate 5: there is something to compute.
    if !has_calculation_signal(query) {
        return None;
    }

    // Keywords, unit aliases and base prefixes are all matched case-insensitively,
    // and numbers are unaffected by case, so one lowering up front replaces a
    // case-insensitive comparison at every site below.
    let lower = join_compound_units(&query.to_ascii_lowercase());

    // Order matters exactly once: `120 as % of 400` contains ` as `, which is also
    // a conversion separator, so percentages are asked first.
    try_percent(&lower)
        .or_else(|| try_conversion(&lower))
        .or_else(|| try_base_literal(&lower))
        .or_else(|| try_arithmetic(&lower))
}

/// The number `text` evaluates to, for a grammar in `answers/` that has already decided the
/// query is its own — `16` in `sqrt of 16`, `100` in `100 usd to aed`.
///
/// Gates 1 to 4 and not gate 5, and the difference is the point: gate 5 exists so that `42`
/// alone makes no row, but here the surrounding grammar *is* the operation, so a bare number
/// is exactly what it needs. Gates 1–4 stay, because they are what keep `2026-09-17` from
/// being 2000 and `1password` from being 1 wherever the number turns up.
pub(crate) fn value_of(text: &str) -> Option<f64> {
    let text = text.trim();
    if text.is_empty()
        || text.len() > MAX_QUERY_BYTES
        || !text.bytes().any(|b| b.is_ascii_digit())
        || has_a_shape(text)
        || !every_word_is_known(text)
    {
        return None;
    }
    evaluate_text(&text.to_ascii_lowercase())
}

/// Units whose usual spelling contains the division operator.
///
/// `100 km/h in mph` is how a speed is written, and the tokenizer would read it as `km`
/// divided by `h` — a word, an operator and a word, which no rule accepts. Joining the
/// spelling into its alias before anything parses keeps `/` meaning division everywhere
/// else. Only as a whole token: `km/s` is not `k` and `mps`, and `5km/hours` is not a speed.
static COMPOUND_UNITS: &[(&str, &str)] =
    &[("km/h", "kph"), ("km/hr", "kph"), ("mi/h", "mph"), ("m/s", "mps")];

fn join_compound_units(lower: &str) -> String {
    let mut out = lower.to_owned();
    for (written, alias) in COMPOUND_UNITS {
        let mut from = 0;
        while let Some(found) = out[from..].find(written) {
            let at = from + found;
            let end = at + written.len();
            // After a number, a space or the start; before a space or the end.
            let starts_a_token = out[..at]
                .chars()
                .next_back()
                .is_none_or(|c| c.is_whitespace() || c.is_ascii_digit() || c == '.');
            let ends_a_token = out[end..].chars().next().is_none_or(char::is_whitespace);
            if starts_a_token && ends_a_token {
                out.replace_range(at..end, alias);
                from = at + alias.len();
            } else {
                from = end;
            }
        }
    }
    out
}

// ─── Gate 3: shapes ──────────────────────────────────────────────────────────

/// Strings that contain digits and operators and are still never arithmetic.
///
/// One row per shape: a name for the assertion message, the example that
/// motivated the row, and the test. Every example is also in
/// [`tests::NEVER_A_CALCULATION`], asserted by
/// `every_shape_in_the_table_rejects_its_own_example`, so a row cannot rot into a
/// rule with nothing behind it.
///
/// `2026-09-17` is the one that matters most: a naive calculator evaluates it to
/// 2000, and a date is the single most common digit-and-hyphen string a launcher
/// is given.
type ShapeTest = fn(&str) -> bool;
static SHAPES: &[(&str, &str, ShapeTest)] = &[
    // A hex colour. `#` has no meaning in arithmetic, so this is cheap insurance
    // against ever giving it one.
    ("hex colour", "#ff00aa", |q| q.starts_with('#')),
    // An ISO date. Reads as 2026 − 9 − 17 = 2000.
    ("ISO date", "2026-09-17", |q| {
        numeric_groups(q, '-').is_some_and(|g| g.len() == 3 && g[0].len() == 4)
    }),
    // A US date. `9/17/2026` reads as 0.000178. The four-digit year is what
    // distinguishes it from `10/4/2`, which really is a division.
    ("US date", "9/17/2026", |q| {
        numeric_groups(q, '/').is_some_and(|g| g.len() == 3 && g[2].len() == 4)
    }),
    // A dotted quad or a version number: three or more dot-separated numbers.
    // Two groups is `1.5`, a decimal, so the bound is at three.
    ("dotted numbers", "192.168.1.1", |q| {
        numeric_groups(q, '.').is_some_and(|g| g.len() >= 3)
    }),
    // A phone number: four or more hyphen-separated numbers. `10-3-2-1` is a
    // legal sum and loses to this; a four-group hyphenated number is a phone
    // number essentially every time.
    ("phone number", "1-800-555-1234", |q| {
        numeric_groups(q, '-').is_some_and(|g| g.len() >= 4)
    }),
    // A shorter phone number, a ZIP+4, or a range of years: hyphenated and unspaced, ending in a
    // group of exactly four. `415-555-0100` was −240 and `555-0100` was 455 until the `answers/`
    // round (2026-10-27) put "phone numbers" in its must-not-answer list and found them answering
    // here; `2024-2025` was −1. Two groups of four are a range only when both are years and the
    // second is later — `2500-1200` is a subtraction, and the first cut of this rule refused it
    // (the re-check). Anything refused still has its answer one space away (`2024 - 2025`).
    ("short phone number, ZIP+4 or year range", "415-555-0100", |q| {
        numeric_groups(q, '-').is_some_and(|g| match g.as_slice() {
            [first, last] if first.len() == 4 && last.len() == 4 => is_a_year_range(first, last),
            [first, last] => first.len() >= 3 && last.len() == 4,
            groups => groups.len() >= 3 && groups[0].len() >= 3 && groups[groups.len() - 1].len() == 4,
        })
    }),
    // A phone number in international form: `+1-415-555-0100` was −1069. Seven digits or more,
    // the shortest a phone number is, so `+5-3` is still a sum.
    ("international phone number", "+1-415-555-0100", |q| {
        q.strip_prefix('+')
            .and_then(|rest| numeric_groups(rest, '-'))
            .is_some_and(|g| g.len() >= 2 && g.iter().map(|group| group.len()).sum::<usize>() >= 7)
    }),
    // A URL. Nothing in the grammar uses `:` or `/` this way.
    ("URL", "https://example.com/2", |q| q.contains("://")),
    // A clock time. `:` is not in the grammar at all, so the tokenizer would
    // refuse it anyway — this states the intent where someone will read it.
    ("clock time", "9:41", |q| q.contains(':')),
];

/// Whether the query, or any space-separated piece of it, has one of the [`SHAPES`].
///
/// The pieces as well as the whole, since the `answers/` round (2026-10-27): the shapes were
/// written against whole queries, so `2026-09-17` was refused and `2026-09-17 - 1` answered
/// 1999 — the date was still a date, it just had company. A query containing a version, an IP
/// address or a phone number is a search for it, wherever in the query it sits.
fn has_a_shape(text: &str) -> bool {
    let shaped = |piece: &str| SHAPES.iter().any(|(_, _, looks_like)| looks_like(piece));
    shaped(text) || text.split_whitespace().any(shaped)
}

/// `2024`–`2025`: two years, the second later. What `2024-2025` means far more often than −1.
fn is_a_year_range(first: &str, last: &str) -> bool {
    match (first.parse::<u32>(), last.parse::<u32>()) {
        (Ok(a), Ok(b)) => (1900..=2100).contains(&a) && (1900..=2100).contains(&b) && b > a,
        _ => false,
    }
}

/// `text` split on `separator` when *every* part is a non-empty run of digits.
///
/// Returns `None` the moment a part is empty or contains anything else, which is
/// what keeps `1.5+2.5` (two dots, but not two dot-separated numbers) out of the
/// dotted-numbers shape.
fn numeric_groups(text: &str, separator: char) -> Option<Vec<&str>> {
    let groups: Vec<&str> = text.split(separator).collect();
    groups
        .iter()
        .all(|g| !g.is_empty() && g.bytes().all(|b| b.is_ascii_digit()))
        .then_some(groups)
}

// ─── Gate 4: known words ─────────────────────────────────────────────────────

/// The words that are not units and not base names.
///
/// `a` is here only for `120 as a % of 400`; on its own it is harmless because
/// gate 2 has already refused any query without a digit.
static KEYWORDS: &[&str] = &["in", "to", "into", "as", "a", "of", "off", "percent"];

/// Whether every run of letters in `query` is a word this module knows.
///
/// Numeric literals are consumed rather than scanned for letters, which is the
/// point: `0xff`'s letters belong to the number, and treating `xff` as a word
/// would make the hex literal unreachable. `0x` with no digits after it is *not*
/// a literal, so its `x` is a word — and an unknown one, which is why `0x` and
/// `0xgg` are refused here rather than deeper in.
fn every_word_is_known(query: &str) -> bool {
    let chars: Vec<char> = query.chars().collect();
    let mut i = 0;

    while i < chars.len() {
        if starts_a_number(&chars, i) {
            match scan_number(&chars, i) {
                Some((_, next)) => i = next,
                // Not representable, but still digits rather than a word.
                None => i += 1,
            }
            continue;
        }
        if is_word_char(chars[i]) {
            let start = i;
            while i < chars.len() && is_word_char(chars[i]) {
                i += 1;
            }
            let word: String = chars[start..i].iter().collect();
            if !is_known_word(&word.to_ascii_lowercase()) {
                return false;
            }
            continue;
        }
        i += 1;
    }
    true
}

fn is_known_word(lower: &str) -> bool {
    KEYWORDS.contains(&lower)
        || BASES.iter().any(|b| b.aliases.contains(&lower))
        || UNITS.iter().any(|u| u.aliases.contains(&lower))
}

/// Letters, plus `°` so that `100°c in °f` reads as two units rather than two
/// unknown symbols.
fn is_word_char(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '°'
}

// ─── Gate 5: is there anything to compute ────────────────────────────────────

/// Whether `query` asks for a computation at all.
///
/// A leading sign is deliberately not a signal. `-5` parses, evaluates, and
/// produces a row that restates the query — which is noise in a list the user is
/// using to find something else. `+` and `-` count only in binary position,
/// where there is genuinely an operation.
fn has_calculation_signal(query: &str) -> bool {
    let chars: Vec<char> = query.chars().collect();
    let mut previous: Option<char> = None;

    for (i, &c) in chars.iter().enumerate() {
        match c {
            '*' | '/' | '^' | '(' | ')' | '%' | '×' | '÷' => return true,
            '+' | '-' if previous.is_some_and(ends_an_operand) => return true,
            '0' if chars.get(i + 1).copied().and_then(radix_for).is_some() => return true,
            _ => {}
        }
        if !c.is_whitespace() {
            previous = Some(c);
        }
    }

    query
        .split(|c: char| !is_word_char(c))
        .any(|word| CONVERSION_WORDS.contains(&word.to_ascii_lowercase().as_str()))
}

/// The keywords that make a query a conversion. A subset of [`KEYWORDS`]: `a` is
/// not one, because `a` alone never means "convert".
static CONVERSION_WORDS: &[&str] = &["in", "to", "into", "as", "of", "off", "percent"];

fn ends_an_operand(c: char) -> bool {
    c.is_ascii_digit() || c == ')' || c == '%' || is_word_char(c)
}

// ─── Units ───────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Dimension {
    Length,
    Mass,
    Temperature,
    Data,
    Time,
    Volume,
    Speed,
    Area,
}

/// One unit. Adding a unit is adding a row, and nothing else.
struct Unit {
    /// `" (US)"` on the US customary volumes, and nothing on anything else.
    ///
    /// A US gallon is 3.785 L and an imperial one 4.546 L, and both are typed `gal`. The
    /// table can hold one, so it holds the US one — the one macOS and every converter on the
    /// web mean — and the row says so in its explanation (`gal (US) → L`), because a UK
    /// reader handed 3.785 with nothing to say whose gallon it was has been given a
    /// plausible wrong answer, which is the kind this module exists not to give.
    note: &'static str,
    /// How the answer is spelled: `1.2kg in lb` renders `lb`, not `pounds`.
    name: &'static str,
    /// Everything a user might type for it, lowercase and exhaustive — including
    /// the lowercase of `name`, asserted by
    /// `every_unit_lists_the_lowercase_of_its_own_name_as_an_alias`.
    aliases: &'static [&'static str],
    /// Conversion is only defined within a dimension. `1kg in cm` has no answer,
    /// and inventing one would be worse than saying nothing.
    dimension: Dimension,
    /// `base = (value - offset) * factor`, and `value = base / factor + offset`.
    ///
    /// The `offset` is why this is not a table of plain multipliers: 0 °C and
    /// 0 °F are not the same temperature, and `100c in f` computed as a
    /// multiplication gives 55.6 — a plausible-looking wrong answer, which is the
    /// worst kind.
    factor: f64,
    /// Where this unit's zero sits, *in this unit's own scale*. Zero for
    /// everything except Fahrenheit and Kelvin.
    offset: f64,
}

/// The conversion table.
///
/// ## Two decisions a reader will want the reason for
///
/// **`m` is a metre and a minute must be spelled `min`.** The collision is real
/// and something has to lose. `1.5m` is a length far more often than it is 90
/// seconds, and `min` is what people type for minutes anyway.
///
/// **`GB` is 10^9 bytes and `GiB` is 2^30.** Disk vendors, network equipment, SI
/// and macOS (since 10.6) all use the decimal meaning of `GB`; only Windows and
/// older tooling read it as 2^30. Bits are absent entirely: `Mb` and `MB` differ
/// only by case, every other alias here is matched case-insensitively, and a
/// factor-of-eight error the user cannot see is not worth the feature.
static UNITS: &[Unit] = &[
    // Length — base metre.
    unit("mm", &["mm", "millimetre", "millimeter", "millimetres", "millimeters"], Dimension::Length, 1e-3),
    unit("cm", &["cm", "centimetre", "centimeter", "centimetres", "centimeters"], Dimension::Length, 1e-2),
    unit("m", &["m", "metre", "meter", "metres", "meters"], Dimension::Length, 1.0),
    unit("km", &["km", "kilometre", "kilometer", "kilometres", "kilometers"], Dimension::Length, 1e3),
    unit("in", &["in", "inch", "inches"], Dimension::Length, 0.0254),
    unit("ft", &["ft", "foot", "feet"], Dimension::Length, 0.3048),
    unit("yd", &["yd", "yard", "yards"], Dimension::Length, 0.9144),
    unit("mi", &["mi", "mile", "miles"], Dimension::Length, 1609.344),
    // Mass — base kilogram.
    unit("mg", &["mg", "milligram", "milligrams"], Dimension::Mass, 1e-6),
    unit("g", &["g", "gram", "grams", "gramme", "grammes"], Dimension::Mass, 1e-3),
    unit("kg", &["kg", "kilogram", "kilograms", "kilo", "kilos"], Dimension::Mass, 1.0),
    unit("t", &["t", "tonne", "tonnes"], Dimension::Mass, 1e3),
    unit("oz", &["oz", "ounce", "ounces"], Dimension::Mass, 0.028_349_523_125),
    unit("lb", &["lb", "lbs", "pound", "pounds"], Dimension::Mass, 0.453_592_37),
    unit("st", &["st", "stone", "stones"], Dimension::Mass, 6.350_293_18),
    // Temperature — base Celsius. The only rows with an offset.
    Unit { name: "°C", aliases: &["c", "°c", "celsius", "centigrade"], dimension: Dimension::Temperature, factor: 1.0, offset: 0.0, note: "" },
    Unit { name: "°F", aliases: &["f", "°f", "fahrenheit"], dimension: Dimension::Temperature, factor: 5.0 / 9.0, offset: 32.0, note: "" },
    Unit { name: "K", aliases: &["k", "kelvin"], dimension: Dimension::Temperature, factor: 1.0, offset: 273.15, note: "" },
    // Data — base byte. Decimal and binary spellings, never mixed.
    unit("B", &["b", "byte", "bytes"], Dimension::Data, 1.0),
    unit("kB", &["kb", "kilobyte", "kilobytes"], Dimension::Data, 1e3),
    unit("MB", &["mb", "megabyte", "megabytes"], Dimension::Data, 1e6),
    unit("GB", &["gb", "gigabyte", "gigabytes"], Dimension::Data, 1e9),
    unit("TB", &["tb", "terabyte", "terabytes"], Dimension::Data, 1e12),
    unit("PB", &["pb", "petabyte", "petabytes"], Dimension::Data, 1e15),
    unit("KiB", &["kib", "kibibyte", "kibibytes"], Dimension::Data, 1024.0),
    unit("MiB", &["mib", "mebibyte", "mebibytes"], Dimension::Data, 1_048_576.0),
    unit("GiB", &["gib", "gibibyte", "gibibytes"], Dimension::Data, 1_073_741_824.0),
    unit("TiB", &["tib", "tebibyte", "tebibytes"], Dimension::Data, 1_099_511_627_776.0),
    // Time — base second. `yr` is the Julian year (365.25 d), the definition
    // every other tool uses; months are absent because "a month" is between 28
    // and 31 days and picking one silently is a wrong answer.
    unit("ms", &["ms", "millisecond", "milliseconds"], Dimension::Time, 1e-3),
    unit("s", &["s", "sec", "secs", "second", "seconds"], Dimension::Time, 1.0),
    unit("min", &["min", "mins", "minute", "minutes"], Dimension::Time, 60.0),
    unit("h", &["h", "hr", "hrs", "hour", "hours"], Dimension::Time, 3_600.0),
    unit("d", &["d", "day", "days"], Dimension::Time, 86_400.0),
    unit("wk", &["wk", "week", "weeks"], Dimension::Time, 604_800.0),
    unit("yr", &["yr", "year", "years"], Dimension::Time, 31_557_600.0),
    // Volume — base litre. Metric, then US customary (see `Unit::note`). No `fl oz`: two
    // words is a unit this grammar cannot read, and `oz` is already a mass — guessing which
    // one `8 oz in ml` meant would be the silent wrong answer this table refuses to give.
    unit("mL", &["ml", "millilitre", "milliliter", "millilitres", "milliliters"], Dimension::Volume, 1e-3),
    unit("cL", &["cl", "centilitre", "centiliter", "centilitres", "centiliters"], Dimension::Volume, 1e-2),
    unit("L", &["l", "litre", "liter", "litres", "liters"], Dimension::Volume, 1.0),
    us_unit("tsp", &["tsp", "teaspoon", "teaspoons"], Dimension::Volume, 0.004_928_921_593_75),
    us_unit("tbsp", &["tbsp", "tablespoon", "tablespoons"], Dimension::Volume, 0.014_786_764_781_25),
    us_unit("cup", &["cup", "cups"], Dimension::Volume, 0.236_588_236_5),
    us_unit("pt", &["pt", "pint", "pints"], Dimension::Volume, 0.473_176_473),
    us_unit("qt", &["qt", "quart", "quarts"], Dimension::Volume, 0.946_352_946),
    us_unit("gal", &["gal", "gallon", "gallons"], Dimension::Volume, 3.785_411_784),
    // Speed — base metre per second. `km/h` and `m/s` are spelled with the division
    // operator, so `join_compound_units` turns them into `kph` and `mps` before any of
    // this reads them; the names keep the spelling people expect to see.
    unit("m/s", &["mps", "m/s"], Dimension::Speed, 1.0),
    unit("km/h", &["kph", "kmh", "kmph", "km/h"], Dimension::Speed, 1.0 / 3.6),
    unit("mph", &["mph"], Dimension::Speed, 0.447_04),
    unit("kn", &["kn", "knot", "knots"], Dimension::Speed, 1_852.0 / 3_600.0),
    // Area — base square metre. `sqm` rather than `m²`, because `²` is not a character
    // this tokenizer reads, and a unit the row prints must be one the field accepts back.
    unit("sqm", &["sqm"], Dimension::Area, 1.0),
    unit("sqkm", &["sqkm"], Dimension::Area, 1e6),
    unit("sqft", &["sqft"], Dimension::Area, 0.092_903_04),
    unit("sqmi", &["sqmi"], Dimension::Area, 2_589_988.110_336),
    unit("ha", &["ha", "hectare", "hectares"], Dimension::Area, 1e4),
    unit("acre", &["acre", "acres"], Dimension::Area, 4_046.856_422_4),
];

/// A unit with no offset, which is all of them but the three temperatures.
const fn unit(
    name: &'static str,
    aliases: &'static [&'static str],
    dimension: Dimension,
    factor: f64,
) -> Unit {
    Unit {
        name,
        aliases,
        dimension,
        factor,
        offset: 0.0,
        note: "",
    }
}

/// [`unit`], for a US customary measure that shares its name with an imperial one.
const fn us_unit(
    name: &'static str,
    aliases: &'static [&'static str],
    dimension: Dimension,
    factor: f64,
) -> Unit {
    Unit {
        name,
        aliases,
        dimension,
        factor,
        offset: 0.0,
        note: " (US)",
    }
}

fn find_unit(lower: &str) -> Option<&'static Unit> {
    UNITS.iter().find(|u| u.aliases.contains(&lower))
}

// ─── Number bases ────────────────────────────────────────────────────────────

struct Base {
    /// Lowercase, for `"decimal → hex"`.
    label: &'static str,
    /// Sentence case, for a bare literal's subtitle: `"Hexadecimal"`.
    title: &'static str,
    radix: u32,
    /// What the output is prefixed with, and therefore what [`evaluate`] will
    /// read back — asserted by `a_base_conversion_can_be_pasted_back_in`.
    prefix: &'static str,
    aliases: &'static [&'static str],
}

/// The bases, in the order they are searched. `decimal` has no prefix, which is
/// how [`try_base_literal`] knows it is not a form anyone writes literally.
static BASES: &[Base] = &[
    Base { label: "hex", title: "Hexadecimal", radix: 16, prefix: "0x", aliases: &["hex", "hexadecimal"] },
    Base { label: "binary", title: "Binary", radix: 2, prefix: "0b", aliases: &["bin", "binary"] },
    Base { label: "octal", title: "Octal", radix: 8, prefix: "0o", aliases: &["oct", "octal"] },
    Base { label: "decimal", title: "Decimal", radix: 10, prefix: "", aliases: &["dec", "decimal"] },
];

fn find_base(lower: &str) -> Option<&'static Base> {
    BASES.iter().find(|b| b.aliases.contains(&lower))
}

/// The radix a `0x` / `0b` / `0o` marker introduces.
fn radix_for(marker: char) -> Option<u32> {
    match marker.to_ascii_lowercase() {
        'x' => Some(16),
        'b' => Some(2),
        'o' => Some(8),
        _ => None,
    }
}

// ─── Percentages ─────────────────────────────────────────────────────────────

/// The four percentage forms, or `None`.
///
/// `%` is overloaded — modulo in `10 % 3`, a percentage everywhere here — and the
/// resolution is positional rather than a heuristic about the numbers: a
/// percentage form is a *whole-query* pattern with a keyword or a trailing `%`,
/// and anything else leaves `%` to the expression parser as modulo. That is why
/// this runs first and why it insists on matching the whole query.
fn try_percent(lower: &str) -> Option<CalcResult> {
    // The order of these three groups is load-bearing, and the trap is that the
    // markers are substrings of each other: `% of` matches inside `% off`, and
    // `% of` matches inside `as % of`. Searching in the order written here means
    // the longest reading of the query wins. Testing `% of` first instead makes
    // `20% off 50` split into `20` and `f 50`, and the query produces no row at
    // all — which is how a percentage form silently disappears.
    //
    // `20% off 50` is the same arithmetic as `50 - 20%`, and both are typed.
    for marker in ["% off", "percent off"] {
        if let Some((percent, whole)) = split_first(lower, marker) {
            let (percent, whole) = (evaluate_text(percent)?, evaluate_text(whole)?);
            let value = finite(whole * (1.0 - percent / 100.0))?;
            let (display, copy) = render_number(value);
            return Some(CalcResult {
                display,
                copy,
                explanation: format!("{}% off {}", show(percent), show(whole)),
            });
        }
    }

    for marker in ["as a % of", "as a percent of", "as % of", "as percent of"] {
        if let Some((part, whole)) = split_first(lower, marker) {
            let (part, whole) = (evaluate_text(part)?, evaluate_text(whole)?);
            if whole == 0.0 {
                return None;
            }
            let ratio = finite(part / whole * 100.0)?;
            let (display, copy) = render_number(ratio);
            return Some(CalcResult {
                display: format!("{display}%"),
                copy,
                explanation: format!("{} as % of {}", show(part), show(whole)),
            });
        }
    }

    for marker in ["% of", "percent of"] {
        if let Some((percent, whole)) = split_first(lower, marker) {
            let (percent, whole) = (evaluate_text(percent)?, evaluate_text(whole)?);
            let value = finite(percent / 100.0 * whole)?;
            let (display, copy) = render_number(value);
            return Some(CalcResult {
                display,
                copy,
                explanation: format!("{}% of {}", show(percent), show(whole)),
            });
        }
    }

    // `340 + 15%` is 391, not 340.15. Reading the `%` as "of the number on the
    // left" is the whole reason this form is not left to the expression parser.
    let body = lower.strip_suffix('%')?;
    let at = last_additive_operator(body)?;
    let sign = body[at..].chars().next()?;
    let base = evaluate_text(&body[..at])?;
    let percent = evaluate_text(&body[at + 1..])?;
    let fraction = percent / 100.0;
    let value = finite(base * if sign == '+' { 1.0 + fraction } else { 1.0 - fraction })?;
    let (display, copy) = render_number(value);
    Some(CalcResult {
        display,
        copy,
        explanation: format!("{} {sign} {}%", show(base), show(percent)),
    })
}

fn split_first<'a>(text: &'a str, marker: &str) -> Option<(&'a str, &'a str)> {
    let at = text.find(marker)?;
    Some((&text[..at], &text[at + marker.len()..]))
}

/// The byte index of the last `+` or `-` that is a binary operator outside any
/// parentheses.
///
/// "Last" is what makes `10 - 3 - 5%` mean "take 5% off the difference"; "outside
/// parentheses" is what stops `(340-15) + 15%` from splitting in the wrong place;
/// and "binary" is what stops the sign in `-5 + 10%` from being mistaken for the
/// operator.
fn last_additive_operator(text: &str) -> Option<usize> {
    let mut depth = 0i32;
    let mut found = None;
    let mut previous: Option<char> = None;

    for (i, c) in text.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            '+' | '-' if depth == 0 && previous.is_some_and(ends_an_operand) => found = Some(i),
            _ => {}
        }
        if !c.is_whitespace() {
            previous = Some(c);
        }
    }
    found
}

// ─── Conversions ─────────────────────────────────────────────────────────────

/// The words that separate "what I have" from "what I want".
///
/// `->` and `→` need no surrounding spaces; the words do, or `into` would match
/// inside `in` and `1 in in cm` would never resolve.
static SEPARATORS: &[&str] = &[" in ", " to ", " into ", " as ", "->", "→"];

/// `1.2kg in lb`, `100c in f`, `255 in hex`, `2^10 to hex`.
fn try_conversion(lower: &str) -> Option<CalcResult> {
    let (left, right) = split_last_separator(lower)?;
    let right = right.trim();
    // The target is exactly one word. Two words means this was never a
    // conversion — `120` / `% of 400` reaches here when a percentage form has
    // already declined it.
    if right.is_empty() || right.split_whitespace().count() != 1 {
        return None;
    }

    let tokens = tokenize(left)?;
    // A trailing word on the left is the source unit, and nothing else can be:
    // the expression parser has no use for a word.
    let (value_tokens, source) = match tokens.split_last() {
        Some((Token::Word(word), head)) => (head, Some(find_unit(word)?)),
        _ => (tokens.as_slice(), None),
    };
    let value = evaluate_tokens(value_tokens)?;

    match source {
        Some(source) => {
            let target = find_unit(right)?;
            if source.dimension != target.dimension {
                return None;
            }
            let base = (value - source.offset) * source.factor;
            let converted = base / target.factor + target.offset;
            let (display, copy) = render_measure(finite(converted)?);
            Some(CalcResult {
                display: format!("{display} {}", target.name),
                copy,
                explanation: format!(
                    "{}{} → {}{}",
                    source.name, source.note, target.name, target.note
                ),
            })
        }
        None => {
            let target = find_base(right)?;
            let rendered = render_base(value, target)?;
            Some(CalcResult {
                display: rendered.clone(),
                // A base string is exact — there is nothing for the row to have
                // rounded away, so display and copy cannot differ.
                copy: rendered,
                explanation: format!("{} → {}", source_base_label(left), target.label),
            })
        }
    }
}

/// Which base the left-hand side was written in, for the subtitle.
///
/// `0xff in binary` deserves `"hex → binary"`; saying `"decimal → binary"` would
/// describe a conversion the user did not ask for.
fn source_base_label(left: &str) -> &'static str {
    let left = left.trim();
    BASES
        .iter()
        .find(|b| !b.prefix.is_empty() && left.starts_with(b.prefix))
        .map_or("decimal", |b| b.label)
}

/// Split on the *last* separator.
///
/// Last, not first, and that is load-bearing: `in` is both the separator and the
/// alias for an inch, so `12 in in cm` only resolves if the split takes the
/// rightmost `in` and leaves the unit on the left.
fn split_last_separator(text: &str) -> Option<(&str, &str)> {
    let (at, len) = SEPARATORS
        .iter()
        .filter_map(|s| text.rfind(s).map(|at| (at, s.len())))
        .max_by_key(|&(at, len)| (at, len))?;
    Some((&text[..at], &text[at + len..]))
}

/// `255` as `0xff`, or `None` when the value is not an integer this can show.
///
/// `1.5 in hex` has no answer — bases describe integers — and a calculator that
/// answered `0x1` would be quietly discarding the half.
fn render_base(value: f64, base: &Base) -> Option<String> {
    let integer = to_integer(value)?;
    let sign = if integer < 0 { "-" } else { "" };
    let magnitude = integer.unsigned_abs();
    let prefix = base.prefix;
    Some(match base.radix {
        16 => format!("{sign}{prefix}{magnitude:x}"),
        2 => format!("{sign}{prefix}{magnitude:b}"),
        8 => format!("{sign}{prefix}{magnitude:o}"),
        _ => format!("{sign}{magnitude}"),
    })
}

/// `0xff` on its own: the number it names, in decimal.
fn try_base_literal(lower: &str) -> Option<CalcResult> {
    let base = BASES
        .iter()
        .find(|b| !b.prefix.is_empty() && lower.starts_with(b.prefix))?;
    let tokens = tokenize(lower)?;
    let [Token::Number(value)] = tokens.as_slice() else {
        return None;
    };
    let (display, copy) = render_number(*value);
    Some(CalcResult {
        display,
        copy,
        explanation: base.title.to_owned(),
    })
}

// ─── Arithmetic ──────────────────────────────────────────────────────────────

fn try_arithmetic(lower: &str) -> Option<CalcResult> {
    let value = evaluate_text(lower)?;
    let (display, copy) = render_number(value);
    Some(CalcResult {
        display,
        copy,
        explanation: "Arithmetic".to_owned(),
    })
}

fn evaluate_text(text: &str) -> Option<f64> {
    evaluate_tokens(&tokenize(text)?)
}

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Number(f64),
    /// A run of letters. The expression parser has no rule for one, so any word
    /// reaching it is a parse failure — which is how `2 apples + 3` is refused
    /// even if it somehow got past gate 4.
    Word(String),
    Operator(char),
    Open,
    Close,
}

/// Split `text` into tokens, or `None` on anything unrecognised.
///
/// `×` and `÷` are accepted because they are what a paste from a document or a
/// spreadsheet contains, and refusing them would fail on input that is
/// unambiguously arithmetic.
fn tokenize(text: &str) -> Option<Vec<Token>> {
    let chars: Vec<char> = text.chars().collect();
    let mut tokens = Vec::new();
    let mut i = 0;

    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        if starts_a_number(&chars, i) {
            // A digit here that is not a representable number is a hard failure,
            // not a character to skip: `0xffffffffffffffff` must produce no row
            // rather than a truncated one.
            let (value, next) = scan_number(&chars, i)?;
            tokens.push(Token::Number(value));
            i = next;
            continue;
        }
        if is_word_char(c) {
            let start = i;
            while i < chars.len() && is_word_char(chars[i]) {
                i += 1;
            }
            let word: String = chars[start..i].iter().collect();
            tokens.push(Token::Word(word.to_ascii_lowercase()));
            continue;
        }
        tokens.push(match c {
            '+' | '-' | '*' | '/' | '%' | '^' => Token::Operator(c),
            '×' => Token::Operator('*'),
            '÷' => Token::Operator('/'),
            '(' => Token::Open,
            ')' => Token::Close,
            _ => return None,
        });
        i += 1;
    }
    Some(tokens)
}

fn starts_a_number(chars: &[char], at: usize) -> bool {
    match chars.get(at) {
        Some(c) if c.is_ascii_digit() => true,
        // `.5` is a number people type; `.` alone is not.
        Some('.') => chars.get(at + 1).is_some_and(char::is_ascii_digit),
        _ => false,
    }
}

/// The number starting at `at`, and the index just past it.
///
/// Unicode digits are absent by construction: only `is_ascii_digit` advances the
/// scanner, so `٢+٢` cannot become a number here — and gate 2 has already
/// refused it, because it contains no ASCII digit at all.
fn scan_number(chars: &[char], at: usize) -> Option<(f64, usize)> {
    if chars.get(at) == Some(&'0') {
        if let Some(radix) = chars.get(at + 1).copied().and_then(radix_for) {
            let mut end = at + 2;
            while chars.get(end).is_some_and(|c| c.is_digit(radix)) {
                end += 1;
            }
            // `0x` with nothing after it is not a literal; fall through and let
            // the `0` be a number and the `x` be a word, so gate 4 sees it.
            if end > at + 2 {
                let digits: String = chars[at + 2..end].iter().collect();
                let value = u64::from_str_radix(&digits, radix).ok()?;
                if value > MAX_EXACT_INTEGER {
                    return None;
                }
                return Some((value as f64, end));
            }
        }
    }
    scan_decimal(chars, at)
}

/// A decimal number, with `,` accepted as a thousands separator.
///
/// The separator rule is exact rather than "ignore commas": a comma counts only
/// when the group before it is one to three digits and exactly three digits
/// follow. `1,234+1` is 1235; `12345,678` is not a number at all, because
/// silently reading it as 12345678 would turn a typo into a confident answer.
fn scan_decimal(chars: &[char], at: usize) -> Option<(f64, usize)> {
    let mut digits = String::new();
    let mut group = 0usize;
    let mut i = at;

    while i < chars.len() {
        let c = chars[i];
        if c.is_ascii_digit() {
            digits.push(c);
            group += 1;
            i += 1;
            continue;
        }
        if c == ',' && (1..=3).contains(&group) && is_final_group_of_three(chars, i + 1) {
            group = 0;
            i += 1;
            continue;
        }
        break;
    }

    if chars.get(i) == Some(&'.') && chars.get(i + 1).is_some_and(char::is_ascii_digit) {
        digits.push('.');
        i += 1;
        while chars.get(i).is_some_and(char::is_ascii_digit) {
            digits.push(chars[i]);
            i += 1;
        }
    }

    if digits.is_empty() {
        return None;
    }
    let value: f64 = digits.parse().ok()?;
    Some((finite(value)?, i))
}

/// Exactly three digits at `at`, not followed by a fourth.
fn is_final_group_of_three(chars: &[char], at: usize) -> bool {
    (at..at + 3).all(|i| chars.get(i).is_some_and(char::is_ascii_digit))
        && !chars.get(at + 3).is_some_and(char::is_ascii_digit)
}

fn evaluate_tokens(tokens: &[Token]) -> Option<f64> {
    let mut parser = Parser {
        tokens,
        at: 0,
        depth: 0,
    };
    let value = parser.expression()?;
    // Every token must have been consumed. Without this, `3+4)` would answer 7
    // and `1 2 3` would answer 1.
    if parser.at != tokens.len() {
        return None;
    }
    finite(value)
}

struct Parser<'a> {
    tokens: &'a [Token],
    at: usize,
    depth: u32,
}

impl Parser<'_> {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.at)
    }

    fn take_operator(&mut self, wanted: &[char]) -> Option<char> {
        match self.peek() {
            Some(&Token::Operator(op)) if wanted.contains(&op) => {
                self.at += 1;
                Some(op)
            }
            _ => None,
        }
    }

    fn expression(&mut self) -> Option<f64> {
        let mut left = self.term()?;
        while let Some(op) = self.take_operator(&['+', '-']) {
            let right = self.term()?;
            left = finite(if op == '+' { left + right } else { left - right })?;
        }
        Some(left)
    }

    fn term(&mut self) -> Option<f64> {
        let mut left = self.unary()?;
        while let Some(op) = self.take_operator(&['*', '/', '%']) {
            let right = self.unary()?;
            left = match op {
                '*' => left * right,
                // No answer rather than an infinity. `10/` on the way to `10/4`
                // is a keystroke, not a question.
                '/' if right != 0.0 => left / right,
                // `%` between two numbers is modulo, with the sign of the
                // left-hand side — the same answer C, Rust and JavaScript give.
                '%' if right != 0.0 => left % right,
                _ => return None,
            };
            finite(left)?;
        }
        Some(left)
    }

    fn unary(&mut self) -> Option<f64> {
        match self.take_operator(&['+', '-']) {
            Some('-') => Some(-self.unary()?),
            Some(_) => self.unary(),
            None => self.power(),
        }
    }

    /// `^` is right-associative and binds tighter than unary minus, so `2^3^2` is
    /// 512 and `-2^2` is −4 — which is what every calculator, spreadsheet and
    /// maths textbook means, and the opposite of what a naive left-fold gives.
    fn power(&mut self) -> Option<f64> {
        let base = self.atom()?;
        if self.take_operator(&['^']).is_some() {
            // `unary`, not `power`, so `2^-2` works.
            let exponent = self.unary()?;
            return finite(base.powf(exponent));
        }
        Some(base)
    }

    fn atom(&mut self) -> Option<f64> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return None;
        }
        let value = match self.peek().cloned() {
            Some(Token::Number(value)) => {
                self.at += 1;
                value
            }
            Some(Token::Open) => {
                self.at += 1;
                let inner = self.expression()?;
                if self.peek() != Some(&Token::Close) {
                    return None;
                }
                self.at += 1;
                inner
            }
            // A word, an operator, a stray `)`, or nothing at all. `2++` ends
            // here, and so does `(3+4`.
            _ => return None,
        };
        self.depth -= 1;
        Some(value)
    }
}

/// `Some(value)` when it is a real number, `None` for infinity and NaN.
///
/// This is the overflow policy, and it is *reject*, never wrap and never
/// saturate to a number that looks real: `2^10000` is infinity and
/// `(-8)^(1/3)` is NaN, and a row reading `inf` or `NaN` is worse than no row.
/// Wrapping is impossible by construction — every value here is an `f64`, and
/// integers too large to be exact are refused where they are read.
fn finite(value: f64) -> Option<f64> {
    value.is_finite().then_some(value)
}

/// `value` as an integer, or `None` if it is fractional or too large to be exact.
fn to_integer(value: f64) -> Option<i64> {
    let limit = MAX_EXACT_INTEGER as f64;
    if !value.is_finite() || value.fract() != 0.0 || value.abs() > limit {
        return None;
    }
    Some(value as i64)
}

// ─── Rendering ───────────────────────────────────────────────────────────────

/// Beyond these magnitudes, plain decimal stops helping.
///
/// The bounds are JavaScript's, from `Number.prototype.toString`: it is the
/// convention every user of a calculator has already been trained on, and the
/// lower bound is not cosmetic — a small value rendered as fixed decimals rounds
/// to `0`, which is a wrong answer rather than an ugly one.
const SCIENTIFIC_ABOVE: f64 = 1e21;
const SCIENTIFIC_BELOW: f64 = 1e-6;

/// The digits `copy` renders, three below `f64`'s round-trip budget
/// (`DBL_DIG` = 15) and equal to [`scrub`]'s own threshold.
///
/// **Why not 15.** `DBL_DIG` is the point where an `f64` stops round-tripping —
/// it is not the point where it stops showing its binary representation. On
/// additive money the noise arrives well above it: `82.42-91.82` *shows* `-9.4`
/// and at 15 digits *copied* `-9.39999999999999`, so the clipboard got a number
/// the user never saw, and it surfaced later in a spreadsheet where it was blamed
/// on the spreadsheet. Measured over 40,000 generated 2–8-term two-decimal chains
/// (`the_row_and_the_clipboard_never_disagree_about_the_number`): **2.92% of
/// copies were not the exact decimal answer at 15 digits, 0.0025% at 12** — and
/// every case left is a near-total cancellation, answer under ten cents, which is
/// the class below. Eleven digits reaches 0.000% and 12 is still chosen, because
/// 12 is already the threshold [`scrub`] rounds at — so the two budgets in this
/// file no longer disagree about where an `f64`'s digits stop being the user's.
///
/// **Cost.** `1/3` copies `0.333333333333` rather than `0.333333333333333` —
/// three fewer digits of a value that is irrational anyway.
///
/// **This is a mitigation, not a fix, and must not be described as one.** It does
/// nothing for the case where cancellation leaves only noise: `542.44-36.17-506.27`
/// is exactly zero and still answers `5.684342e-14`, because there the noise *is*
/// the value and no digit budget can distinguish it from a small real answer —
/// `1/1000000000` is also tiny and is also correct. Decision D8 is the argument in
/// full: the renderer sees only the result, and the information about how much of
/// it is noise was destroyed during evaluation, so this class of defect is
/// unfixable here at any digit count. `an_exact_total_minus_its_own_parts_answers_zero`
/// records the requirement as an `#[ignore]`d test; exact arithmetic (D8 step 3)
/// is what closes it.
const COPY_DIGITS: i32 = 12;

/// What a row can show without wrapping.
const DISPLAY_DIGITS: i32 = 10;

/// `(display, copy)` for a plain number. Crate-visible because `answers/` renders its
/// arithmetic through it: two renderers would be two opinions about where a digit stops being
/// the user's (see [`COPY_DIGITS`]).
pub(crate) fn render_number(value: f64) -> (String, String) {
    if needs_scientific(value) {
        return (scientific(value, 6), format!("{value:e}"));
    }
    (
        group(&significant(value, DISPLAY_DIGITS)),
        significant(value, COPY_DIGITS),
    )
}

/// `(display, copy)` for a converted measurement.
///
/// Two things differ from [`render_number`], and both come from the conversion
/// factors. The value is scrubbed first, because no factor in [`UNITS`] is known
/// to more than nine significant digits, so digits beyond twelve are artefacts of
/// the division rather than measurements — `1 in in cm` is exactly 2.54, and
/// unscrubbed it renders 2.5399999999999996. And the display is four decimal
/// places rather than ten significant digits, because that is the precision a
/// conversion is read at: `1.6093 km` is a mile and `1.609344 km` is a citation.
fn render_measure(value: f64) -> (String, String) {
    let value = scrub(value);
    if needs_scientific(value) {
        return (scientific(value, 6), format!("{value:e}"));
    }
    let rounded = trim(&format!("{value:.4}"));
    // Four decimal places round a small conversion to `0`. Falling back to
    // significant digits is the difference between `0.000001 km` and a lie.
    let display = if rounded == "0" && value != 0.0 {
        significant(value, 6)
    } else {
        rounded
    };
    (group(&display), significant(value, COPY_DIGITS))
}

/// `value` for use inside an explanation, where it is the user's own number being
/// read back rather than an answer.
fn show(value: f64) -> String {
    group(&significant(value, DISPLAY_DIGITS))
}

fn needs_scientific(value: f64) -> bool {
    value != 0.0 && (value.abs() >= SCIENTIFIC_ABOVE || value.abs() < SCIENTIFIC_BELOW)
}

/// Round away everything below the twelfth significant digit.
///
/// Only [`render_measure`] uses this. Arithmetic deliberately does not: `1/3` is
/// a third to every digit an `f64` has, and rounding it would be discarding the
/// user's precision rather than the machine's noise.
fn scrub(value: f64) -> f64 {
    if value == 0.0 || !value.is_finite() {
        return value;
    }
    let exponent = value.abs().log10().floor();
    if !(-290.0..=290.0).contains(&exponent) {
        return value;
    }
    let scale = 10f64.powf(11.0 - exponent);
    let scaled = value * scale;
    if !scaled.is_finite() {
        return value;
    }
    scaled.round() / scale
}

/// `value` with at most `digits` significant digits and no trailing zeros.
///
/// Integer digits are never rounded away: a value of 2^64 renders all twenty of
/// its digits even though `digits` is ten, because rounding the *integer* part
/// would change the answer rather than shorten it.
pub(crate) fn significant(value: f64, digits: i32) -> String {
    if value == 0.0 {
        return "0".to_owned();
    }
    let exponent = value.abs().log10().floor() as i32;
    let places = (digits - 1 - exponent).clamp(0, 17) as usize;
    trim(&format!("{value:.places$}"))
}

fn scientific(value: f64, places: usize) -> String {
    let rendered = format!("{value:.places$e}");
    match rendered.split_once('e') {
        Some((mantissa, exponent)) => format!("{}e{exponent}", trim(mantissa)),
        None => trim(&rendered),
    }
}

/// Drop a trailing `.000…`, and never return `-0`.
///
/// `-0` is what a temperature conversion produces when the answer is zero and the
/// arithmetic got there from below: `32f in c` is 0 °C, not −0 °C.
fn trim(rendered: &str) -> String {
    let trimmed = if rendered.contains('.') {
        rendered.trim_end_matches('0').trim_end_matches('.')
    } else {
        rendered
    };
    match trimmed {
        "" | "-" | "-0" => "0".to_owned(),
        other => other.to_owned(),
    }
}

/// Insert thousands separators into the integer part of an already-rendered
/// number.
///
/// Only `display` is grouped. `copy` is not, because a grouped number pasted into
/// a spreadsheet cell, a JSON body or a code literal is text rather than a
/// number — which is the whole reason `display` and `copy` are two fields.
pub(crate) fn group(rendered: &str) -> String {
    let (sign, rest) = match rendered.strip_prefix('-') {
        Some(rest) => ("-", rest),
        None => ("", rendered),
    };
    let (integer, fraction) = match rest.split_once('.') {
        Some((integer, fraction)) => (integer, Some(fraction)),
        None => (rest, None),
    };

    let mut grouped = String::with_capacity(rest.len() + rest.len() / 3 + 1);
    for (i, c) in integer.chars().enumerate() {
        if i > 0 && (integer.len() - i) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(c);
    }

    match fraction {
        Some(fraction) => format!("{sign}{grouped}.{fraction}"),
        None => format!("{sign}{grouped}"),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// **The deliverable.** Every string a launcher really sees that must produce
    /// no calculator row.
    ///
    /// The list is grouped by what the user was actually doing, not by which gate
    /// catches the string, because the gates are redundant on purpose and a
    /// string moving from one to another is not a regression. What *is* a
    /// regression is any of these growing a row in the list: that is a user typing
    /// `Screen Time` and being handed a number.
    ///
    /// Crate-visible because `answers/` runs every one of these through its router too:
    /// wrapping this module in more grammars must not turn a refusal here into a row there,
    /// and the two entries the router does answer are named there with the grammar that
    /// claims them.
    pub(crate) static NEVER_A_CALCULATION: &[&str] = &[
        // ── Applications. The reason this list exists. ──
        "Safari",
        "Screen Time",
        "FaceTime",
        "Notes",
        "Xcode",
        "Mail",
        "Music",
        "Terminal",
        "Slack",
        "Figma",
        "System Preferences",
        "Activity Monitor",
        "1password",
        "1Password",
        "iPhone 15 Pro",
        // ── Searches. ──
        "prod deploy token",
        "slack webhook url",
        "todo",
        "TODO: fix the flaky test",
        "calc",
        "convert",
        "sum",
        "average of",
        "git rebase --onto main",
        "--help",
        "tomorrow",
        "Python 3.12",
        "top 10 songs",
        "chapter 7",
        "catch 22",
        "50/50 chance",
        "2 apples + 3 oranges",
        // ── Words the module knows, with nothing to compute. ──
        "e",
        "pi",
        "x",
        "in",
        "to",
        "of",
        "hex",
        "kg",
        "min",
        "lb in kg",
        // ── Operators with no operands. ──
        "-",
        "+",
        "*",
        "/",
        "^",
        "%",
        "()",
        "",
        "   ",
        // ── Near-misses: digits and operators, and still not a sum. ──
        "3 of clubs",
        "version 2.0",
        "v1.2.3",
        "1-800-FLOWERS",
        "1-800-555-1234",
        "415-555-0100",
        "555-0100",
        "+1-415-555-0100",
        "+44-20-7946-0958",
        "2024-2025",
        "1999-2000",
        "94103-1234",
        "2026-09-17 - 1",
        "192.168.1.1 + 1",
        "v1.2.3 + 1",
        "2026-09-17",
        "2026-09-17T10:30:00Z",
        "9/17/2026",
        "192.168.1.1",
        "10.0.0.1",
        "255.255.255.0",
        "1.2.3",
        "#ff00aa",
        "#1e40af",
        "https://example.com/2",
        "12:30",
        "9:41",
        // ── A number on its own is a search, not a calculation. ──
        "42",
        "007",
        "2026",
        "3.14",
        "1,000",
        "-5",
        "+5",
        "0",
        "5 kg",
        "1kg",
        "2gb",
        "f1",
        // ── Malformed arithmetic: an answer would have to be invented. ──
        "2++",
        "2 + ",
        "(3+4",
        "3+4)",
        "2//3",
        "10/0",
        "10%0",
        "100%",
        "%50",
        "2+2=4",
        "1 + 1 = ?",
        "$100 + $20",
        "1e3",
        "0x",
        "0xgg",
        "0xffffffffffffffff",
        // ── Unicode digits are not digits. ──
        "٢+٢",
        "２＋２",
        // ── Out of scope, and saying nothing beats guessing. ──
        "100 usd in eur",
        "1kg in dollars",
        "today + 30 days",
        "1kg in cm",
        "1.5 in hex",
    ];

    /// The other half of the deliverable: `(query, expected display)`, asserted
    /// exactly. A change to the renderer shows up here as a diff rather than as a
    /// user noticing their answer looks different.
    static ALWAYS_A_CALCULATION: &[(&str, &str)] = &[
        // ── Arithmetic. ──
        ("2+2", "4"),
        ("2 + 2", "4"),
        ("10-3", "7"),
        ("6*7", "42"),
        ("2×3", "6"),
        ("10/4", "2.5"),
        ("10 % 3", "1"),
        ("7%4", "3"),
        ("2^10", "1,024"),
        ("(3+4)*2^3", "56"),
        ("2 * (3 + 4) - 1", "13"),
        ("-5+3", "-2"),
        ("-(2+3)", "-5"),
        ("2+3*4", "14"),
        ("(2+3)*4", "20"),
        ("2^3^2", "512"),
        ("-2^2", "-4"),
        ("2^-2", "0.25"),
        ("10/4/2", "1.25"),
        (".5+.5", "1"),
        ("1,234+1", "1,235"),
        ("1,234,567+1", "1,234,568"),
        ("1/3", "0.3333333333"),
        ("100/3", "33.33333333"),
        ("0.1+0.2", "0.3"),
        ("2^0.5", "1.414213562"),
        ("0xff+1", "256"),
        ("0b1011*2", "22"),
        // ── Percentages. ──
        ("15% of 340", "51"),
        ("25% of 80", "20"),
        ("15 percent of 340", "51"),
        ("340 + 15%", "391"),
        ("340 - 15%", "289"),
        ("20% off 50", "40"),
        ("120 as % of 400", "30%"),
        ("120 as a % of 400", "30%"),
        ("1 as % of 3", "33.33333333%"),
        // ── Number bases. ──
        ("0xff", "255"),
        ("0b1011", "11"),
        ("0o17", "15"),
        ("255 in hex", "0xff"),
        ("255 in binary", "0b11111111"),
        ("255 in octal", "0o377"),
        ("1024 to hex", "0x400"),
        ("0xff in binary", "0b11111111"),
        ("2^10 in hex", "0x400"),
        // ── Unit conversions. ──
        ("1.2kg in lb", "2.6455 lb"),
        ("1 kg in g", "1,000 g"),
        ("16 oz in lb", "1 lb"),
        ("100c in f", "212 °F"),
        ("100°c in °f", "212 °F"),
        ("32f in c", "0 °C"),
        ("0c in k", "273.15 K"),
        ("-40 c in f", "-40 °F"),
        ("1GB in MB", "1,000 MB"),
        ("1 tb in gb", "1,000 GB"),
        ("1024 kib in mib", "1 MiB"),
        ("90min in h", "1.5 h"),
        ("2 h in min", "120 min"),
        ("1 day in hours", "24 h"),
        ("1 yr in days", "365.25 d"),
        ("1 ms in s", "0.001 s"),
        ("1 mile in km", "1.6093 km"),
        ("5 ft in m", "1.524 m"),
        ("1 in in cm", "2.54 cm"),
        ("12 in in cm", "30.48 cm"),
        ("100 cm in in", "39.3701 in"),
        ("1 mm in km", "0.000001 km"),
        ("2*3 kg in g", "6,000 g"),
        ("1kg -> lb", "2.2046 lb"),
        // ── Volume, speed and area, appended for `answers/`. ──
        ("1 cup in ml", "236.5882 mL"),
        ("1 gal in l", "3.7854 L"),
        ("2 litres in pints", "4.2268 pt"),
        ("3 tsp in tbsp", "1 tbsp"),
        ("100 km/h in mph", "62.1371 mph"),
        ("60 mph to km/h", "96.5606 km/h"),
        ("10 m/s in kph", "36 km/h"),
        ("20 knots in km/h", "37.04 km/h"),
        ("1 acre in sqm", "4,046.8564 sqm"),
        ("1 ha in acres", "2.4711 acre"),
        ("1 sqmi in sqkm", "2.59 sqkm"),
        ("70 F to C", "21.1111 °C"),
    ];

    // ── The two corpora ──────────────────────────────────────────────────

    #[test]
    fn every_string_in_the_negative_corpus_is_not_a_calculation() {
        // The one test this module exists for. A `Some` here is a user typing an
        // app name and being handed a number instead of their app.
        for query in NEVER_A_CALCULATION {
            assert_eq!(
                evaluate(query),
                None,
                "{query:?} was claimed as a calculation"
            );
        }
    }

    #[test]
    fn every_string_in_the_positive_corpus_produces_exactly_the_expected_display() {
        for (query, expected) in ALWAYS_A_CALCULATION {
            let result = evaluate(query).unwrap_or_else(|| panic!("{query:?} produced no row"));
            assert_eq!(&result.display, expected, "{query:?}");
        }
    }

    #[test]
    fn both_corpora_are_large_enough_to_be_corpora() {
        // The sizes are the point. A calculator with six negative examples has
        // not been tested against a launcher; it has been tested against a
        // calculator.
        assert!(
            NEVER_A_CALCULATION.len() >= 60,
            "{} negative examples",
            NEVER_A_CALCULATION.len()
        );
        assert!(
            ALWAYS_A_CALCULATION.len() >= 40,
            "{} positive examples",
            ALWAYS_A_CALCULATION.len()
        );
    }

    #[test]
    fn no_string_is_in_both_corpora_and_neither_repeats_itself() {
        // A duplicate is a row nobody re-reads; a string in both corpora is a
        // test suite that passes whatever the code does.
        let mut all: Vec<&str> = NEVER_A_CALCULATION.to_vec();
        all.extend(ALWAYS_A_CALCULATION.iter().map(|(query, _)| *query));
        let mut sorted = all.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), all.len(), "a query appears twice");
    }

    // ── The gates ────────────────────────────────────────────────────────

    #[test]
    fn a_query_of_only_letters_and_spaces_is_never_a_calculation() {
        // The chief gate. Without it every app name is a candidate, and the
        // launcher's most common query — a name — competes with a number.
        for query in [
            "Safari",
            "Screen Time",
            "FaceTime",
            "Notes",
            "Xcode",
            "e",
            "pi",
            "x",
            "kg in lb",
            "hex to binary",
            "percent of",
        ] {
            assert_eq!(evaluate(query), None, "{query:?}");
        }
    }

    #[test]
    fn every_shape_in_the_table_rejects_its_own_example() {
        // A shape row whose example nothing exercises is a rule with no evidence
        // behind it, and the next reader cannot tell whether it still matters.
        for (name, example, looks_like) in SHAPES {
            assert!(looks_like(example), "{name}: {example:?} no longer matches");
            assert!(
                NEVER_A_CALCULATION.contains(example),
                "{name}: {example:?} is not in the negative corpus"
            );
        }
    }

    #[test]
    fn a_phone_number_is_refused_and_a_subtraction_written_with_spaces_is_not() {
        // The shapes refuse the tight, unspaced forms a phone number and a year range take.
        // What they must not do is take subtraction away: a spaced one, a short one and a
        // signed one all still answer.
        for query in ["415-555-0100", "555-0100", "+1-415-555-0100", "2024-2025"] {
            assert_eq!(evaluate(query), None, "{query:?}");
        }
        // A tight subtraction of two four-digit numbers is still a subtraction — `2500-1200` is not
        // a phone number and not a run of years (the re-check, 2026-10-27).
        for (query, expected) in [
            ("2024 - 2025", "-1"),
            ("10-3", "7"),
            ("+5-3", "2"),
            ("100-25", "75"),
            ("2500-1200", "1,300"),
            ("1000-2500", "-1,500"),
            ("2025-2024", "1"),
        ] {
            assert_eq!(evaluate(query).map(|r| r.display), Some(expected.to_owned()), "{query:?}");
        }
    }

    #[test]
    fn a_bare_number_is_a_search_and_a_signed_number_is_too() {
        // A row that restates the query is worse than no row: it occupies a slot
        // in a list the user is reading to find something else.
        for query in ["42", "3.14", "1,000", "-5", "+5", "0", "007"] {
            assert_eq!(evaluate(query), None, "{query:?}");
        }
        // But the moment there is an operation, there is an answer.
        assert!(evaluate("-5+1").is_some());
    }

    #[test]
    fn an_unknown_word_next_to_a_number_refuses_the_whole_query() {
        // `1password` evaluating to 1 is the bug this module was written not to
        // have. So is `version 2.0` evaluating to 2.
        for query in [
            "1password",
            "version 2.0",
            "3 of clubs",
            "2 apples + 3 oranges",
            "1-800-FLOWERS",
            "100 usd in eur",
            "today + 30 days",
        ] {
            assert_eq!(evaluate(query), None, "{query:?}");
        }
    }

    #[test]
    fn currency_is_refused_rather_than_guessed_at() {
        // Deliberately out of scope (see the module docs): a rate needs a network
        // call, and a silently week-old rate is a wrong answer rather than a
        // missing one.
        for query in ["100 usd in eur", "1kg in dollars", "50 gbp to usd"] {
            assert_eq!(evaluate(query), None, "{query:?}");
        }
    }

    // ── No panics, ever ──────────────────────────────────────────────────

    #[test]
    fn an_input_far_larger_than_any_query_is_refused_without_being_parsed() {
        // The bound that makes everything below it safe. A clipboard manager is
        // handed multi-megabyte pastes, and this is the first thing to see one.
        assert_eq!(evaluate(&"1+".repeat(10_000)), None);
        assert_eq!(evaluate(&"9".repeat(10_000)), None);
        assert_eq!(evaluate(&format!("{}1{}", "(".repeat(10_000), ")".repeat(10_000))), None);
        assert_eq!(evaluate(&"a".repeat(10_000)), None);
    }

    #[test]
    fn nesting_deeper_than_the_parser_allows_is_refused_rather_than_overflowing() {
        // Within the byte cap, so gate 1 does not catch it — this is the depth
        // guard itself being exercised.
        let deep = format!("{}1{}", "(".repeat(70), ")".repeat(70));
        assert!(deep.len() <= MAX_QUERY_BYTES * 2);
        assert_eq!(evaluate(&deep), None);
        // And nesting the parser does allow still works.
        assert_eq!(
            evaluate(&format!("{}1+1{}", "(".repeat(30), ")".repeat(30)))
                .map(|r| r.display),
            Some("2".to_owned())
        );
    }

    #[test]
    fn division_and_modulo_by_zero_produce_no_row() {
        for query in ["10/0", "10%0", "1/(2-2)", "0/0", "5/0.0"] {
            assert_eq!(evaluate(query), None, "{query:?}");
        }
    }

    #[test]
    fn an_overflowing_or_undefined_power_produces_no_row_rather_than_inf_or_nan() {
        // The overflow policy: reject. A row reading `inf` or `NaN` is worse than
        // no row, and an `f64` cannot wrap.
        for query in ["2^10000", "10^400", "(-8)^0.5", "0^-1"] {
            assert_eq!(evaluate(query), None, "{query:?}");
        }
    }

    #[test]
    fn an_integer_too_large_to_be_exact_is_refused_rather_than_truncated() {
        // 2^53 is the last integer an `f64` holds without losing a digit.
        // Answering `0xffffffffffffffff` would print a confidently wrong number.
        assert_eq!(evaluate("0xffffffffffffffff"), None);
        assert_eq!(evaluate("2^64 in hex"), None);
        // One below the limit still converts.
        assert_eq!(
            evaluate("0x20000000000000").map(|r| r.display),
            Some("9,007,199,254,740,992".to_owned())
        );
    }

    #[test]
    fn unbalanced_parentheses_and_dangling_operators_are_refused() {
        for query in [
            "(3+4", "3+4)", "2++", "2 + ", "* 3", "2**3", "2//3", "()", "(())", "2^", "^2", "2 3",
        ] {
            assert_eq!(evaluate(query), None, "{query:?}");
        }
    }

    #[test]
    fn unicode_digits_are_not_numbers() {
        // Gate 2 asks for an ASCII digit specifically. An Arabic-Indic or
        // fullwidth digit is a search — probably for a filename.
        for query in ["٢+٢", "２＋２", "①+①", "٥ kg in lb"] {
            assert_eq!(evaluate(query), None, "{query:?}");
        }
    }

    #[test]
    fn no_string_over_the_grammar_s_own_alphabet_can_panic_or_answer_nan() {
        // The gates and the parser are the only things between a launcher
        // keystroke and this module, and a panic inside a Tauri command takes the
        // panel with it. Twenty thousand deterministic strings drawn from exactly
        // the characters the scanners branch on — the digits, the separators, the
        // base markers, the unit letters, `°`, and the two characters the shape
        // table looks for — which is where an index or a slicing bug hides.
        //
        // The second assertion is the one that catches a subtler regression: an
        // arithmetic path that forgets to call `finite` produces a row reading
        // `NaN` or `inf`, which is a wrong answer wearing an answer's clothes.
        const ALPHABET: &[char] = &[
            '0', '1', '9', '.', ',', '+', '-', '*', '/', '%', '^', '(', ')', 'x', 'b', 'o', 'e',
            'k', 'g', 'm', 'i', 'n', 'f', 'c', '°', ' ', '#', ':',
        ];
        let mut state: u64 = 0x2026_0917;
        let mut next = || {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            ALPHABET[(state >> 33) as usize % ALPHABET.len()]
        };

        for length in 0..40 {
            for _ in 0..500 {
                let text: String = (0..length).map(|_| next()).collect();
                let Some(result) = evaluate(&text) else {
                    continue;
                };
                assert!(!result.display.is_empty(), "{text:?} produced an empty row");
                assert!(!result.copy.is_empty(), "{text:?} produced an empty copy");
                for field in [&result.display, &result.copy, &result.explanation] {
                    assert!(
                        !field.contains("NaN") && !field.contains("inf"),
                        "{text:?} produced {field:?}"
                    );
                }
            }
        }
    }

    // ── display versus copy ──────────────────────────────────────────────

    #[test]
    fn the_row_rounds_and_the_copy_does_not() {
        // The reason these are two fields. A row is one line; a paste into a
        // spreadsheet must not be silently truncated to what fitted.
        //
        // The copy is twelve significant digits and not fifteen since D8. Fifteen
        // is where an `f64` stops round-tripping, which is not where it stops
        // showing its binary representation: at fifteen, `82.42-91.82` showed
        // `-9.4` and copied `-9.39999999999999`. A third is what that costs —
        // `0.333333333333` rather than `0.333333333333333`, three fewer digits of
        // a value that is irrational anyway — and the relationship this test is
        // really about is unchanged: the copy still carries more of the answer
        // than the row does.
        let third = evaluate("1/3").expect("1/3 is a calculation");
        assert_eq!(third.display, "0.3333333333");
        assert_eq!(third.copy, "0.333333333333");
        assert!(third.copy.len() > third.display.len());
    }

    #[test]
    fn float_noise_is_not_copied_either() {
        // `0.1+0.2` is 0.30000000000000004 in binary, so a copy rendered at 16 or
        // 17 digits would hand the user the machine's number instead of theirs.
        //
        // This input was the whole of that claim until D8, and it is why the
        // clipboard defect survived 42 tests: `0.1+0.2` is clean at fifteen digits
        // as well, so nothing here could fail when the noise arrived two digits
        // earlier on money. One input is an example, not a property —
        // `the_row_and_the_clipboard_never_disagree_about_the_number` is the
        // property.
        let sum = evaluate("0.1+0.2").expect("a calculation");
        assert_eq!(sum.display, "0.3");
        assert_eq!(sum.copy, "0.3");
    }

    #[test]
    fn the_row_and_the_clipboard_never_disagree_about_the_number() {
        // `display` and `copy` are rendered from the same `f64` at two digit
        // budgets, and a copy budget above the noise floor lets the clipboard
        // carry a number the row never showed: at fifteen digits `82.42-91.82`
        // showed `-9.4` and copied `-9.39999999999999`. The user cannot see the
        // defect — it surfaces a day later in a spreadsheet, where it gets blamed
        // on the spreadsheet.
        //
        // Additive two-decimal chains are the corpus because that is where the
        // defect lives: prices, typed by hand. Deterministic by construction —
        // a fixed LCG, no `rand` dependency — so a failure names one query and
        // stays reproducible. At fifteen digits 2.92% of these chains disagree and
        // this test fails on the first of them; at twelve it passes.
        //
        // The comparison is numeric but *exact*. Not textual, because `-9.4` and
        // `-9.40` are the same number and this test must not care about the
        // spelling; not tolerant, because the entire defect is a disagreement in
        // the twelfth-to-fifteenth digit that any epsilon would wave through.
        //
        // Chains whose exact answer is under ten cents are skipped, and that is a
        // stated exclusion rather than corpus-tuning: there the terms are five
        // orders of magnitude larger than the answer, so `f64`'s absolute noise
        // (~1e-13) reaches the twelfth significant digit whatever the budget is.
        // Over 200,000 chains every surviving disagreement was one of those — six
        // of them, largest answer eight cents. That is the cancellation case, and
        // its limiting case, an answer of exactly zero, is
        // `an_exact_total_minus_its_own_parts_answers_zero`. D8 is the argument for
        // why neither is fixable in the renderer at any digit count.
        let mut state: u64 = 0x2026_0923;
        let mut next = |bound: u64| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (state >> 33) % bound
        };
        // Cents in, `123.45` out — the shape a user types a price in.
        let money = |cents: i64| format!("{}.{:02}", cents / 100, cents % 100);

        let mut checked = 0usize;
        for _ in 0..40_000 {
            let terms = 2 + next(7);
            let mut exact_cents = 1 + next(99_999) as i64;
            let mut query = money(exact_cents);
            for _ in 1..terms {
                let term = 1 + next(99_999) as i64;
                let plus = next(2) == 0;
                query.push(if plus { '+' } else { '-' });
                query.push_str(&money(term));
                exact_cents += if plus { term } else { -term };
            }
            // The cancellation region, excluded above.
            if exact_cents.abs() < 10 {
                continue;
            }

            let result = evaluate(&query).unwrap_or_else(|| panic!("{query} produced no row"));
            let shown: f64 = result
                .display
                .replace(',', "")
                .parse()
                .unwrap_or_else(|_| panic!("{query} showed {:?}, which is not a number", result.display));
            let copied: f64 = result
                .copy
                .parse()
                .unwrap_or_else(|_| panic!("{query} copied {:?}, which is not a number", result.copy));
            assert_eq!(
                shown, copied,
                "{query} shows {:?} and copies {:?}",
                result.display, result.copy
            );
            checked += 1;
        }
        // A generator that produced nothing, or a skip rule that swallowed the
        // corpus, would pass every assertion above without testing anything.
        assert!(checked > 39_000, "only {checked} of 40,000 chains were checked");
    }

    /// **This test fails, and that is the point.** Run it on purpose:
    /// `cargo test -- --ignored an_exact_total_minus_its_own_parts_answers_zero`
    ///
    /// Ignored rather than deleted, following `reveal_activates_finder`: an ignored
    /// test with a reason is a recorded requirement, and a deleted one is a
    /// forgotten one. It is the specification of D8 step 3 — the migration of this
    /// module's arithmetic to `rust_decimal` — and it is expected to go green on
    /// the commit that lands it, at which point the `#[ignore]` comes off.
    ///
    /// Dropping `COPY_DIGITS` to twelve does not help here and was never meant to:
    /// when cancellation leaves only noise, the noise *is* the value, and no digit
    /// budget can tell it from a small real answer — `1/1000000000` is tiny too,
    /// and correct. D8's prototyped snap-to-zero fixed 100% of these and
    /// false-zeroed that division, which is the worse failure: Android's calculator
    /// may show `0.0000…` for a true zero but never `0` for a nonzero value.
    #[test]
    #[ignore = "fails until the arithmetic is exact — D8 step 3, the rust_decimal migration"]
    fn an_exact_total_minus_its_own_parts_answers_zero() {
        // "Do these three receipts add up?" is the query, and it needs no currency
        // keyword, no unit and no percent to reach this module:
        // `542.44-36.17-506.27` is exactly zero and answers `5.684342e-14`.
        //
        // The total is built *from* the parts in integer cents, so every query here
        // is exactly zero by construction and there is no rounding question about
        // what the right answer is. Scientific notation is what makes it
        // unmissable rather than merely wrong: it renders `5.684342e-14` at the
        // same size as a real answer. GNOME Calculator has the identical bug with
        // MPFR at 585 orders of magnitude smaller and it is just as visible
        // (issue !539, unanswered since 2026-07-02) — more precision moves the
        // exponent, only exactness removes it.
        let mut state: u64 = 0x2026_0923;
        let mut next = |bound: u64| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (state >> 33) % bound
        };
        let money = |cents: i64| format!("{}.{:02}", cents / 100, cents % 100);

        let mut noisy: Vec<String> = Vec::new();
        let total_queries = 1_500usize;
        for _ in 0..total_queries {
            let parts: Vec<i64> = (0..2 + next(5)).map(|_| 1 + next(99_999) as i64).collect();
            let mut query = money(parts.iter().sum());
            for part in &parts {
                query.push('-');
                query.push_str(&money(*part));
            }

            let result = evaluate(&query).unwrap_or_else(|| panic!("{query} produced no row"));
            if result.display != "0" || result.copy != "0" {
                noisy.push(format!(
                    "{query} shows {:?} and copies {:?}",
                    result.display, result.copy
                ));
            }
        }
        assert!(
            noisy.is_empty(),
            "{} of {total_queries} reconciliations answered noise instead of 0, e.g.\n  {}",
            noisy.len(),
            noisy.iter().take(5).cloned().collect::<Vec<_>>().join("\n  ")
        );
    }

    #[test]
    fn thousands_separators_are_read_but_never_written_into_the_copy() {
        // A grouped number pasted into a spreadsheet cell or a JSON body is text,
        // not a number.
        let result = evaluate("1,234+1,000").expect("a calculation");
        assert_eq!(result.display, "2,234");
        assert_eq!(result.copy, "2234");
    }

    #[test]
    fn a_conversion_copies_the_number_without_its_unit() {
        // The unit is already on the row the user just read. What goes into a
        // spreadsheet cell or a code literal is the number, and `2.6455 lb`
        // pasted there is a syntax error.
        let result = evaluate("1.2kg in lb").expect("a conversion");
        assert_eq!(result.display, "2.6455 lb");
        assert_eq!(result.copy, "2.64554714622");
        assert_eq!(result.explanation, "kg → lb");
    }

    #[test]
    fn very_large_and_very_small_answers_switch_to_scientific_notation() {
        // JavaScript's thresholds, because they are the ones every user of a
        // calculator has already been trained on. The lower bound is not
        // cosmetic: fixed decimals would render 2^-30 as `0`.
        assert_eq!(evaluate("10^22").map(|r| r.display), Some("1e22".to_owned()));
        assert_eq!(evaluate("2^-30").map(|r| r.display), Some("9.313226e-10".to_owned()));
        let tiny = evaluate("2^-30").expect("a calculation");
        assert_eq!(tiny.copy, "9.313225746154785e-10");
        // And just inside the bound, plain digits with separators.
        assert_eq!(evaluate("2^64").map(|r| r.display), Some("18,446,744,073,709,551,616".to_owned()));
    }

    // ── Arithmetic behaviour ─────────────────────────────────────────────

    #[test]
    fn exponentiation_is_right_associative_and_outranks_unary_minus() {
        // Both are the conventions of every spreadsheet and textbook, and both
        // are what a naive left-folding parser gets backwards — producing 64
        // for `2^3^2` and 4 for `-2^2`.
        assert_eq!(evaluate("2^3^2").map(|r| r.display), Some("512".to_owned()));
        assert_eq!(evaluate("-2^2").map(|r| r.display), Some("-4".to_owned()));
        assert_eq!(evaluate("2^-2").map(|r| r.display), Some("0.25".to_owned()));
    }

    #[test]
    fn percent_is_modulo_between_numbers_and_a_percentage_at_the_end() {
        // The overload that has to be resolved positionally. `340 + 15%` is 391,
        // not 340.15 — reading the `%` as "one hundredth" is the classic bug.
        assert_eq!(evaluate("10 % 3").map(|r| r.display), Some("1".to_owned()));
        assert_eq!(evaluate("340 + 15%").map(|r| r.display), Some("391".to_owned()));
        assert_eq!(evaluate("-10 % 3").map(|r| r.display), Some("-1".to_owned()));
        // Last operator outside parentheses, so the base is the whole difference.
        assert_eq!(evaluate("10 - 3 - 5%").map(|r| r.display), Some("6.65".to_owned()));
    }

    #[test]
    fn a_thousands_separator_must_be_followed_by_exactly_three_digits() {
        // Otherwise `12345,678` reads as 12345678 and a typo becomes an answer.
        assert_eq!(evaluate("1,234+1").map(|r| r.display), Some("1,235".to_owned()));
        assert_eq!(evaluate("12345,678+1"), None);
        assert_eq!(evaluate("1,23+1"), None);
        assert_eq!(evaluate("1,2345+1"), None);
    }

    // ── Conversions ──────────────────────────────────────────────────────

    #[test]
    fn the_separator_is_the_last_one_so_inches_survive_being_spelled_in() {
        // `in` is both the separator and the alias for an inch. Splitting on the
        // first occurrence makes `12 in in cm` unanswerable.
        assert_eq!(evaluate("12 in in cm").map(|r| r.display), Some("30.48 cm".to_owned()));
        assert_eq!(evaluate("100 cm in in").map(|r| r.display), Some("39.3701 in".to_owned()));
    }

    #[test]
    fn temperature_is_not_a_bare_multiplication() {
        // 0 °C and 0 °F are not the same temperature, and a table of plain
        // multipliers answers `100c in f` with 55.6 — plausible and wrong.
        assert_eq!(evaluate("0c in f").map(|r| r.display), Some("32 °F".to_owned()));
        assert_eq!(evaluate("212f in c").map(|r| r.display), Some("100 °C".to_owned()));
        assert_eq!(evaluate("0k in c").map(|r| r.display), Some("-273.15 °C".to_owned()));
        assert_eq!(evaluate("-40f in c").map(|r| r.display), Some("-40 °C".to_owned()));
    }

    #[test]
    fn a_speed_written_with_a_slash_is_one_unit_and_a_slash_elsewhere_is_still_division() {
        // `km/h` is how a speed is written, and the tokenizer reads `/` as division. Joining
        // the spelling first must not reach past a whole token: `km/s` is not `k` + `mps`,
        // `5km/hours` is not a speed, and `10/2` is still five.
        assert_eq!(evaluate("100 km/h in mph").map(|r| r.display), Some("62.1371 mph".to_owned()));
        assert_eq!(evaluate("100km/h in m/s").map(|r| r.display), Some("27.7778 m/s".to_owned()));
        assert_eq!(evaluate("1 km/s in mph"), None);
        assert_eq!(evaluate("5km/hours in mph"), None);
        assert_eq!(evaluate("10/2").map(|r| r.display), Some("5".to_owned()));
        assert_eq!(join_compound_units("60 km/h to m/s"), "60 kph to mps");
        assert_eq!(join_compound_units("1 km/s"), "1 km/s");
    }

    #[test]
    fn value_of_reads_a_bare_number_but_keeps_every_other_gate() {
        // The one gate it drops is "is there anything to compute", because the grammar that
        // calls it is the computation. The others are why `2026-09-17` is not 2000 anywhere.
        assert_eq!(value_of("16"), Some(16.0));
        assert_eq!(value_of("1,000"), Some(1000.0));
        assert_eq!(value_of("2*50"), Some(100.0));
        for refused in ["2026-09-17", "1password", "192.168.1.1", "", "pi", "1-800-555-1234"] {
            assert_eq!(value_of(refused), None, "{refused:?}");
        }
    }

    #[test]
    fn a_conversion_between_dimensions_has_no_answer() {
        // Inventing a number here would be the worst kind of wrong: confident and
        // dimensionally meaningless.
        for query in ["1kg in cm", "1 hour in gb", "100c in km", "1 mb in s"] {
            assert_eq!(evaluate(query), None, "{query:?}");
        }
    }

    #[test]
    fn the_left_hand_side_of_a_conversion_can_be_an_expression() {
        assert_eq!(evaluate("2*3 kg in g").map(|r| r.display), Some("6,000 g".to_owned()));
        assert_eq!(evaluate("(1+1) h in min").map(|r| r.display), Some("120 min".to_owned()));
        assert_eq!(evaluate("2^10 in hex").map(|r| r.display), Some("0x400".to_owned()));
    }

    #[test]
    fn float_noise_is_scrubbed_out_of_conversions_but_not_out_of_arithmetic() {
        // No factor in the table is known to more than nine significant digits,
        // so a conversion's twelfth digit onwards is the division's noise, not a
        // measurement: unscrubbed, `1 in in cm` renders 2.5399999999999996. A
        // third, by contrast, is a third to every digit an `f64` has, and the
        // arithmetic path never rounds the *value* — only the rendering is
        // budgeted.
        //
        // Since D8 dropped `COPY_DIGITS` to twelve, that budget equals [`scrub`]'s
        // own threshold, so the two conversion copies below are clean twice over
        // and no longer single out the scrub: rendering the unscrubbed value at
        // twelve digits would produce the same two strings. The last assertion is
        // therefore the one that still fails if the scrub stops rounding — kept
        // because the mechanism outlives the copy budget's agreement with it, and
        // D8 step 3 deletes `scrub` outright once the arithmetic is exact.
        assert_eq!(evaluate("1 in in cm").map(|r| r.copy), Some("2.54".to_owned()));
        assert_eq!(evaluate("1 m in ft").map(|r| r.copy), Some("3.28083989501".to_owned()));
        assert_eq!(evaluate("1/3").map(|r| r.copy), Some("0.333333333333".to_owned()));
        assert_eq!(scrub(2.539_999_999_999_999_6), 2.54);
    }

    #[test]
    fn every_unit_survives_a_round_trip_through_a_peer() {
        // A mistyped factor or a flipped offset sign produces a unit that converts
        // one way and not back, and a table of thirty-five rows is exactly where
        // one such typo hides. Converting to a *peer* rather than to itself is the
        // point: a self-conversion cancels the factor and would pass whatever the
        // row said.
        //
        // 200 is chosen because it is a real quantity in every dimension here,
        // including a real temperature, and is not a fixed point of any scale
        // (−40 is the one number that survives a broken Fahrenheit row).
        for unit in UNITS {
            let peer = UNITS
                .iter()
                .find(|u| u.dimension == unit.dimension && u.name != unit.name)
                .unwrap_or_else(|| panic!("{:?} has only one unit", unit.dimension));

            let out = format!("200 {} in {}", unit.aliases[0], peer.aliases[0]);
            let there = evaluate(&out).unwrap_or_else(|| panic!("{out} produced no row"));
            assert!(
                there.display.ends_with(peer.name),
                "{out} answered {:?}, which does not name {}",
                there.display,
                peer.name
            );

            // The copy field is fed straight back in, which also asserts that a
            // conversion's answer is a query this module can read.
            let back = format!("{} {} in {}", there.copy, peer.aliases[0], unit.aliases[0]);
            let here = evaluate(&back).unwrap_or_else(|| panic!("{back} produced no row"));
            assert_eq!(here.display, format!("200 {}", unit.name), "{out} then {back}");
        }
    }

    #[test]
    fn no_two_units_share_an_alias() {
        // Two units answering to the same word means one of them is unreachable,
        // and which one depends on table order — a bug that looks like a missing
        // feature.
        let mut seen: Vec<&str> = UNITS.iter().flat_map(|u| u.aliases.iter().copied()).collect();
        let total = seen.len();
        seen.sort_unstable();
        seen.dedup();
        assert_eq!(seen.len(), total, "an alias is claimed by two units");
    }

    #[test]
    fn every_unit_lists_the_lowercase_of_its_own_name_as_an_alias() {
        // Otherwise a unit can be produced as an answer and not accepted as
        // input, so `1 kg in lb` works and pasting `2.2 lb in kg` back does not.
        for unit in UNITS {
            let lower = unit.name.to_ascii_lowercase();
            assert!(
                unit.aliases.contains(&lower.as_str()),
                "{} does not answer to {lower:?}",
                unit.name
            );
            assert!(!unit.aliases.is_empty(), "{} has no aliases", unit.name);
        }
    }

    #[test]
    fn every_alias_is_lowercase_so_the_lookup_can_be() {
        // Matching lowercases the query once; an uppercase letter in the table
        // would make that row silently unreachable.
        for alias in UNITS
            .iter()
            .flat_map(|u| u.aliases.iter())
            .chain(BASES.iter().flat_map(|b| b.aliases.iter()))
            .chain(KEYWORDS.iter())
        {
            assert_eq!(*alias, alias.to_ascii_lowercase(), "{alias:?}");
        }
    }

    #[test]
    fn a_unit_alias_is_never_a_word_the_gates_would_have_to_refuse() {
        // Gate 4 is built from these tables, so an alias that is not in
        // `is_known_word` would refuse its own unit.
        for alias in UNITS.iter().flat_map(|u| u.aliases.iter()) {
            assert!(is_known_word(alias), "{alias:?} is not a known word");
        }
    }

    // ── Bases ────────────────────────────────────────────────────────────

    #[test]
    fn a_base_conversion_can_be_pasted_back_in() {
        // The output prefix has to be one the input accepts, or the answer is a
        // dead end. This is the round trip.
        for (query, expected) in [
            ("255 in hex", "0xff"),
            ("255 in binary", "0b11111111"),
            ("255 in octal", "0o377"),
        ] {
            let out = evaluate(query).unwrap_or_else(|| panic!("{query} produced no row"));
            assert_eq!(out.display, expected);
            assert_eq!(
                evaluate(&out.copy).map(|r| r.display),
                Some("255".to_owned()),
                "{expected} did not read back"
            );
        }
    }

    #[test]
    fn a_non_integer_has_no_representation_in_another_base() {
        // `0x1` would be discarding the half, quietly.
        for query in ["1.5 in hex", "10/4 in binary", "0.1 to octal"] {
            assert_eq!(evaluate(query), None, "{query:?}");
        }
    }

    #[test]
    fn a_negative_number_keeps_its_sign_through_a_base_conversion() {
        assert_eq!(evaluate("-255 in hex").map(|r| r.display), Some("-0xff".to_owned()));
    }

    // ── Explanations ─────────────────────────────────────────────────────

    #[test]
    fn the_explanation_names_the_gate_that_matched() {
        // It is the row's subtitle, and it is the only thing that tells a user
        // *why* they were given a number — which is what makes an unexpected row
        // legible rather than alarming.
        for (query, expected) in [
            ("2+2", "Arithmetic"),
            ("1,234+1", "Arithmetic"),
            ("15% of 340", "15% of 340"),
            ("340 + 15%", "340 + 15%"),
            ("340 - 15%", "340 - 15%"),
            ("20% off 50", "20% off 50"),
            ("120 as % of 400", "120 as % of 400"),
            ("0xff", "Hexadecimal"),
            ("0b1011", "Binary"),
            ("0o17", "Octal"),
            ("255 in hex", "decimal → hex"),
            ("0xff in binary", "hex → binary"),
            ("1.2kg in lb", "kg → lb"),
            ("100c in f", "°C → °F"),
            ("1GB in MB", "GB → MB"),
            // Whose gallon, said on the row: an imperial one is 20% larger.
            ("1 gal in l", "gal (US) → L"),
            ("1 l in cups", "L → cup (US)"),
            ("100 km/h in mph", "km/h → mph"),
        ] {
            let result = evaluate(query).unwrap_or_else(|| panic!("{query} produced no row"));
            assert_eq!(result.explanation, expected, "{query:?}");
        }
    }

    // ── The renderer, directly ───────────────────────────────────────────

    #[test]
    fn grouping_puts_separators_only_in_the_integer_part() {
        assert_eq!(group("1234567.891"), "1,234,567.891");
        assert_eq!(group("-1000"), "-1,000");
        assert_eq!(group("100"), "100");
        assert_eq!(group("1000"), "1,000");
        assert_eq!(group("0.5"), "0.5");
    }

    #[test]
    fn a_zero_is_never_rendered_with_a_sign() {
        // Arithmetic reaches zero from below often — `32f in c` is one — and
        // `-0 °C` reads as a bug.
        assert_eq!(trim("-0.0000"), "0");
        assert_eq!(trim("-0"), "0");
        assert_eq!(significant(-0.0, 10), "0");
        assert_eq!(evaluate("32f in c").map(|r| r.display), Some("0 °C".to_owned()));
    }

    #[test]
    fn integer_digits_are_never_rounded_away_to_fit_the_display_budget() {
        // Ten significant digits is a display budget, not a licence to change the
        // answer: 2^64 has twenty digits and all twenty are the answer.
        assert_eq!(significant(18_446_744_073_709_551_616.0, 10), "18446744073709551616");
        assert_eq!(significant(1_234.567_891_23, 10), "1234.567891");
    }

    #[test]
    fn a_comma_decimal_is_refused_instead_of_becoming_a_different_number() {
        // The grammar has one locale-independent spelling: dot decimals and comma thousands.
        // Until a locale is injected, guessing that `1,500` means either 1.5 or 1500 can produce
        // a plausible wrong answer. Refusal leaves the query to search and keeps the dot form one
        // keystroke away.
        assert_eq!(evaluate("1,5 + 2,5"), None);
        assert_eq!(evaluate("1.5 + 2.5").map(|answer| answer.copy), Some("4".into()));
        assert_eq!(evaluate("1,500 + 2").map(|answer| answer.copy), Some("1502".into()));
    }

    mod properties {
        use super::*;
        use proptest::prelude::*;

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(192))]

            #[test]
            fn precedence_and_parentheses_match_integer_arithmetic(
                a in 0u32..10_000,
                b in 0u32..10_000,
                c in 0u32..1_000,
            ) {
                let precedence = evaluate(&format!("{a}+{b}*{c}"))
                    .expect("generated arithmetic should answer");
                let grouped = evaluate(&format!("({a}+{b})*{c}"))
                    .expect("generated grouped arithmetic should answer");

                prop_assert_eq!(precedence.copy.parse::<u64>().unwrap(), u64::from(a) + u64::from(b) * u64::from(c));
                prop_assert_eq!(grouped.copy.parse::<u64>().unwrap(), (u64::from(a) + u64::from(b)) * u64::from(c));
            }

            #[test]
            fn undefined_and_overflowing_results_never_make_a_row(
                numerator in 0u32..1_000_000,
                exponent in 1_024u32..10_000,
            ) {
                prop_assert_eq!(evaluate(&format!("{numerator}/0")), None);
                prop_assert_eq!(evaluate(&format!("2^{exponent}")), None);
            }
        }
    }
}
