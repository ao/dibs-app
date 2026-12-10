//! Classification — spec §7.1 step 6.
//!
//! Turns a clip's text and its pasteboard types into a [`ClipKind`] plus the
//! per-kind `meta` the list and the ⌘K action registry read
//! (`Action::appliesTo` is nothing more than a match on this — spec §5.2).
//!
//! **Order is the whole problem.** Every interesting kind is a subset of a more
//! general one: a URL is also text, a git SHA is also hex, a hex string is also
//! valid base64, `1234567` is both a short SHA and a number. So this module is
//! a deliberately ordered sequence of narrowing tests, and every rule has a
//! near-miss test proving where its boundary is.
//!
//! The two structural rules, in order:
//!
//! 1. **The pasteboard's own declaration beats guessing at text.** An image or a
//!    file reference is what the *type list* says it is; no text heuristic can
//!    override that.
//! 2. **A specific text kind beats a rich-flavor kind.** A URL copied out of
//!    Safari arrives as `html` + `text`; calling it `Html` would be true and
//!    useless. `Rtf`/`Html` are therefore the answer only when the text is
//!    unremarkable, where "this clip carries formatting" is the most useful
//!    thing left to say about it.

use crate::capture::thumbnail;
use crate::contracts::ClipKind;
use crate::platform::FileUrls;
use serde_json::{json, Map, Value};
use std::sync::LazyLock;

/// The plain-text flavor. The dedupe hash and every text heuristic key off this
/// one, so it is named rather than repeated.
pub const UTI_TEXT: &str = "public.utf8-plain-text";
/// Rich text. Present alongside plain text on almost every copy out of a word
/// processor, and the flavor that makes formatting survive a paste into Pages.
pub const UTI_RTF: &str = "public.rtf";
/// Markup, the web's equivalent of the above.
pub const UTI_HTML: &str = "public.html";
/// A file reference. Authoritative for [`ClipKind::File`]: whatever the text
/// looks like, a clip carrying this UTI is a file.
pub const UTI_FILE_URL: &str = "public.file-url";

/// Image UTIs Dibs recognises. `public.heic` is in the shipped capture list
/// (spec §7.4) even though its dimensions are not parsed below — being able to
/// *store and paste* a HEIC matters more than being able to describe it.
pub const IMAGE_UTIS: &[&str] = &[
    "public.png",
    "public.jpeg",
    "public.tiff",
    "public.heic",
    "public.heif",
    "public.image",
    "com.compuserve.gif",
];

/// Whether a UTI names an image. A function rather than an inline `contains` so
/// every caller agrees on what "an image" is — the pipeline's dedupe preference
/// and this module's classification would otherwise be free to disagree.
pub fn is_image_uti(uti: &str) -> bool {
    IMAGE_UTIS.contains(&uti)
}

// Compiled once. These run on every clipboard change, and `Regex::new` is
// orders of magnitude more expensive than a match.
static RE_HEX_COLOR: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r"(?i)^#([0-9a-f]{3}|[0-9a-f]{4}|[0-9a-f]{6}|[0-9a-f]{8})$").unwrap()
});
/// `rgb()` and `hsl()` as `actions::color` reads them, so a clip labelled a colour is one ⌘K can
/// convert. Each number has a digit — `[\d.]+` also took a bare `.` — and a hue takes no `%`; both
/// were clips labelled `Color` whose "Convert to…" could only fail, found by the `color` fuzz
/// target (`rgb(82 1 28/.)`).
///
/// And both are ASCII, as the converter's are: a digit is `[0-9]`, not `\d`, which is any Unicode
/// digit (`hsla(111,٤01 28%)`, the fuzz target again), and the function's name is matched without
/// Unicode's case folding (`(?-u:…)`), under which `(?i)s` is also the long s `ſ` (`hſl(…)`).
/// Space stays Unicode's: the converter trims a part with `str::trim`, which is the same set.
static RE_FUNC_COLOR: LazyLock<regex::Regex> = LazyLock::new(|| {
    let number = r"(?:[0-9]+(?:\.[0-9]*)?|\.[0-9]+)";
    let rgb = format!(r"(?-u:rgba?)\(\s*-?{number}%?\s*[, ]\s*-?{number}%?\s*[, ]\s*-?{number}%?");
    let hsl = format!(r"(?-u:hsla?)\(\s*-?{number}\s*[, ]\s*-?{number}%?\s*[, ]\s*-?{number}%?");
    regex::Regex::new(&format!(r"(?i)^(?:{rgb}|{hsl})\s*(?:[,/]\s*{number}%?\s*)?\)$")).unwrap()
});
/// A URL needs an explicit scheme. Bare `example.com` is deliberately *not* a
/// URL: it is indistinguishable from a filename or an abbreviation, and calling
/// it one would put "open in browser" on the wrong clips.
static RE_URL: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r"(?i)^[a-z][a-z0-9+.\-]*://[^\s]+$|^mailto:[^\s@]+@[^\s]+$").unwrap()
});
static RE_EMAIL: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r"(?i)^[^@\s]+@[a-z0-9]([a-z0-9.\-]*[a-z0-9])?\.[a-z]{2,}$").unwrap()
});
/// Optional sign, optional thousands grouping, optional fraction, optional
/// exponent. `1.2.3` (a version) and `12,34` (bad grouping) fall through.
///
/// `\d` here is any script's digit, unlike the colours' `[0-9]`, and on purpose: `Number` is a label
/// and a glyph, with no verb that reads the value back, so `٤٢` is a number and nothing refuses it.
static RE_NUMBER: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r"^[+-]?(\d+|\d{1,3}(,\d{3})+)(\.\d+)?([eE][+-]?\d+)?$").unwrap()
});
static RE_LOWER_HEX: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"^[0-9a-f]+$").unwrap());
static RE_BASE64: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"^[A-Za-z0-9+/]+={0,2}$").unwrap());

/// Decide what a clip *is* — spec §7.1 step 6.
///
/// `text` is the plain-text flavor's content, or `""` when there is none (a
/// screenshot has no text). `utis` is the flavor list that survived the privacy
/// gate.
///
/// Never returns an error: an unclassifiable clip is [`ClipKind::Text`], which
/// is always true and always renderable. There is no failure mode here worth
/// surfacing to a user who just pressed ⌘C.
pub fn classify(text: &str, utis: &[String]) -> ClipKind {
    // Rule 1: the type list is authoritative for these two. A screenshot's
    // text flavor (some apps attach a filename) must not turn it into a File,
    // and a file reference is a file whatever its display name looks like.
    if utis.iter().any(|u| is_image_uti(u)) {
        return ClipKind::Image;
    }
    if utis.iter().any(|u| u == UTI_FILE_URL) {
        return ClipKind::File;
    }

    // Rule 2: a specific text kind beats a rich-flavor kind.
    let trimmed = text.trim();
    if let Some(kind) = classify_text(trimmed) {
        return kind;
    }

    if utis.iter().any(|u| u == UTI_RTF) {
        return ClipKind::Rtf;
    }
    if utis.iter().any(|u| u == UTI_HTML) {
        return ClipKind::Html;
    }
    ClipKind::Text
}

/// The ordered text tests. `None` means "nothing more specific than text",
/// which is what lets [`classify`] fall through to the rich-flavor kinds.
///
/// The order encodes the subset relationships, and each step's comment names
/// the ambiguity it is resolving. Reordering these changes behaviour.
fn classify_text(trimmed: &str) -> Option<ClipKind> {
    if trimmed.is_empty() {
        return None;
    }

    // Colors first: `#a1b2c3` is also plausible hex, and nothing else claims a
    // leading `#`.
    if RE_HEX_COLOR.is_match(trimmed) || RE_FUNC_COLOR.is_match(trimmed) {
        return Some(ClipKind::Color);
    }

    // A URL before an email address, so `mailto:a@b.com` is a URL (it is
    // actionable as one) while bare `a@b.com` is an email.
    if RE_URL.is_match(trimmed) {
        return Some(ClipKind::Url);
    }
    if RE_EMAIL.is_match(trimmed) {
        return Some(ClipKind::Email);
    }

    // JSON before Code, because JSON is a subset of "looks like code", and
    // gated on a leading brace or bracket because `serde_json` also accepts
    // bare `123` and `"str"` — which are a number and a string, not a document.
    //
    // `validate_json`, which builds nothing, and which the JSON verbs use too.
    if matches!(trimmed.as_bytes().first(), Some(b'{') | Some(b'['))
        && validate_json(trimmed).is_ok()
    {
        return Some(ClipKind::Json);
    }

    // Numbers before git SHAs: `1234567` is a valid 7-character short SHA and
    // also, overwhelmingly more often, a number.
    if RE_NUMBER.is_match(trimmed) {
        return Some(ClipKind::Number);
    }

    // Git SHAs before base64, because a 40-character hex string is *also*
    // valid base64 (hex's alphabet is a subset, and 40 % 4 == 0).
    if is_git_sha(trimmed) {
        return Some(ClipKind::GitSha);
    }

    if looks_like_base64(trimmed) {
        return Some(ClipKind::Base64);
    }

    if looks_like_code(trimmed) {
        return Some(ClipKind::Code);
    }

    None
}

/// The deepest a JSON document may nest and still be one here: 128 levels, `serde_json`'s own
/// limit, which was the rule while this parsed into a `Value`.
pub const JSON_MAX_DEPTH: usize = 128;

/// Whether `text` is one JSON document — the one rule classification and the JSON verbs
/// (`actions::json_fmt`) share, so a clip shown as JSON is a clip they will format.
///
/// It was two rules once this validated into `IgnoredAny` (to stop building a whole document
/// tree for every bracketed copy on the capture path) while the verbs still parsed a `Value`:
/// `IgnoredAny` skips without recursing, so it has no depth limit, and it checks a number's
/// syntax and not its range. Text nested past 128 levels, or holding `1e400`, was classified
/// JSON and offered *Pretty-print*, which then failed with "not valid JSON" after building
/// the tree. Now the depth is checked here, byte by byte, and the range is not checked anywhere:
/// JSON's grammar has no range (RFC 8259 §6), and the verbs copy numbers as written.
///
/// `Err` is `serde_json`'s message — a line and column from a fixed set, never the input — or
/// the depth.
pub fn validate_json(text: &str) -> Result<(), String> {
    if nests_deeper_than(text, JSON_MAX_DEPTH) {
        return Err(format!("nested more than {JSON_MAX_DEPTH} levels deep"));
    }
    serde_json::from_str::<serde::de::IgnoredAny>(text)
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// Whether brackets outside strings nest past `max`. Byte-wise: every byte of a multi-byte
/// UTF-8 sequence is `>= 0x80`, so none is mistaken for a bracket or a quote.
fn nests_deeper_than(text: &str, max: usize) -> bool {
    let bytes = text.as_bytes();
    let (mut depth, mut i) = (0usize, 0);
    while i < bytes.len() {
        match bytes[i] {
            b'"' => {
                i += 1;
                while i < bytes.len() && bytes[i] != b'"' {
                    i += if bytes[i] == b'\\' { 2 } else { 1 };
                }
            }
            b'[' | b'{' => {
                depth += 1;
                if depth > max {
                    return true;
                }
            }
            b']' | b'}' => depth = depth.saturating_sub(1),
            _ => {}
        }
        i += 1;
    }
    false
}

/// A full SHA-1 (40) or SHA-256 (64) object name, or a common abbreviation of
/// 7–12 characters.
///
/// Lowercase only, because git emits lowercase — an uppercase 40-character hex
/// string is far more likely a checksum pasted from a Windows tool.
///
/// The abbreviated form additionally requires a letter, so that an all-digit
/// string has already been claimed by [`ClipKind::Number`] above and cannot
/// arrive here. Note what this excludes: a 39-character hex string is not a
/// SHA of any length, so it stays [`ClipKind::Text`] rather than being
/// half-recognised.
fn is_git_sha(s: &str) -> bool {
    if !RE_LOWER_HEX.is_match(s) {
        return false;
    }
    match s.len() {
        40 | 64 => true,
        7..=12 => s.bytes().any(|b| b.is_ascii_alphabetic()),
        _ => false,
    }
}

/// Base64 needs more than a valid alphabet, because most English words are
/// valid base64.
///
/// `Internationalization` is 20 characters of `[A-Za-z]`, and 20 % 4 == 0, so
/// length and alphabet alone would classify it as an encoded blob. The extra
/// requirement — a base64-specific character, or the upper/lower/digit mix that
/// encoded bytes practically always produce — is what keeps ordinary words out.
fn looks_like_base64(s: &str) -> bool {
    // Below ~16 characters the false-positive rate swamps the signal: `data`,
    // `test`, `abcd` are all "valid base64".
    if s.len() < 16 || s.len() % 4 != 0 || !RE_BASE64.is_match(s) {
        return false;
    }
    if s.contains('+') || s.contains('/') || s.ends_with('=') {
        return true;
    }
    let has_upper = s.bytes().any(|b| b.is_ascii_uppercase());
    let has_lower = s.bytes().any(|b| b.is_ascii_lowercase());
    let has_digit = s.bytes().any(|b| b.is_ascii_digit());
    has_upper && has_lower && has_digit
}

/// Markers that are rare in prose and common in source. Deliberately a
/// heuristic, and deliberately conservative: mislabelling a paragraph as code
/// puts the wrong actions on it, while missing a snippet only costs a badge.
const CODE_MARKERS: &[&str] = &[
    "#!/",
    "<?php",
    "#include",
    "function ",
    "=>",
    " -> ",
    "def ",
    "fn ",
    "class ",
    "import ",
    "public static",
    "console.log",
    "SELECT ",
    "};",
    "()",
];

fn looks_like_code(s: &str) -> bool {
    if CODE_MARKERS.iter().any(|m| s.contains(m)) {
        return true;
    }
    // No marker: fall back to shape. Indentation *plus* a statement- or
    // block-terminated line is the combination prose does not have.
    let lines: Vec<&str> = s.lines().collect();
    if lines.len() < 2 {
        return false;
    }
    let indented = lines
        .iter()
        .any(|l| l.starts_with("  ") || l.starts_with('\t'));
    let terminated = lines.iter().any(|l| {
        let t = l.trim_end();
        t.ends_with('{') || t.ends_with(';') || t.ends_with('}')
    });
    indented && terminated
}

/// Per-kind extras for `Clip::meta` — dimensions, line counts, colour hex, file
/// paths (spec §5.1).
///
/// `meta` is deliberately loose JSON so a new [`ClipKind`] needs no schema
/// change, and this is the one place that decides what goes in it. Nothing here
/// re-reads the pasteboard: every value is derived from bytes the caller already
/// holds, which is what keeps this callable only *after* the privacy gate.
///
/// One entry is not cheap: an image's `thumbnail` decodes pixels (see
/// [`thumbnail`](crate::capture::thumbnail)). It is bounded there — by a source
/// pixel budget checked before any decode, and by a byte budget on the result —
/// and it fails soft, so a malformed or enormous image costs a mark rather than
/// the clip.
///
/// `files` is the pasteboard items' file URLs and their count (`Clipboard::file_urls`), which
/// a `File` clip lists its paths from — see [`file_meta_paths`].
pub fn extract_meta(
    kind: ClipKind,
    text: &str,
    flavors: &[(String, Vec<u8>)],
    files: Option<&FileUrls>,
) -> Value {
    let mut meta = Map::new();

    match kind {
        ClipKind::Image => {
            if let Some((uti, bytes)) = flavors.iter().find(|(u, _)| is_image_uti(u)) {
                meta.insert("format".into(), json!(uti));
                meta.insert("byteSize".into(), json!(bytes.len()));
                // `None` for formats whose headers are not parsed (HEIC). The UI
                // shows dimensions when present and omits them when not, rather
                // than guessing or showing 0×0.
                if let Some((w, h)) = image_dimensions(uti, bytes) {
                    meta.insert("width".into(), json!(w));
                    meta.insert("height".into(), json!(h));
                }
            }
            // Every image flavor, not just the first: `format` describes the
            // clip's primary image flavor, but macOS routinely puts TIFF ahead
            // of PNG on the pasteboard, and a thumbnail from *either* is a
            // better answer than no thumbnail at all. Both are decodable now, so
            // in practice the first flavor answers; the fallback earns its keep
            // for a truncated or CMYK leader. Undecodable flavors cost a
            // magic-byte comparison each.
            if let Some(thumbnail) = flavors
                .iter()
                .filter(|(u, _)| is_image_uti(u))
                .find_map(|(_, bytes)| thumbnail::data_url(bytes))
            {
                meta.insert("thumbnail".into(), json!(thumbnail));
            }
        }
        ClipKind::File => {
            let (paths, count) = file_meta_paths(text, files);
            meta.insert("fileCount".into(), json!(count));
            meta.insert("filePaths".into(), json!(paths));
            insert_text_shape(&mut meta, text);
        }
        ClipKind::Color => {
            if let Some(hex) = normalize_color(text.trim()) {
                meta.insert("colorHex".into(), json!(hex));
            }
            insert_text_shape(&mut meta, text);
        }
        ClipKind::Url => {
            if let Some(host) = url_host(text.trim()) {
                meta.insert("host".into(), json!(host));
            }
            insert_text_shape(&mut meta, text);
        }
        ClipKind::Email => {
            if let Some((_, domain)) = text.trim().rsplit_once('@') {
                meta.insert("domain".into(), json!(domain));
            }
            insert_text_shape(&mut meta, text);
        }
        ClipKind::GitSha => {
            let sha = text.trim();
            meta.insert("sha".into(), json!(sha));
            meta.insert("abbreviated".into(), json!(sha.len() < 40));
            insert_text_shape(&mut meta, text);
        }
        _ => insert_text_shape(&mut meta, text),
    }

    // Which rich flavors came along. This is what lets the UI say "paste with
    // formatting" only when there is formatting to paste.
    let rich: Vec<&str> = flavors
        .iter()
        .map(|(u, _)| u.as_str())
        .filter(|u| *u == UTI_RTF || *u == UTI_HTML)
        .collect();
    if !rich.is_empty() {
        meta.insert("richFlavors".into(), json!(rich));
    }

    Value::Object(meta)
}

/// `lineCount` drives the list's row height and the "N lines" affordance, so it
/// is on every text-bearing kind rather than computed in the renderer.
fn insert_text_shape(meta: &mut Map<String, Value>, text: &str) {
    if text.is_empty() {
        return;
    }
    meta.insert("lineCount".into(), json!(text.lines().count().max(1)));
    meta.insert("charCount".into(), json!(text.chars().count()));
}

/// Width and height from an image header, without decoding the image.
///
/// Covers exactly the five formats [`thumbnail`](crate::capture::thumbnail) can
/// decode — PNG, GIF, JPEG, TIFF and BMP — and that is not a coincidence: this
/// function is the *gate* that decides whether a decode is attempted, so a
/// format whose header cannot be read here gets no thumbnail either. HEIC still
/// returns `None`: it needs an ISO-BMFF box walk, there is no HEIC decoder in
/// the tree to feed, and dimensions are a nicety rather than a requirement.
///
/// This stays header-only even though [`thumbnail`](crate::capture::thumbnail)
/// does decode images. The two are not the same trade: dimensions are wanted for
/// every image and are worth nothing if they cost a decode, while a thumbnail
/// cannot be had any other way and so pays for itself by being bounded,
/// panic-guarded and optional. Every parse below is a bounded walk over bytes
/// that are already in memory — no allocation is proportional to the image's
/// pixel count, which is what lets a declared 20000×20000 image be refused for
/// the price of a comparison.
pub fn image_dimensions(uti: &str, bytes: &[u8]) -> Option<(u32, u32)> {
    const PNG_MAGIC: &[u8] = &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

    if bytes.starts_with(PNG_MAGIC) && bytes.len() >= 24 && &bytes[12..16] == b"IHDR" {
        return Some((be_u32(bytes, 16)?, be_u32(bytes, 20)?));
    }
    if bytes.starts_with(b"GIF8") && bytes.len() >= 10 {
        return Some((u32::from(le_u16(bytes, 6)?), u32::from(le_u16(bytes, 8)?)));
    }
    if bytes.starts_with(&[0xFF, 0xD8]) {
        return jpeg_dimensions(bytes);
    }
    // `II\x2A\x00` little-endian, `MM\x00\x2A` big-endian. BigTIFF (version 43)
    // is deliberately unmatched: the tree has no decoder for it, so reading its
    // dimensions would only promise a thumbnail that cannot be made.
    if bytes.starts_with(b"II\x2A\x00") {
        return tiff_dimensions(bytes, true);
    }
    if bytes.starts_with(b"MM\x00\x2A") {
        return tiff_dimensions(bytes, false);
    }
    if bytes.starts_with(b"BM") {
        return bmp_dimensions(bytes);
    }
    let _ = uti; // Dispatch is on the magic bytes; the UTI is only a hint.
    None
}

/// Walk JPEG segments to the start-of-frame marker, which is the only place the
/// dimensions live. Bounded by the buffer length, so a truncated or hostile
/// image ends the scan rather than reading past the end.
fn jpeg_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    let mut i = 2usize;
    while i + 9 < bytes.len() {
        if bytes[i] != 0xFF {
            i += 1;
            continue;
        }
        let marker = bytes[i + 1];
        // SOF0-3, SOF5-7, SOF9-11, SOF13-15 all carry dimensions at the same
        // offset. 0xC4 (DHT), 0xC8 and 0xCC are not frame headers.
        let is_sof = matches!(marker, 0xC0..=0xCF) && !matches!(marker, 0xC4 | 0xC8 | 0xCC);
        if is_sof {
            let height = le_be_u16(bytes, i + 5)?;
            let width = le_be_u16(bytes, i + 7)?;
            return Some((u32::from(width), u32::from(height)));
        }
        let len = le_be_u16(bytes, i + 2)? as usize;
        if len < 2 {
            return None;
        }
        i += 2 + len;
    }
    None
}

/// Width and height from a TIFF's first IFD.
///
/// This is the format that made this whole path matter: macOS frequently
/// declares `public.tiff` *ahead* of PNG on the pasteboard, so a screenshot
/// arrives as TIFF and nothing downstream could describe or draw it.
///
/// A TIFF header is not fixed-layout like PNG's — it is a pointer to a directory
/// that can sit anywhere in the file — so this is a walk rather than two reads.
/// It is still header-only in the sense that matters: every read is
/// bounds-checked against bytes already in memory, the entry count is a `u16` so
/// the walk is at most 65,535 iterations, and nothing is allocated. Only the
/// *first* directory is read, which is the page every decoder in the tree also
/// decodes.
fn tiff_dimensions(bytes: &[u8], little_endian: bool) -> Option<(u32, u32)> {
    let short = |at: usize| -> Option<u16> {
        let raw: [u8; 2] = bytes.get(at..at + 2)?.try_into().ok()?;
        Some(if little_endian {
            u16::from_le_bytes(raw)
        } else {
            u16::from_be_bytes(raw)
        })
    };
    let long = |at: usize| -> Option<u32> {
        let raw: [u8; 4] = bytes.get(at..at + 4)?.try_into().ok()?;
        Some(if little_endian {
            u32::from_le_bytes(raw)
        } else {
            u32::from_be_bytes(raw)
        })
    };

    // `usize::try_from` rather than `as`: a hostile file is free to declare a
    // 4 GiB directory offset, and on a 32-bit target that truncation would point
    // the walk somewhere plausible instead of failing.
    let ifd = usize::try_from(long(4)?).ok()?;
    let entries = short(ifd)?;

    let (mut width, mut height) = (None, None);
    for entry in 0..usize::from(entries) {
        // Entries are 12 bytes each, after the 2-byte count. Checked arithmetic
        // so a directory near the end of the address space ends the walk.
        let at = ifd.checked_add(2)?.checked_add(entry.checked_mul(12)?)?;
        // A directory that runs off the end of the buffer ends the walk with
        // whatever it was going to say unread — which is `None`, since a
        // complete pair returns immediately below.
        let tag = short(at)?;
        // Tags are supposed to be sorted ascending, so an early `break` at
        // ImageLength would usually be safe. It is not taken: a file that
        // ignores that rule would then lose a thumbnail it could have had, and
        // 65,535 bounds-checked reads is not a cost worth optimising.
        let value = match short(at + 2)? {
            // The 4-byte value field holds a single SHORT or LONG inline, which
            // is how every writer stores these two tags. A count > 1 or another
            // type would mean the value is a pointer, and neither is worth
            // following for a nicety.
            3 => u32::from(short(at + 8)?),
            4 => long(at + 8)?,
            _ => continue,
        };
        match tag {
            0x0100 => width = Some(value),
            0x0101 => height = Some(value),
            _ => continue,
        }
        if let (Some(w), Some(h)) = (width, height) {
            return Some((w, h));
        }
    }
    None
}

/// Width and height from a BMP's DIB header.
///
/// Included because `public.image` is in [`IMAGE_UTIS`] and a few apps put a raw
/// DIB behind it, and because the decoder is a free rider on the `image`
/// dependency the TIFF fix needed anyway.
fn bmp_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    // The 14-byte file header is followed by a DIB header whose own first field
    // is its length — which is what says how wide the two dimension fields are.
    let (width, height) = match le_u32(bytes, 14)? {
        // BITMAPCOREHEADER: two signed 16-bit values.
        12 => (
            i32::from(le_u16(bytes, 18)? as i16),
            i32::from(le_u16(bytes, 20)? as i16),
        ),
        // BITMAPINFOHEADER and every later version keep both fields here.
        len if len >= 40 => (le_u32(bytes, 18)? as i32, le_u32(bytes, 22)? as i32),
        _ => return None,
    };
    // A negative height means a top-down bitmap, not a smaller one. A negative
    // width means a broken file, and `try_from` refuses it.
    Some((u32::try_from(width).ok()?, height.unsigned_abs()))
}

fn be_u32(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

fn le_u16(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().ok()?))
}

fn le_u32(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

fn le_be_u16(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(bytes.get(at..at + 2)?.try_into().ok()?))
}

/// A `File` clip's paths: from its file URLs, one per pasteboard item, and from its text
/// only when it has none.
///
/// The text used to be the only source, on the assumption that it held the paths. Finder's
/// plain text beside a copied file is the file's **name**, so `filePaths` was `["report.pdf"]`,
/// Reveal in Finder was handed a relative path that is nowhere, and a copy of three files —
/// whose flavour is the first item's URL alone — listed at most one.
///
/// With the count of files, which is the pasteboard's count of items when there are URLs: at
/// most `MAX_FILE_URLS` paths are listed, and a copy of more says how many it was.
pub fn file_meta_paths(text: &str, files: Option<&FileUrls>) -> (Vec<String>, usize) {
    match files {
        Some(files) if !files.urls.is_empty() => {
            let paths = file_paths(&files.urls.join("\n"));
            let count = files.items.max(paths.len());
            (paths, count)
        }
        _ => {
            let paths = file_paths(text);
            let count = paths.len();
            (paths, count)
        }
    }
}

/// Turn a `public.file-url` clip's text into filesystem paths.
///
/// Finder puts one `file://` URL per line; drag-and-drop and some apps put bare
/// POSIX paths. Both are accepted, and percent-escapes are decoded, so that a
/// path with a space is a usable path rather than one containing `%20`.
pub fn file_paths(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(|line| match line.strip_prefix("file://") {
            // `file:///Users/x` — the host part is empty for local files, so
            // what remains after the scheme starts with the absolute path.
            Some(rest) => percent_decode(rest.strip_prefix("localhost").unwrap_or(rest)),
            None => line.to_string(),
        })
        .collect()
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        // Two hex digits, checked as digits: `u8::from_str_radix` also takes a leading `+`, so
        // `%+4` decoded to the byte 0x04 and a path with `%+` in it came back with a control
        // character in place of three of its characters. Found by the `codec` fuzz target, which
        // holds this decoder to `actions::codec::decode_percent`.
        let digit = |at: usize| bytes.get(at).and_then(|b| char::from(*b).to_digit(16));
        if bytes[i] == b'%' {
            if let (Some(high), Some(low)) = (digit(i + 1), digit(i + 2)) {
                out.push((high * 16 + low) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    // Lossy rather than failing: a path we cannot fully decode is still more
    // useful to show than nothing.
    String::from_utf8_lossy(&out).into_owned()
}

/// Normalise any recognised colour form to `#rrggbb` / `#rrggbbaa`.
///
/// The swatch renderer needs one form, and shorthand (`#abc`) and `rgb()` are
/// both common in the wild. Returns `None` for the forms whose conversion is
/// not lossless in this direction (percentages, `hsl`) — the UI falls back to
/// showing the text.
pub fn normalize_color(s: &str) -> Option<String> {
    if let Some(hex) = s.strip_prefix('#') {
        let lower = hex.to_ascii_lowercase();
        return match lower.len() {
            // Shorthand doubles each nibble: #abc -> #aabbcc.
            3 | 4 => Some(format!(
                "#{}",
                lower.chars().flat_map(|c| [c, c]).collect::<String>()
            )),
            6 | 8 => Some(format!("#{lower}")),
            _ => None,
        };
    }

    let lower = s.to_ascii_lowercase();
    let inner = lower
        .strip_prefix("rgba(")
        .or_else(|| lower.strip_prefix("rgb("))?
        .strip_suffix(')')?;
    let parts: Vec<&str> = inner
        .split([',', '/', ' '])
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .collect();
    if parts.len() < 3 || parts.iter().take(3).any(|p| p.ends_with('%')) {
        return None;
    }
    // Rounded, as `actions::color` rounds a channel, before the clamp. Truncating made the swatch
    // one step darker than the colour ⌘K converts the same clip to whenever a channel had a
    // fraction of a half or more — `rgb(0.5, 0, 0)` painted `#000000` and converted to `#010000`
    // — which that module's header promises cannot happen. Found by the `color` fuzz target.
    let channels: Option<Vec<u8>> = parts
        .iter()
        .take(3)
        .map(|p| p.parse::<f64>().ok().map(|v| v.round().clamp(0.0, 255.0) as u8))
        .collect();
    let c = channels?;
    Some(format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2]))
}

/// The host of a URL, for the list's secondary line.
///
/// Hand-rolled rather than adding a URL parser: the whole job is "text between
/// `://` and the next `/`, `?` or `#`, minus any userinfo", and a dependency
/// for that is not worth a version-set entry.
pub fn url_host(s: &str) -> Option<String> {
    let after_scheme = s.split_once("://")?.1;
    let authority = after_scheme
        .split(['/', '?', '#'])
        .next()
        .filter(|a| !a.is_empty())?;
    let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    Some(host.to_ascii_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utis(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_string()).collect()
    }

    /// One realistic fixture per [`ClipKind`]. Doubles as the coverage table
    /// for `every_clip_kind_is_reachable_from_a_real_fixture`, which is what
    /// stops a new kind being added to the frozen contract and never produced.
    fn fixtures() -> Vec<(ClipKind, &'static str, Vec<String>)> {
        vec![
            (ClipKind::Text, "just some words to keep", utis(&[UTI_TEXT])),
            (
                ClipKind::Url,
                "https://github.com/p0deje/Maccy/issues/1173",
                utis(&[UTI_TEXT]),
            ),
            (
                ClipKind::Json,
                r#"{"kind":"clip","flavors":[{"uti":"public.rtf"}]}"#,
                utis(&[UTI_TEXT]),
            ),
            (
                ClipKind::Code,
                "fn main() {\n    println!(\"hi\");\n}",
                utis(&[UTI_TEXT]),
            ),
            (ClipKind::Color, "#1E40AF", utis(&[UTI_TEXT])),
            (ClipKind::Email, "someone@example.com", utis(&[UTI_TEXT])),
            (ClipKind::Image, "", utis(&["public.png"])),
            (
                ClipKind::File,
                "file:///Users/me/src/dibs/README.md",
                utis(&[UTI_FILE_URL, UTI_TEXT]),
            ),
            (ClipKind::Rtf, "Hello there", utis(&[UTI_RTF, UTI_TEXT])),
            (ClipKind::Html, "Hello there", utis(&[UTI_HTML, UTI_TEXT])),
            (
                ClipKind::GitSha,
                "74a2713bdb1c9a5a4b1e2f3c4d5e6f708192a3b4",
                utis(&[UTI_TEXT]),
            ),
            (
                ClipKind::Base64,
                "TWFncGllIGNsaXBib2FyZCBtYW5hZ2Vy",
                utis(&[UTI_TEXT]),
            ),
            (ClipKind::Number, "-1234.56", utis(&[UTI_TEXT])),
        ]
    }

    #[test]
    fn every_clip_kind_is_reachable_from_a_real_fixture() {
        let produced: Vec<ClipKind> = fixtures()
            .iter()
            .map(|(_, text, utis)| classify(text, utis))
            .collect();

        for kind in ClipKind::ALL {
            assert!(
                produced.contains(kind),
                "{kind:?} is in the frozen contract but no fixture produces it"
            );
        }
    }

    #[test]
    fn each_fixture_classifies_as_its_declared_kind() {
        for (expected, text, utis) in fixtures() {
            assert_eq!(
                classify(text, &utis),
                expected,
                "misclassified {text:?} with {utis:?}"
            );
        }
    }

    // ── near misses, one per rule ────────────────────────────────────────

    #[test]
    fn a_thirty_nine_character_hex_string_is_not_a_git_sha() {
        // Half-recognising a truncated hash is worse than not recognising it:
        // "copy the SHA" actions would produce something git cannot resolve.
        let thirty_nine = "74a2713bdb1c9a5a4b1e2f3c4d5e6f708192a3b";
        assert_eq!(thirty_nine.len(), 39);

        assert_eq!(classify(thirty_nine, &utis(&[UTI_TEXT])), ClipKind::Text);
    }

    #[test]
    fn an_all_digit_short_hash_is_a_number() {
        // `1234567` is a valid 7-character short SHA. It is also, far more
        // often, a number — so Number is checked first, on purpose.
        assert_eq!(classify("1234567", &utis(&[UTI_TEXT])), ClipKind::Number);
        // With a hex letter, the SHA reading is the plausible one.
        assert_eq!(classify("1234abc", &utis(&[UTI_TEXT])), ClipKind::GitSha);
    }

    #[test]
    fn an_uppercase_forty_character_hex_string_is_not_a_git_sha() {
        // git emits lowercase. Uppercase is a checksum from somewhere else.
        assert_eq!(
            classify("74A2713BDB1C9A5A4B1E2F3C4D5E6F708192A3B4", &utis(&[UTI_TEXT])),
            ClipKind::Text
        );
    }

    #[test]
    fn an_ordinary_long_word_is_not_base64() {
        // 20 characters, valid base64 alphabet, 20 % 4 == 0. Alphabet and
        // length alone would call this an encoded blob.
        assert_eq!("Internationalization".len() % 4, 0);
        assert_eq!(
            classify("Internationalization", &utis(&[UTI_TEXT])),
            ClipKind::Text
        );
    }

    #[test]
    fn a_short_base64_looking_string_is_not_base64() {
        assert_eq!(classify("dGVzdA==", &utis(&[UTI_TEXT])), ClipKind::Text);
    }

    #[test]
    fn text_without_a_scheme_is_not_a_url() {
        for near_miss in ["not a url", "example.com", "www.example.com/path"] {
            assert_eq!(
                classify(near_miss, &utis(&[UTI_TEXT])),
                ClipKind::Text,
                "{near_miss} was treated as a URL"
            );
        }
    }

    #[test]
    fn a_mailto_link_is_a_url_and_a_bare_address_is_an_email() {
        assert_eq!(
            classify("mailto:someone@example.com", &utis(&[UTI_TEXT])),
            ClipKind::Url
        );
        assert_eq!(
            classify("someone@example.com", &utis(&[UTI_TEXT])),
            ClipKind::Email
        );
    }

    #[test]
    fn an_address_without_a_tld_or_with_two_at_signs_is_not_an_email() {
        for near_miss in ["a@b", "not@an@email.com", "@example.com"] {
            assert_eq!(
                classify(near_miss, &utis(&[UTI_TEXT])),
                ClipKind::Text,
                "{near_miss} was treated as an email"
            );
        }
    }

    #[test]
    fn braces_alone_are_not_json() {
        assert_eq!(classify("{not json}", &utis(&[UTI_TEXT])), ClipKind::Text);
    }

    #[test]
    fn a_bare_scalar_is_not_json_even_though_serde_accepts_it() {
        // `serde_json` parses `123` and `"str"` happily. Neither is a document,
        // and calling them JSON would put "pretty-print" on a number.
        assert_eq!(classify("123", &utis(&[UTI_TEXT])), ClipKind::Number);
        assert_eq!(classify("\"str\"", &utis(&[UTI_TEXT])), ClipKind::Text);
    }

    #[test]
    fn a_json_array_is_json() {
        assert_eq!(classify("[1, 2, 3]", &utis(&[UTI_TEXT])), ClipKind::Json);
    }

    #[test]
    fn prose_across_several_lines_is_not_code() {
        let prose = "Maccy users report a ten gigabyte database\n\
                     and about a gigabyte of resident memory.\n\
                     Old entries are never purged.";
        assert_eq!(classify(prose, &utis(&[UTI_TEXT])), ClipKind::Text);
    }

    #[test]
    fn indented_and_terminated_lines_are_code_without_a_keyword() {
        // The shape-based fallback: no marker word, but indentation plus a
        // terminated line is a combination prose does not produce.
        let yaml_ish = "root:\n  child: value;\n";
        assert_eq!(classify(yaml_ish, &utis(&[UTI_TEXT])), ClipKind::Code);
    }

    #[test]
    fn a_five_digit_hex_colour_is_not_a_colour() {
        for near_miss in ["#12345", "#ggg", "rgb(1,2)"] {
            assert_eq!(
                classify(near_miss, &utis(&[UTI_TEXT])),
                ClipKind::Text,
                "{near_miss} was treated as a colour"
            );
        }
    }

    #[test]
    fn functional_colour_notation_is_a_colour() {
        for color in ["rgb(30, 64, 175)", "rgba(30,64,175,0.5)", "hsl(220, 71%, 40%)"] {
            assert_eq!(
                classify(color, &utis(&[UTI_TEXT])),
                ClipKind::Color,
                "{color} was not treated as a colour"
            );
        }
    }

    #[test]
    fn a_version_string_is_not_a_number() {
        for near_miss in ["1.2.3", "12,34", "1 000"] {
            assert_eq!(
                classify(near_miss, &utis(&[UTI_TEXT])),
                ClipKind::Text,
                "{near_miss} was treated as a number"
            );
        }
    }

    #[test]
    fn thousands_separated_and_exponent_numbers_are_numbers() {
        for number in ["1,234,567", "6.02e23", "+42", "-0.5"] {
            assert_eq!(
                classify(number, &utis(&[UTI_TEXT])),
                ClipKind::Number,
                "{number} was not treated as a number"
            );
        }
    }

    // ── the two structural rules ─────────────────────────────────────────

    #[test]
    fn an_image_flavor_wins_over_any_accompanying_text() {
        // Some apps attach a filename to a screenshot. That must not turn the
        // screenshot into a File or a Url.
        assert_eq!(
            classify(
                "https://example.com/screenshot.png",
                &utis(&["public.png", UTI_TEXT])
            ),
            ClipKind::Image
        );
    }

    #[test]
    fn a_file_url_flavor_wins_over_the_paths_own_shape() {
        assert_eq!(
            classify("/Users/me/1234abc", &utis(&[UTI_FILE_URL, UTI_TEXT])),
            ClipKind::File
        );
    }

    #[test]
    fn a_specific_text_kind_beats_a_rich_flavor() {
        // A URL copied from Safari arrives as html + text. Calling it Html
        // would be true and useless — "open in browser" is the useful verb.
        assert_eq!(
            classify("https://example.com", &utis(&[UTI_HTML, UTI_TEXT])),
            ClipKind::Url
        );
        assert_eq!(
            classify("#1E40AF", &utis(&[UTI_RTF, UTI_TEXT])),
            ClipKind::Color
        );
    }

    #[test]
    fn rtf_outranks_html_when_the_text_is_unremarkable() {
        // Word and Pages put both on the pasteboard. RTF is the flavor that
        // round-trips formatting into other native apps, so it is the more
        // useful label of the two.
        assert_eq!(
            classify("Hello", &utis(&[UTI_HTML, UTI_RTF, UTI_TEXT])),
            ClipKind::Rtf
        );
    }

    #[test]
    fn an_empty_clip_with_no_flavors_is_text() {
        // Reachable when every enabled flavor read back empty. Text is always
        // true and always renderable; there is no error worth showing a user
        // who just pressed ⌘C.
        assert_eq!(classify("", &[]), ClipKind::Text);
        assert_eq!(classify("   \n  ", &utis(&[UTI_TEXT])), ClipKind::Text);
    }

    // ── meta ─────────────────────────────────────────────────────────────

    #[test]
    fn png_dimensions_come_from_the_ihdr_header() {
        let png = fake_png(800, 600);

        let meta = extract_meta(ClipKind::Image, "", &[("public.png".into(), png)], None);

        assert_eq!(meta["width"], 800);
        assert_eq!(meta["height"], 600);
        assert_eq!(meta["format"], "public.png");
    }

    #[test]
    fn gif_and_jpeg_dimensions_are_parsed_too() {
        let gif = fake_gif(120, 90);
        assert_eq!(image_dimensions("com.compuserve.gif", &gif), Some((120, 90)));

        let jpeg = fake_jpeg(1024, 768);
        assert_eq!(image_dimensions("public.jpeg", &jpeg), Some((1024, 768)));
    }

    #[test]
    fn tiff_dimensions_come_from_the_first_directory_in_either_byte_order() {
        // The format that made the thumbnail path worth extending: macOS puts
        // `public.tiff` ahead of PNG, so until this parsed, a screenshot had
        // neither a size in its meta nor a mark in the list.
        for little_endian in [true, false] {
            let tiff = fake_tiff(1512, 982, little_endian, 4);
            assert_eq!(
                image_dimensions("public.tiff", &tiff),
                Some((1512, 982)),
                "little_endian = {little_endian}"
            );
        }
    }

    #[test]
    fn tiff_dimensions_stored_as_shorts_are_read_as_shorts() {
        // Both types are legal for these two tags and both are in the wild:
        // ImageMagick writes SHORT for small images and LONG for large ones.
        // Reading a SHORT's 4-byte field as a LONG yields width × 65536.
        //
        // Both byte orders, because a SHORT is *left*-justified in that field
        // rather than stored at its natural offset — so big-endian is the case
        // where reading it at the wrong end of the field still parses, and
        // silently returns zero.
        for little_endian in [true, false] {
            let tiff = fake_tiff(640, 480, little_endian, 3);
            assert_eq!(
                image_dimensions("public.tiff", &tiff),
                Some((640, 480)),
                "little_endian = {little_endian}"
            );
        }
    }

    #[test]
    fn a_tiff_whose_directory_points_outside_the_file_reports_nothing() {
        // Any app can put anything on the pasteboard, and a TIFF's directory
        // offset is an arbitrary 32-bit number in the first eight bytes — the
        // one field in any of these formats that is a pointer.
        let mut tiff = fake_tiff(64, 64, true, 4);
        tiff[4..8].copy_from_slice(&0xFFFF_FFF0u32.to_le_bytes());

        assert_eq!(image_dimensions("public.tiff", &tiff), None);
    }

    #[test]
    fn bigtiff_reports_nothing_rather_than_a_misread_size() {
        // Version 43, not 42, and 64-bit offsets throughout. Nothing in the tree
        // decodes it, so claiming to know its size would only promise a
        // thumbnail that cannot be made.
        let bigtiff = b"II\x2B\x00\x08\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00".to_vec();

        assert_eq!(image_dimensions("public.tiff", &bigtiff), None);
    }

    #[test]
    fn bmp_dimensions_come_from_the_dib_header() {
        assert_eq!(image_dimensions("com.microsoft.bmp", &fake_bmp(320, 200, 40)), Some((320, 200)));
        // A negative height is a top-down bitmap, not a smaller one.
        assert_eq!(image_dimensions("com.microsoft.bmp", &fake_bmp(320, -200, 40)), Some((320, 200)));
        // BITMAPCOREHEADER keeps the pair as 16-bit values.
        assert_eq!(image_dimensions("com.microsoft.bmp", &fake_bmp(320, 200, 12)), Some((320, 200)));
        // A DIB header size no version ever used.
        assert_eq!(image_dimensions("com.microsoft.bmp", &fake_bmp(320, 200, 20)), None);
    }

    #[test]
    fn every_truncation_of_a_tiff_or_bmp_header_is_refused_without_panicking() {
        // The TIFF walk is the only header parse here that follows a pointer and
        // loops, so it is the one where an off-by-one reads past the end.
        for builder in [
            fake_tiff(4000, 3000, true, 4),
            fake_tiff(4000, 3000, false, 3),
            fake_bmp(4000, 3000, 40),
            fake_bmp(4000, -3000, 12),
        ] {
            for len in 0..builder.len() {
                // Whatever it answers, it must not panic and must not claim a
                // size it did not read.
                let seen = image_dimensions("", &builder[..len]);
                assert!(
                    seen.is_none() || seen == Some((4000, 3000)),
                    "a header truncated to {len} bytes reported {seen:?}"
                );
            }
        }
    }

    #[test]
    fn a_tiff_directory_with_an_absurd_entry_count_terminates_the_walk() {
        // 65,535 entries declared, none present. The walk is bounded by the
        // buffer, so this ends rather than reading 786 KB past the end.
        let mut tiff = fake_tiff(64, 64, true, 4);
        tiff[8..10].copy_from_slice(&u16::MAX.to_le_bytes());
        // The two real entries still come first, so the pair is found before the
        // buffer runs out — which is the interesting half: the walk must not
        // require the declared count to be honest.
        assert_eq!(image_dimensions("public.tiff", &tiff), Some((64, 64)));

        // And with the entries removed, it ends with `None` rather than a panic.
        assert_eq!(image_dimensions("public.tiff", &tiff[..10]), None);
    }

    #[test]
    fn an_unparseable_image_reports_no_dimensions_rather_than_zero() {
        // HEIC is captured by default (spec §7.4) but not parsed here. Showing
        // 0x0 would look like a corrupt image; omitting the key lets the UI
        // simply not show a size.
        let meta = extract_meta(
            ClipKind::Image,
            "",
            &[("public.heic".into(), vec![0u8; 64])],
            None,
        );

        assert!(meta.get("width").is_none());
        assert_eq!(meta["byteSize"], 64);
    }

    #[test]
    fn an_image_carries_a_data_url_thumbnail_in_its_meta() {
        // The gap this closes: `format.ts`'s `thumbnailSrc` has always read
        // `meta.thumbnail`, and nothing wrote it, so every image rendered as a
        // blank mark.
        let meta = extract_meta(
            ClipKind::Image,
            "",
            &[("public.png".into(), thumbnail::png_fixture(120, 80))],
            None,
        );

        let url = meta["thumbnail"].as_str().expect("a thumbnail data URL");
        assert!(url.starts_with("data:image/"), "the renderer requires this prefix");
        assert!(url.len() <= thumbnail::MAX_DATA_URL_BYTES);
    }

    #[test]
    fn the_thumbnail_comes_from_a_decodable_flavor_even_when_it_is_not_the_first() {
        // macOS routinely puts TIFF ahead of PNG on the pasteboard. `format`
        // describes the primary flavor, but the mark should still be drawn.
        let meta = extract_meta(
            ClipKind::Image,
            "",
            &[
                ("public.tiff".into(), b"II*\0 not really a tiff".to_vec()),
                ("public.png".into(), thumbnail::png_fixture(64, 64)),
            ],
            None,
        );

        assert_eq!(meta["format"], "public.tiff", "the primary flavor is unchanged");
        assert!(meta["thumbnail"].as_str().unwrap().starts_with("data:image/"));
    }

    #[test]
    fn an_undecodable_image_gets_meta_without_a_thumbnail_key() {
        // Absent, not empty or a placeholder: `thumbnailSrc` returns null for
        // anything that is not a data URL, and the row falls back to the kind
        // glyph. A HEIC clip is still stored, searchable and pasteable.
        let meta = extract_meta(ClipKind::Image, "", &[("public.heic".into(), vec![0u8; 512])], None);

        assert!(meta.get("thumbnail").is_none());
        assert_eq!(meta["byteSize"], 512);
    }

    #[test]
    fn a_truncated_png_header_does_not_panic() {
        // Clipboard bytes are attacker-influenced in the sense that any app can
        // put anything on the pasteboard. Every header read is bounds-checked.
        for len in 0..24 {
            let truncated = fake_png(4, 4)[..len].to_vec();
            assert_eq!(image_dimensions("public.png", &truncated), None);
        }
    }

    #[test]
    fn a_jpeg_with_no_frame_header_terminates_the_scan() {
        let junk = vec![0xFF, 0xD8, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF];
        assert_eq!(image_dimensions("public.jpeg", &junk), None);
    }

    #[test]
    fn file_meta_decodes_percent_escapes_into_usable_paths() {
        let text = "file:///Users/me/My%20Documents/notes.txt\nfile:///tmp/b.txt";

        let meta = extract_meta(ClipKind::File, text, &[(UTI_FILE_URL.into(), vec![])], None);

        assert_eq!(meta["fileCount"], 2);
        assert_eq!(
            meta["filePaths"][0],
            "/Users/me/My Documents/notes.txt"
        );
    }

    #[test]
    fn a_bare_posix_path_is_kept_as_is() {
        assert_eq!(
            file_paths("/Users/me/notes.txt"),
            vec!["/Users/me/notes.txt".to_string()]
        );
    }

    #[test]
    fn a_percent_sign_before_a_plus_is_not_an_escape() {
        // Found by the `codec` fuzz target: `u8::from_str_radix("+4", 16)` is 4, so `%+4` became
        // a control character and the path no longer named the file. Only two hex digits are
        // an escape, which is also how `actions::codec::decode_percent` reads one.
        assert_eq!(file_paths("file:///tmp/100%+4%20off.txt"), vec!["/tmp/100%+4 off.txt".to_string()]);
        assert_eq!(file_paths("file:///tmp/%-1"), vec!["/tmp/%-1".to_string()]);
    }

    #[test]
    fn a_fractional_channel_paints_the_swatch_it_converts_to() {
        // Found by the `color` fuzz target. The swatch truncated a channel and the ⌘K converter
        // rounds it, so `rgb(0.5, 0, 0)` painted `#000000` beside a "Convert to hex" that
        // answered `#010000`.
        for (input, hex) in [("rgb(0.5, 0, 0)", "#010000"), ("rgb(127.98 0 2.95 / 1)", "#800003")] {
            assert_eq!(normalize_color(input).as_deref(), Some(hex), "{input}");
            assert_eq!(crate::actions::color::parse(input).unwrap().to_hex(), hex, "{input}");
        }
    }

    #[test]
    fn only_a_colour_the_converter_reads_is_classified_as_one() {
        // Found by the `color` fuzz target: these were `Color`, so ⌘K offered conversions that
        // could only fail — a bare `.` as a number, and a hue with `%`.
        for text in ["rgb(82 1 28/.)", "rgb(., 1, 2)", "hsl(10%, 20%, 30%)"] {
            assert_ne!(classify(text, &utis(&[UTI_TEXT])), ClipKind::Color, "{text}");
        }
        for text in ["rgb(30, 64, 175)", "rgba(30,64,175,.5)", "rgb(30 64 175 / 50%)", "hsl(225, 71%, 40%)", "HSLA(-10, 1.5%, 3.%, 1)"] {
            assert_eq!(classify(text, &utis(&[UTI_TEXT])), ClipKind::Color, "{text}");
            assert!(crate::actions::color::parse(text).is_ok(), "{text}");
        }
    }

    #[test]
    fn a_colour_spelled_with_another_scripts_digit_or_letter_is_not_classified_as_one() {
        // Found by the `color` fuzz target: `\d` is any Unicode digit (here Arabic-Indic four), and
        // `(?i)` folds the long s `ſ` into `s`, so these were `Color` — and `actions::color`, which
        // reads ASCII, refused every conversion ⌘K offered on them.
        for text in ["hsla(111,٤01\n 28%\n)", "rgb(١٢, 0, 0)", "rgb(1, 2, ३)", "hſl(225, 71%, 40%)", "HſLA(0, 1%, 2%, 1)"] {
            assert!(crate::actions::color::parse(text).is_err(), "the premise: the converter refuses {text:?}");
            assert_ne!(classify(text, &utis(&[UTI_TEXT])), ClipKind::Color, "{text:?}");
        }
        // Space of another kind is still space: the converter trims it as the classifier skips it.
        for text in ["rgb(\u{a0}30, 64, 175\u{2003})", "hsl(225,\u{3000}71%, 40%)"] {
            assert_eq!(classify(text, &utis(&[UTI_TEXT])), ClipKind::Color, "{text:?}");
            assert!(crate::actions::color::parse(text).is_ok(), "{text:?}");
        }
    }

    #[test]
    fn colour_meta_normalises_every_accepted_form() {
        assert_eq!(normalize_color("#ABC").as_deref(), Some("#aabbcc"));
        assert_eq!(normalize_color("#1E40AF").as_deref(), Some("#1e40af"));
        assert_eq!(
            normalize_color("rgb(30, 64, 175)").as_deref(),
            Some("#1e40af")
        );
        assert_eq!(
            normalize_color("rgba(30,64,175,0.5)").as_deref(),
            Some("#1e40af")
        );
        // Percentages and hsl() are not losslessly convertible here, so the UI
        // is told nothing rather than something wrong.
        assert_eq!(normalize_color("rgb(10%, 20%, 30%)"), None);
        assert_eq!(normalize_color("hsl(220, 71%, 40%)"), None);
    }

    #[test]
    fn url_meta_extracts_the_host_without_userinfo() {
        assert_eq!(url_host("https://Example.COM/a/b?c=1").as_deref(), Some("example.com"));
        assert_eq!(
            url_host("ssh://git@github.com:22/repo").as_deref(),
            Some("github.com:22")
        );
        assert_eq!(url_host("not a url"), None);
    }

    #[test]
    fn text_shape_meta_is_present_for_every_text_bearing_kind() {
        let meta = extract_meta(ClipKind::Text, "one\ntwo\nthree", &[], None);

        assert_eq!(meta["lineCount"], 3);
        assert_eq!(meta["charCount"], 13);
    }

    #[test]
    fn rich_flavors_are_recorded_so_the_ui_can_offer_paste_with_formatting() {
        let meta = extract_meta(
            ClipKind::Rtf,
            "Hello",
            &[(UTI_RTF.into(), vec![1]), (UTI_TEXT.into(), vec![2])],
            None,
        );

        assert_eq!(meta["richFlavors"], serde_json::json!(["public.rtf"]));
    }

    #[test]
    fn git_sha_meta_says_whether_it_is_abbreviated() {
        let full = extract_meta(
            ClipKind::GitSha,
            "74a2713bdb1c9a5a4b1e2f3c4d5e6f708192a3b4",
            &[],
            None,
        );
        let short = extract_meta(ClipKind::GitSha, "1234abc", &[], None);

        assert_eq!(full["abbreviated"], false);
        assert_eq!(short["abbreviated"], true);
    }

    // ── fixture builders ─────────────────────────────────────────────────

    fn fake_png(width: u32, height: u32) -> Vec<u8> {
        let mut png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        png.extend_from_slice(&13u32.to_be_bytes()); // IHDR length
        png.extend_from_slice(b"IHDR");
        png.extend_from_slice(&width.to_be_bytes());
        png.extend_from_slice(&height.to_be_bytes());
        png.extend_from_slice(&[8, 6, 0, 0, 0]); // bit depth, colour type, ...
        png
    }

    fn fake_gif(width: u16, height: u16) -> Vec<u8> {
        let mut gif = b"GIF89a".to_vec();
        gif.extend_from_slice(&width.to_le_bytes());
        gif.extend_from_slice(&height.to_le_bytes());
        gif.extend_from_slice(&[0x70, 0x00, 0x00]);
        gif
    }

    fn fake_jpeg(width: u16, height: u16) -> Vec<u8> {
        // SOI, an APP0 segment to prove the scan skips segments, then SOF0.
        let mut jpeg = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x04, 0x00, 0x00];
        jpeg.extend_from_slice(&[0xFF, 0xC0, 0x00, 0x11, 0x08]);
        jpeg.extend_from_slice(&height.to_be_bytes());
        jpeg.extend_from_slice(&width.to_be_bytes());
        jpeg.extend_from_slice(&[0x03, 0x01, 0x22, 0x00]);
        jpeg
    }

    /// A TIFF header and one directory, with no pixel data behind it.
    ///
    /// `value_type` is 3 (SHORT) or 4 (LONG); both are legal for these tags.
    /// A directory entry the walk must skip goes first, so a parser that assumed
    /// ImageWidth is entry zero would fail rather than pass by luck.
    fn fake_tiff(width: u32, height: u32, little_endian: bool, value_type: u16) -> Vec<u8> {
        let short = |v: u16| {
            if little_endian { v.to_le_bytes() } else { v.to_be_bytes() }
        };
        let long = |v: u32| {
            if little_endian { v.to_le_bytes() } else { v.to_be_bytes() }
        };

        let mut out = Vec::new();
        out.extend_from_slice(if little_endian { b"II\x2A\x00" } else { b"MM\x00\x2A" });
        out.extend_from_slice(&long(8)); // the directory starts immediately
        out.extend_from_slice(&short(3)); // three entries

        // NewSubfileType (0x00FE), which carries no dimensions and must be
        // stepped over. Tags are written in ascending order, as the spec asks.
        for (tag, value) in [(0x00FEu16, 0u32), (0x0100, width), (0x0101, height)] {
            out.extend_from_slice(&short(tag));
            out.extend_from_slice(&short(if tag == 0x00FE { 4 } else { value_type }));
            out.extend_from_slice(&long(1)); // one value
            // The 4-byte field holds the value inline, and the spec left-justifies
            // it: a SHORT occupies the *first* two bytes in the file's byte
            // order, whichever order that is, and the remaining two are unused.
            if tag != 0x00FE && value_type == 3 {
                out.extend_from_slice(&short(value as u16));
                out.extend_from_slice(&[0, 0]);
            } else {
                out.extend_from_slice(&long(value));
            }
        }
        out.extend_from_slice(&long(0)); // no second directory
        out
    }

    /// A BMP file header and DIB header, with no pixel data behind it.
    /// `dib_len` selects the header version: 12 is BITMAPCOREHEADER, 40 is
    /// BITMAPINFOHEADER.
    fn fake_bmp(width: i32, height: i32, dib_len: u32) -> Vec<u8> {
        let mut out = b"BM".to_vec();
        out.extend_from_slice(&(14 + dib_len).to_le_bytes()); // file size
        out.extend_from_slice(&0u32.to_le_bytes()); // two reserved u16s
        out.extend_from_slice(&(14 + dib_len).to_le_bytes()); // pixel data offset
        out.extend_from_slice(&dib_len.to_le_bytes());
        if dib_len == 12 {
            out.extend_from_slice(&(width as i16).to_le_bytes());
            out.extend_from_slice(&(height as i16).to_le_bytes());
            out.extend_from_slice(&1u16.to_le_bytes()); // planes
            out.extend_from_slice(&24u16.to_le_bytes()); // bits per pixel
        } else {
            out.extend_from_slice(&width.to_le_bytes());
            out.extend_from_slice(&height.to_le_bytes());
            out.extend_from_slice(&1u16.to_le_bytes());
            out.extend_from_slice(&24u16.to_le_bytes());
            // compression through to the palette counts.
            out.resize(14 + dib_len as usize, 0);
        }
        out
    }
}
