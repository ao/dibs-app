//! "Take me back", the capture half: the page a copy came from, as the browser put it on the
//! pasteboard.
//!
//! ## What each browser puts there (read at source, 2026-10-27)
//!
//! | Browser | Type | Holds | Read here |
//! |---|---|---|---|
//! | Chrome, Edge, Brave, Arc | `org.chromium.source-url` | the **main frame's** URL, an `NSString` (`setString:forType:`), so UTF-8 bytes | yes |
//! | Safari (WebKit) | `com.apple.webarchive` / `Apple Web Archive pasteboard type` | a binary plist; the URL is `WebMainResource → WebResourceURL`, the selection's frame | yes, within [`WEBARCHIVE_READ_MAX`] |
//! | Safari | `com.apple.WebKit.custom-pasteboard-data` | the **origin** only (`scheme://host`) | no |
//! | Firefox | — | nothing: `text/x-moz-url-priv` is not exported to the macOS pasteboard, and holds only the origin since Bug 2067254 | — |
//!
//! Sources: Chromium `ui/base/clipboard/clipboard_constants_mac.mm` (the type) and
//! `clipboard_mac.mm`'s `WritePortableAndPlatformRepresentationsInternal` (the write, ~M121);
//! WebKit `Source/WebCore/platform/mac/PasteboardMac.mm` (`Pasteboard::write`) and
//! `LegacyWebArchive.cpp` (the archive's keys); Firefox `dom/base/nsCopySupport.cpp` and
//! `widget/cocoa/nsClipboard.mm` (`PasteboardDictFromTransferable`, which drops the types it does
//! not know). Memopila (`SourcePage.swift`) reads the same two, in the same order.
//!
//! ## What is kept, and what is not
//!
//! - **Only `http` and `https`.** Electron apps write their own page (`app://obsidian.md/…`),
//!   Mail's web views `x-webdoc://<uuid>`; neither is a place to go back to.
//! - **No credentials and no fragment** ([`sanitize`]): the userinfo is dropped, and so is any
//!   query parameter named like a credential (`token`, `signature`, `X-Amz-…`), because a signed
//!   link copied from a page is the link's secret. The fragment goes because the link Dibs
//!   opens carries its own (`#:~:text=`), and an app's `#access_token=…` would otherwise be kept.
//! - **Never for a concealed copy**, even one the gate lets in: an app on
//!   `clipboard.concealedTypeExceptions` (Firefox's private windows mark every copy concealed)
//!   gets its copy recorded, and not the page a private window was showing.
//! - **What it cannot tell apart, named.** Chromium writes the URL for an Incognito window's copy
//!   too, with no public marker on the pasteboard to say so (it sets
//!   `NSPasteboardContentsCurrentHostOnly` and a private expiry, neither readable), and Safari's
//!   Private Browsing writes the same types with an expiry. The answer is the setting,
//!   `recall.sourceUrls`, whose tooltip says so, and the ignored-apps list, which the gate applies
//!   first.
//! - **Safari's archive can be large**: it inlines the page's images and CSS. It is read only for
//!   a copy made in a WebKit browser ([`WEBKIT_BROWSERS`]) — `dataForType:` transfers the whole
//!   flavour whatever bound `read_at_most` is given, so Mail's or Notes' archives are not fetched
//!   at all — and one over [`WEBARCHIVE_READ_MAX`] is not copied into Rust. The URL is the frame's
//!   *response* URL, so a page that changed its address with `pushState` reports the one it loaded
//!   at.
//! - **The archive is another application's bytes**, read with a budget ([`bplist`]): the three
//!   objects the URL needs, found through the binary plist's offset table, and nothing else
//!   followed. A general parser follows every shared reference, so a kilobyte can be a million
//!   values. And it is parsed after the capture's turn is over ([`RawSource::parse`]), never while
//!   Dibs's own paste waits on the pasteboard reads.

use crate::contracts::Clip;
use crate::platform::{Clipboard, FlavorRead, CONCEALED_UTIS};
use crate::settings::Settings;
use serde_json::Value;

/// Chromium's type: the main frame's URL.
pub const UTI_CHROMIUM_SOURCE_URL: &str = "org.chromium.source-url";
/// WebKit's archive, under its UTI.
pub const UTI_WEBARCHIVE: &str = "com.apple.webarchive";
/// The same archive under its pre-UTI name, which WebKit writes beside it (identical bytes).
pub const UTI_WEBARCHIVE_LEGACY: &str = "Apple Web Archive pasteboard type";

/// The longest URL kept, in bytes — what Memopila keeps too, and longer than any page a person
/// would want back. A longer one is dropped rather than cut: half a URL opens the wrong page.
pub const SOURCE_URL_MAX_BYTES: usize = 2_048;
/// The most of Chromium's type read. The URL is the whole flavour, so anything longer than a
/// URL that could be kept is not one worth reading.
pub const CHROMIUM_READ_MAX: u64 = 8 * 1024;
/// The most of Safari's web archive read. It inlines the page's images, so it can be tens of
/// megabytes (Maccy's own comment); past this the copy keeps no page rather than paying for
/// the whole archive on the capture thread.
pub const WEBARCHIVE_READ_MAX: u64 = 8 * 1024 * 1024;

/// The applications whose copies may carry a web archive worth reading: Safari, its Technology
/// Preview, and Orion, the WebKit browsers. By bundle id, case-insensitively.
pub const WEBKIT_BROWSERS: &[&str] = &["com.apple.Safari", "com.apple.SafariTechnologyPreview", "com.kagi.kagimacOS"];

/// The page a copy came from, already [`sanitize`]d.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourcePage {
    pub url: String,
}

/// Whether the copy's page is recorded at all: `recall.sourceUrls`, on unless turned off.
pub fn enabled(settings: &Settings) -> bool {
    settings.get_bool(super::KEY_SOURCE_URLS).unwrap_or(true)
}

/// What was read off the pasteboard for the page, not yet looked at — [`read_raw`]'s answer, and
/// [`RawSource::parse`]'s input once the capture's turn is over.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RawSource {
    Chromium(Vec<u8>),
    WebArchive(Vec<u8>),
}

impl RawSource {
    /// The page, or `None` for bytes that do not name one Dibs keeps. Bounded work whatever the
    /// bytes are ([`bplist`]); called off the capture's turn.
    pub fn parse(self) -> Option<SourcePage> {
        let url = match self {
            Self::Chromium(bytes) => from_chromium(&bytes),
            Self::WebArchive(bytes) => from_webarchive(&bytes),
        };
        url.map(|url| SourcePage { url })
    }
}

/// The bytes that name the page this copy came from, read off the pasteboard.
///
/// **Call only once the gate has cleared the copy** (`capture::filter::should_capture`): this is
/// a data read, and a copy the gate refused — concealed, or from an ignored app — must keep
/// nothing, its page included. `types` is the list the gate decided on; a type not on it is not
/// read, so a copy with neither browser's type costs no read at all. `frontmost` is the copying
/// application's bundle id: the archive is read only from a [`WEBKIT_BROWSERS`] one.
pub fn read_raw(
    clipboard: &dyn Clipboard,
    types: &[String],
    settings: &Settings,
    frontmost: Option<&str>,
) -> Option<RawSource> {
    if !enabled(settings) {
        return None;
    }
    // A copy marked concealed keeps no page, whoever let the copy itself in.
    if types.iter().any(|t| CONCEALED_UTIS.iter().any(|c| c.eq_ignore_ascii_case(t))) {
        return None;
    }
    let has = |uti: &str| types.iter().any(|t| t == uti);

    // Chromium's first: it is the main frame's URL, a few bytes, and what Chrome means by "the
    // page". Nothing writes both.
    if has(UTI_CHROMIUM_SOURCE_URL) {
        if let FlavorRead::Bytes(bytes) = clipboard.read_at_most(UTI_CHROMIUM_SOURCE_URL, CHROMIUM_READ_MAX) {
            return Some(RawSource::Chromium(bytes));
        }
    }
    let webkit = frontmost.is_some_and(|id| WEBKIT_BROWSERS.iter().any(|b| b.eq_ignore_ascii_case(id)));
    if !webkit {
        return None;
    }
    // One read of the archive, whichever name it was found under: the two are the same bytes,
    // and a second read of a large one is the cost this module bounds.
    let uti = [UTI_WEBARCHIVE, UTI_WEBARCHIVE_LEGACY].into_iter().find(|uti| has(uti))?;
    match clipboard.read_at_most(uti, WEBARCHIVE_READ_MAX) {
        FlavorRead::Bytes(bytes) => Some(RawSource::WebArchive(bytes)),
        FlavorRead::Absent | FlavorRead::TooLarge { .. } => None,
    }
}

/// [`read_raw`] and [`RawSource::parse`] at once — for a caller with no turn to keep short.
pub fn read(
    clipboard: &dyn Clipboard,
    types: &[String],
    settings: &Settings,
    frontmost: Option<&str>,
) -> Option<SourcePage> {
    read_raw(clipboard, types, settings, frontmost).and_then(RawSource::parse)
}

/// Record the page in a new clip's `meta`.
pub fn annotate(meta: &mut Value, page: Option<SourcePage>) {
    if let (Some(page), Some(map)) = (page, meta.as_object_mut()) {
        map.insert(super::META_SOURCE_URL.to_owned(), Value::String(page.url));
    }
}

/// Chromium's flavour: the URL spec as UTF-8. Tolerates a trailing NUL and whitespace.
pub fn from_chromium(bytes: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(bytes).ok()?;
    sanitize(text.trim_matches(|c: char| c == '\0' || c.is_whitespace()))
}

/// WebKit's archive: `WebMainResource → WebResourceURL`, found with [`bplist`].
///
/// The bytes are another application's; anything that is not a binary plist of that shape is no
/// page and never an error, and no input costs more than a pass over the dictionaries on the way.
pub fn from_webarchive(bytes: &[u8]) -> Option<String> {
    let doc = bplist::Doc::parse(bytes)?;
    let main = doc.lookup(doc.top(), "WebMainResource")?;
    let url = doc.lookup(main, "WebResourceURL")?;
    sanitize(&doc.string(url, SOURCE_URL_MAX_BYTES * 4)?)
}

/// The few lines of a binary property list `from_webarchive` needs, and no more.
///
/// A `bplist00` ends with a 32-byte trailer naming the offset table; the table gives each
/// object's offset; a dictionary is a count, then its keys' references, then its values'. Two
/// lookups by key and one string — every offset, reference and count checked against the bytes
/// before it is used, nothing recursive, nothing allocated but the strings compared. `plist`'s
/// general reader follows every shared reference, which is how a kilobyte became a million values.
pub(crate) mod bplist {
    /// Big-endian unsigned integer of at most eight bytes.
    fn be(bytes: &[u8]) -> Option<u64> {
        (bytes.len() <= 8).then(|| bytes.iter().fold(0u64, |acc, b| (acc << 8) | u64::from(*b)))
    }

    pub struct Doc<'a> {
        bytes: &'a [u8],
        offset_size: usize,
        ref_size: usize,
        count: usize,
        table: usize,
        top: usize,
    }

    impl<'a> Doc<'a> {
        pub fn parse(bytes: &'a [u8]) -> Option<Self> {
            if bytes.len() < 8 + 32 || &bytes[..8] != b"bplist00" {
                return None;
            }
            let trailer = &bytes[bytes.len() - 32..];
            let offset_size = usize::from(trailer[6]);
            let ref_size = usize::from(trailer[7]);
            if !(1..=8).contains(&offset_size) || !(1..=8).contains(&ref_size) {
                return None;
            }
            let count = usize::try_from(be(&trailer[8..16])?).ok()?;
            let top = usize::try_from(be(&trailer[16..24])?).ok()?;
            let table = usize::try_from(be(&trailer[24..32])?).ok()?;
            let table_end = table.checked_add(count.checked_mul(offset_size)?)?;
            if count == 0 || top >= count || table < 8 || table_end > bytes.len() - 32 {
                return None;
            }
            Some(Self { bytes, offset_size, ref_size, count, table, top })
        }

        pub fn top(&self) -> usize {
            self.top
        }

        fn offset(&self, object: usize) -> Option<usize> {
            if object >= self.count {
                return None;
            }
            let at = self.table + object * self.offset_size;
            let offset = usize::try_from(be(self.bytes.get(at..at + self.offset_size)?)?).ok()?;
            (8..self.table).contains(&offset).then_some(offset)
        }

        /// An object's type nibble, its length and where its contents begin.
        fn header(&self, object: usize) -> Option<(u8, usize, usize)> {
            let at = self.offset(object)?;
            let marker = *self.bytes.get(at)?;
            let (kind, short) = (marker >> 4, usize::from(marker & 0x0F));
            if short != 0x0F {
                return Some((kind, short, at + 1));
            }
            let int = *self.bytes.get(at + 1)?;
            if int >> 4 != 0x1 || int & 0x0F > 3 {
                return None;
            }
            let width = 1usize << (int & 0x0F);
            let len = usize::try_from(be(self.bytes.get(at + 2..at + 2 + width)?)?).ok()?;
            Some((kind, len, at + 2 + width))
        }

        fn reference(&self, at: usize) -> Option<usize> {
            usize::try_from(be(self.bytes.get(at..at + self.ref_size)?)?).ok()
        }

        /// An ASCII or UTF-16 string of at most `max` characters.
        pub fn string(&self, object: usize, max: usize) -> Option<String> {
            let (kind, len, at) = self.header(object)?;
            if len > max {
                return None;
            }
            match kind {
                0x5 => {
                    let bytes = self.bytes.get(at..at.checked_add(len)?)?;
                    bytes.is_ascii().then(|| String::from_utf8_lossy(bytes).into_owned())
                }
                0x6 => {
                    let bytes = self.bytes.get(at..at.checked_add(len.checked_mul(2)?)?)?;
                    let units: Vec<u16> = bytes.chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
                    String::from_utf16(&units).ok()
                }
                _ => None,
            }
        }

        /// The value under `key` in the dictionary `object`.
        pub fn lookup(&self, object: usize, key: &str) -> Option<usize> {
            let (kind, len, at) = self.header(object)?;
            if kind != 0xD || len > self.count {
                return None;
            }
            let values = at.checked_add(len.checked_mul(self.ref_size)?)?;
            (0..len).find_map(|i| {
                let k = self.reference(at + i * self.ref_size)?;
                (self.string(k, 64).as_deref() == Some(key))
                    .then(|| self.reference(values + i * self.ref_size))
                    .flatten()
            })
        }
    }
}

/// Query parameter names that carry a credential. Compared case-insensitively; a name that
/// *contains* one of [`CREDENTIAL_PARTS`] counts too (`access_token`, `X-Goog-Signature`).
/// `code` and `state` are OAuth's: a redirect copied mid-sign-in carries the one-time code that
/// trades for a token, and the state that binds it to the session.
const CREDENTIAL_NAMES: &[&str] = &["key", "sig", "auth", "pwd", "sid", "session", "sessionid", "otp", "code", "state"];
const CREDENTIAL_PARTS: &[&str] = &["token", "secret", "password", "passwd", "signature", "apikey", "api_key", "credential"];
const CREDENTIAL_PREFIXES: &[&str] = &["x-amz-", "x-goog-"];

fn is_credential_param(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    CREDENTIAL_NAMES.contains(&name.as_str())
        || CREDENTIAL_PARTS.iter().any(|part| name.contains(part))
        || CREDENTIAL_PREFIXES.iter().any(|prefix| name.starts_with(prefix))
}

/// A page URL as Dibs keeps it, or `None` for one it does not keep.
///
/// `http`/`https` with a host; no userinfo; no fragment; no credential-named query parameter;
/// at most [`SOURCE_URL_MAX_BYTES`]. Parsed with `url`, the parser reqwest and the AI layer's
/// redaction already trust (`ai::provider::redacted_url`), so "what the host is" is decided once.
pub fn sanitize(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.is_empty() || raw.len() > SOURCE_URL_MAX_BYTES * 4 {
        return None;
    }
    let mut url = url::Url::parse(raw).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    if url.host_str().is_none_or(str::is_empty) {
        return None;
    }
    // Both setters only fail for a URL that cannot have a username (no host), excluded above.
    let _ = url.set_username("");
    let _ = url.set_password(None);
    url.set_fragment(None);
    if url.query().is_some() {
        let pairs: Vec<(String, String)> = url
            .query_pairs()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        // Rewritten only when something is removed: re-serialising an untouched query can
        // change how it is spelled (`%20` for `+`), and some servers care.
        if pairs.iter().any(|(k, _)| is_credential_param(k)) {
            let kept: Vec<&(String, String)> = pairs.iter().filter(|(k, _)| !is_credential_param(k)).collect();
            if kept.is_empty() {
                url.set_query(None);
            } else {
                url.query_pairs_mut().clear().extend_pairs(kept.iter().map(|(k, v)| (k, v)));
            }
        } else if url.query() == Some("") {
            url.set_query(None);
        }
    }
    let out = url.to_string();
    (out.len() <= SOURCE_URL_MAX_BYTES).then_some(out)
}

/// The host a row shows for a page — `example.com`, without `www.`.
pub fn host(url: &str) -> Option<String> {
    let parsed = url::Url::parse(url).ok()?;
    let host = parsed.host_str()?;
    Some(host.strip_prefix("www.").unwrap_or(host).to_owned())
}

/// The page a clip came from, as stored — or `None` for a clip that has none, and **always**
/// `None` for a hidden one, whatever its `meta` holds.
///
/// Re-sanitised on the way out, so a value written by anything other than [`annotate`] (a sync
/// merge, a hand-edited database) is held to the same rules before it is opened or pasted.
pub fn of_clip(clip: &Clip) -> Option<String> {
    if crate::store::clips::is_secret(clip) {
        return None;
    }
    clip.meta
        .get(super::META_SOURCE_URL)
        .and_then(Value::as_str)
        .and_then(sanitize)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::fake::FakeClipboard;

    fn settings() -> (tempfile::TempDir, Settings) {
        let dir = tempfile::tempdir().unwrap();
        let s = Settings::load(dir.path());
        (dir, s)
    }

    fn types(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    /// A web archive as WebKit writes one for a selection: a binary plist whose main resource
    /// names the frame's URL, and whose subresources carry the page's images inline.
    fn webarchive(url: &str) -> Vec<u8> {
        let mut main = plist::Dictionary::new();
        main.insert("WebResourceURL".into(), plist::Value::String(url.into()));
        main.insert("WebResourceMIMEType".into(), plist::Value::String("text/html".into()));
        main.insert("WebResourceData".into(), plist::Value::Data(b"<p>selected</p>".to_vec()));
        let mut sub = plist::Dictionary::new();
        sub.insert("WebResourceURL".into(), plist::Value::String("https://cdn.example.com/a.png".into()));
        sub.insert("WebResourceData".into(), plist::Value::Data(vec![0x89, b'P', b'N', b'G']));
        let mut root = plist::Dictionary::new();
        root.insert("WebMainResource".into(), plist::Value::Dictionary(main));
        root.insert("WebSubresources".into(), plist::Value::Array(vec![plist::Value::Dictionary(sub)]));
        let mut out = Vec::new();
        plist::Value::Dictionary(root).to_writer_binary(&mut out).unwrap();
        out
    }

    #[test]
    fn chrome_s_type_is_read_as_utf8_and_kept() {
        assert_eq!(
            from_chromium(b"https://en.wikipedia.org/wiki/Corvidae\0").as_deref(),
            Some("https://en.wikipedia.org/wiki/Corvidae")
        );
        assert_eq!(from_chromium(&[0xff, 0xfe, 0x00]), None);
    }

    #[test]
    fn safari_s_archive_gives_its_main_resource_url() {
        assert_eq!(
            from_webarchive(&webarchive("https://developer.apple.com/documentation/vision")).as_deref(),
            Some("https://developer.apple.com/documentation/vision")
        );
        // Not a plist, a plist of another shape, and a truncated one are no page.
        assert_eq!(from_webarchive(b"not a plist"), None);
        let mut other = Vec::new();
        plist::Value::Array(vec![]).to_writer_binary(&mut other).unwrap();
        assert_eq!(from_webarchive(&other), None);
        let whole = webarchive("https://example.com/");
        assert_eq!(from_webarchive(&whole[..whole.len() / 2]), None);
    }

    #[test]
    fn only_a_web_page_is_a_place_to_go_back_to() {
        for raw in [
            "app://obsidian.md/index.html",
            "vscode-file://vscode-app/index.html",
            "x-webdoc://5D5B6C2F-0000",
            "file:///Users/someone/secret.txt",
            "about:blank",
            "javascript:alert(1)",
            "data:text/html,hi",
            "chrome://settings",
            "https://",
            "",
            "   ",
            "not a url",
        ] {
            assert_eq!(sanitize(raw), None, "{raw:?}");
        }
    }

    #[test]
    fn credentials_and_the_fragment_are_never_kept() {
        assert_eq!(
            sanitize("https://user:hunter2@example.com/a#section").as_deref(),
            Some("https://example.com/a")
        );
        assert_eq!(
            sanitize("https://bucket.s3.amazonaws.com/f.pdf?X-Amz-Signature=abc&X-Amz-Credential=k&v=2").as_deref(),
            Some("https://bucket.s3.amazonaws.com/f.pdf?v=2")
        );
        assert_eq!(
            sanitize("https://app.example.com/cb?access_token=sk-123&page=2").as_deref(),
            Some("https://app.example.com/cb?page=2")
        );
        assert_eq!(sanitize("https://example.com/r?token=abc").as_deref(), Some("https://example.com/r"));
        // An app's token in the fragment goes with the fragment.
        assert_eq!(
            sanitize("https://app.example.com/#access_token=sk-123").as_deref(),
            Some("https://app.example.com/")
        );
    }

    #[test]
    fn oauth_s_code_and_state_are_credentials_too() {
        assert_eq!(
            sanitize("https://app.example.com/callback?code=4/0AY0e-g7&state=xyz&lang=en").as_deref(),
            Some("https://app.example.com/callback?lang=en")
        );
        assert_eq!(
            sanitize("https://app.example.com/cb?id_token=eyJ&access_token=ya29").as_deref(),
            Some("https://app.example.com/cb")
        );
    }

    #[test]
    fn an_ordinary_query_is_kept_exactly_as_it_was_spelled() {
        assert_eq!(
            sanitize("https://www.google.com/search?q=jackdaw+bird&hl=en").as_deref(),
            Some("https://www.google.com/search?q=jackdaw+bird&hl=en")
        );
    }

    #[test]
    fn a_url_too_long_to_keep_is_dropped_rather_than_cut() {
        let long = format!("https://example.com/{}", "a".repeat(SOURCE_URL_MAX_BYTES));
        assert_eq!(sanitize(&long), None);
    }

    #[test]
    fn the_host_drops_www() {
        assert_eq!(host("https://www.example.com/a").as_deref(), Some("example.com"));
        assert_eq!(host("https://docs.rs/x").as_deref(), Some("docs.rs"));
    }

    #[test]
    fn a_copy_from_chrome_is_read_once_and_a_copy_without_a_browser_type_is_not_read() {
        let (_d, s) = settings();
        let clip = FakeClipboard::new();
        clip.set_contents(&[
            ("public.utf8-plain-text", b"the selected words".to_vec()),
            (UTI_CHROMIUM_SOURCE_URL, b"https://example.com/post".to_vec()),
        ]);
        let t = types(&["public.utf8-plain-text", UTI_CHROMIUM_SOURCE_URL]);
        clip.reset_read_count();
        assert_eq!(read(&clip, &t, &s, Some("com.apple.Safari")), Some(SourcePage { url: "https://example.com/post".into() }));
        assert_eq!(clip.read_call_count(), 1);

        clip.set_text("plain copy");
        clip.reset_read_count();
        assert_eq!(read(&clip, &types(&["public.utf8-plain-text"]), &s, Some("com.apple.Safari")), None);
        assert_eq!(clip.read_call_count(), 0, "no browser type, no read");
    }

    #[test]
    fn a_copy_from_safari_reads_one_archive_whichever_name_it_is_under() {
        let (_d, s) = settings();
        let clip = FakeClipboard::new();
        let archive = webarchive("https://www.apple.com/macos/");
        clip.set_contents(&[
            ("public.utf8-plain-text", b"Tahoe".to_vec()),
            (UTI_WEBARCHIVE_LEGACY, archive.clone()),
            (UTI_WEBARCHIVE, archive),
        ]);
        let t = types(&["public.utf8-plain-text", UTI_WEBARCHIVE_LEGACY, UTI_WEBARCHIVE]);
        clip.reset_read_count();
        assert_eq!(read(&clip, &t, &s, Some("com.apple.Safari")).map(|p| p.url).as_deref(), Some("https://www.apple.com/macos/"));
        assert_eq!(clip.read_call_count(), 1);
    }

    #[test]
    fn an_archive_over_the_ceiling_is_measured_and_never_copied() {
        let (_d, s) = settings();
        let clip = FakeClipboard::new();
        let huge = vec![0u8; WEBARCHIVE_READ_MAX as usize + 1];
        clip.set_contents(&[("public.utf8-plain-text", b"x".to_vec()), (UTI_WEBARCHIVE, huge)]);
        let before = clip.bytes_handed_out();
        assert_eq!(read(&clip, &types(&["public.utf8-plain-text", UTI_WEBARCHIVE]), &s, Some("com.apple.Safari")), None);
        assert_eq!(clip.bytes_handed_out(), before);
    }

    #[test]
    fn with_the_setting_off_nothing_is_read() {
        let (_d, s) = settings();
        s.set(super::super::KEY_SOURCE_URLS, serde_json::json!(false)).unwrap();
        let clip = FakeClipboard::new();
        clip.set_contents(&[(UTI_CHROMIUM_SOURCE_URL, b"https://example.com/".to_vec())]);
        clip.reset_read_count();
        assert_eq!(read(&clip, &types(&[UTI_CHROMIUM_SOURCE_URL]), &s, Some("com.apple.Safari")), None);
        assert_eq!(clip.read_call_count(), 0);
    }

    /// One object of a hand-built binary plist.
    enum Obj {
        Ascii(&'static str),
        Owned(String),
        Array(Vec<usize>),
        Dict(Vec<(usize, usize)>),
    }

    /// A `bplist00` of `objects`, the first one the top, with two-byte object references — the
    /// format WebKit writes, built byte by byte so a test can shape what `plist` would not write.
    fn bplist(objects: &[Obj]) -> Vec<u8> {
        fn count(out: &mut Vec<u8>, high: u8, n: usize) {
            if n < 15 {
                out.push(high | n as u8);
            } else {
                out.push(high | 0x0F);
                out.push(0x11);
                out.extend_from_slice(&(n as u16).to_be_bytes());
            }
        }
        let mut out = b"bplist00".to_vec();
        let mut offsets = Vec::new();
        for obj in objects {
            offsets.push(out.len() as u32);
            match obj {
                Obj::Ascii(text) => {
                    count(&mut out, 0x50, text.len());
                    out.extend_from_slice(text.as_bytes());
                }
                Obj::Owned(text) => {
                    count(&mut out, 0x50, text.len());
                    out.extend_from_slice(text.as_bytes());
                }
                Obj::Array(refs) => {
                    count(&mut out, 0xA0, refs.len());
                    for r in refs {
                        out.extend_from_slice(&(*r as u16).to_be_bytes());
                    }
                }
                Obj::Dict(pairs) => {
                    count(&mut out, 0xD0, pairs.len());
                    for (k, _) in pairs {
                        out.extend_from_slice(&(*k as u16).to_be_bytes());
                    }
                    for (_, v) in pairs {
                        out.extend_from_slice(&(*v as u16).to_be_bytes());
                    }
                }
            }
        }
        let table = out.len() as u64;
        for o in &offsets {
            out.extend_from_slice(&o.to_be_bytes());
        }
        out.extend_from_slice(&[0, 0, 0, 0, 0, 0, 4, 2]);
        out.extend_from_slice(&(objects.len() as u64).to_be_bytes());
        out.extend_from_slice(&0u64.to_be_bytes());
        out.extend_from_slice(&table.to_be_bytes());
        out
    }

    /// A web archive whose subresources are a chain of arrays, each holding the next ten times —
    /// about a kilobyte that is a million nodes once every shared reference is followed.
    fn shared_reference_bomb(url: &str) -> Vec<u8> {
        const DEPTH: usize = 6;
        const FANOUT: usize = 10;
        let mut objects = vec![
            Obj::Dict(vec![(1, 2), (3, 6)]),
            Obj::Ascii("WebMainResource"),
            Obj::Dict(vec![(4, 5)]),
            Obj::Ascii("WebSubresources"),
            Obj::Ascii("WebResourceURL"),
            Obj::Owned(url.to_owned()),
        ];
        for level in 0..DEPTH {
            let next = objects.len() + 1;
            objects.push(Obj::Array(vec![next; FANOUT]));
            let _ = level;
        }
        objects.push(Obj::Ascii("x"));
        bplist(&objects)
    }

    #[test]
    fn a_hand_built_archive_reads_like_webkit_s() {
        let bytes = bplist(&[
            Obj::Dict(vec![(1, 2)]),
            Obj::Ascii("WebMainResource"),
            Obj::Dict(vec![(3, 4)]),
            Obj::Ascii("WebResourceURL"),
            Obj::Ascii("https://example.com/hand-built"),
        ]);
        assert_eq!(from_webarchive(&bytes).as_deref(), Some("https://example.com/hand-built"));
    }

    #[test]
    fn a_shared_reference_bomb_is_read_in_bounded_time() {
        // `plist` rejects cycles but follows every shared reference, so a kilobyte of archive
        // became a million values on the capture thread. The page needs three keys, not a tree.
        let bomb = shared_reference_bomb("https://example.com/bomb");
        assert!(bomb.len() < 2_048, "the premise: the bomb is small ({} bytes)", bomb.len());
        let started = std::time::Instant::now();
        let url = from_webarchive(&bomb);
        let took = started.elapsed();
        assert!(took < std::time::Duration::from_millis(50), "reading a 1 KB archive took {took:?}");
        assert_eq!(url.as_deref(), Some("https://example.com/bomb"));
    }

    #[test]
    fn an_archive_from_an_app_that_is_not_a_webkit_browser_is_never_fetched() {
        let (_d, s) = settings();
        let clip = FakeClipboard::new();
        clip.set_contents(&[("public.utf8-plain-text", b"a note".to_vec()), (UTI_WEBARCHIVE, webarchive("https://example.com/"))]);
        clip.reset_read_count();
        let t = types(&["public.utf8-plain-text", UTI_WEBARCHIVE]);
        assert_eq!(read(&clip, &t, &s, Some("com.apple.mail")), None);
        assert_eq!(read(&clip, &t, &s, None), None);
        assert_eq!(clip.read_call_count(), 0, "Mail's archive was fetched");
        assert!(read(&clip, &t, &s, Some("com.apple.safari")).is_some(), "case-insensitive, as bundle ids are compared");
    }

    proptest::proptest! {
        /// A real archive with bytes flipped: never a panic, never a slow read, and only ever a
        /// URL `sanitize` keeps.
        #[test]
        fn a_mangled_archive_never_panics(flips in proptest::collection::vec((0usize..4096, proptest::prelude::any::<u8>()), 1..16)) {
            let mut bytes = webarchive("https://example.com/page");
            for (at, value) in flips {
                let at = at % bytes.len();
                bytes[at] = value;
            }
            let started = std::time::Instant::now();
            if let Some(url) = from_webarchive(&bytes) {
                proptest::prop_assert_eq!(sanitize(&url), Some(url.clone()));
            }
            proptest::prop_assert!(started.elapsed() < std::time::Duration::from_millis(50));
        }

        /// Another application's bytes: no input makes either parser panic, and whatever they
        /// return is a URL `sanitize` would keep.
        #[test]
        fn the_parsers_never_panic_and_only_return_what_sanitize_keeps(bytes in proptest::collection::vec(proptest::prelude::any::<u8>(), 0..512)) {
            for url in [from_chromium(&bytes), from_webarchive(&bytes)].into_iter().flatten() {
                proptest::prop_assert_eq!(sanitize(&url), Some(url.clone()));
            }
        }

        #[test]
        fn sanitize_is_idempotent_and_keeps_no_credentials(raw in "(https?|ftp|app)://([a-z]{1,8}(:[a-z0-9]{1,8})?@)?[a-z]{1,10}\\.(com|org)(/[a-z0-9_%-]{0,10}){0,3}(\\?([a-z_-]{1,12}=[a-z0-9]{0,6}&?){0,4})?(#[a-z=_]{0,10})?") {
            if let Some(clean) = sanitize(&raw) {
                proptest::prop_assert_eq!(sanitize(&clean), Some(clean.clone()));
                let parsed = url::Url::parse(&clean).unwrap();
                proptest::prop_assert!(parsed.username().is_empty() && parsed.password().is_none());
                proptest::prop_assert!(parsed.fragment().is_none());
                proptest::prop_assert!(parsed.query_pairs().all(|(k, _)| !is_credential_param(&k)));
            }
        }
    }
}
