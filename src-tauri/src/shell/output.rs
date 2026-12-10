//! What a command printed, kept within bounds and made readable — pure, so every rule here is a
//! test rather than a hope.
//!
//! Four jobs, each one a place a terminal emulator would normally stand between a program and a
//! person, and Dibs has no terminal:
//!
//! - **Bounds.** [`HeadTail`] keeps the first and the last bytes of a stream and counts the rest.
//!   A `find /` or a `yes` must not hold gigabytes in Dibs's memory, and the two ends are what a
//!   person reads: the head says what ran, the tail says how it ended.
//! - **Escapes.** [`AnsiStripper`] removes colour and cursor sequences, including the ones that
//!   arrive split across two reads. `NO_COLOR` and `TERM=dumb` (`env::OVERLAY`) stop most of them
//!   at the source; this is for the programs that ignore both.
//! - **Text.** [`Utf8Carry`] decodes a byte stream whose reads end mid-character.
//! - **Carriage returns.** [`collapse_carriage_returns`] turns a progress bar's hundred redraws
//!   into the one line a terminal would have shown at the end — what is stored and pasted.

use std::collections::VecDeque;

/// The first `head_cap` bytes of a stream, the last `tail_cap`, and how many fell between.
///
/// Every byte is offered to it — the reader always drains the pipe, because a child blocked on a
/// full pipe never exits — and it keeps at most `head_cap + tail_cap` of them.
#[derive(Debug, Clone)]
pub struct HeadTail {
    head_cap: usize,
    tail_cap: usize,
    head: Vec<u8>,
    tail: VecDeque<u8>,
    total: u64,
}

impl HeadTail {
    pub fn new(head_cap: usize, tail_cap: usize) -> Self {
        Self {
            head_cap,
            tail_cap,
            head: Vec::new(),
            tail: VecDeque::new(),
            total: 0,
        }
    }

    pub fn push(&mut self, mut bytes: &[u8]) {
        self.total += bytes.len() as u64;
        if self.head.len() < self.head_cap {
            let room = self.head_cap - self.head.len();
            let take = room.min(bytes.len());
            self.head.extend_from_slice(&bytes[..take]);
            bytes = &bytes[take..];
        }
        if bytes.is_empty() || self.tail_cap == 0 {
            return;
        }
        if bytes.len() >= self.tail_cap {
            self.tail.clear();
            self.tail.extend(&bytes[bytes.len() - self.tail_cap..]);
            return;
        }
        let overflow = (self.tail.len() + bytes.len()).saturating_sub(self.tail_cap);
        self.tail.drain(..overflow);
        self.tail.extend(bytes);
    }

    /// Every byte offered, kept or not.
    pub fn total(&self) -> u64 {
        self.total
    }

    /// The bytes that fell between the head and the tail.
    pub fn omitted(&self) -> u64 {
        self.total - self.head.len() as u64 - self.tail.len() as u64
    }

    pub fn is_whole(&self) -> bool {
        self.omitted() == 0
    }

    pub fn is_empty(&self) -> bool {
        self.total == 0
    }

    /// The kept bytes as text: the whole stream when nothing fell out, else the head and the tail
    /// with a line between them saying how much is missing. The cut edges are trimmed to whole
    /// characters, so a cut never shows as `�`.
    pub fn text(&self) -> String {
        let tail: Vec<u8> = self.tail.iter().copied().collect();
        if self.is_whole() {
            // Joined before decoding: a character can straddle the head and the tail.
            let mut whole = self.head.clone();
            whole.extend_from_slice(&tail);
            return String::from_utf8_lossy(&whole).into_owned();
        }
        let head = trim_partial_end(&self.head);
        let tail = trim_partial_start(&tail);
        format!(
            "{}\n… {} omitted …\n{}",
            String::from_utf8_lossy(head),
            human_bytes(self.omitted()),
            String::from_utf8_lossy(tail)
        )
    }

    /// The kept bytes as they were — the whole stream when [`Self::is_whole`], the head then the
    /// tail otherwise (with nothing between them: a caller that wants the gap said uses
    /// [`Self::text`]).
    pub fn bytes(&self) -> Vec<u8> {
        let mut all = self.head.clone();
        all.extend(self.tail.iter().copied());
        all
    }

    /// The last `n` kept bytes as text, whole characters only — the live view's tail.
    pub fn last(&self, n: usize) -> String {
        let all: Vec<u8> = self.head.iter().chain(self.tail.iter()).copied().collect();
        let from = all.len().saturating_sub(n);
        String::from_utf8_lossy(trim_partial_start(&all[from..])).into_owned()
    }
}

/// `bytes` without a trailing incomplete UTF-8 sequence.
fn trim_partial_end(bytes: &[u8]) -> &[u8] {
    match std::str::from_utf8(bytes) {
        Ok(_) => bytes,
        Err(e) if e.error_len().is_none() => &bytes[..e.valid_up_to()],
        Err(_) => bytes,
    }
}

/// `bytes` without leading UTF-8 continuation bytes (`10xxxxxx`) — the back half of a character
/// a cut went through.
fn trim_partial_start(bytes: &[u8]) -> &[u8] {
    let skip = bytes.iter().take(3).take_while(|b| (**b & 0xC0) == 0x80).count();
    &bytes[skip..]
}

/// `1.2 MB`, `640 KB`, `12 bytes` — for the line that says what was left out.
pub fn human_bytes(n: u64) -> String {
    const KB: f64 = 1000.0;
    let f = n as f64;
    if f >= KB * KB * KB {
        format!("{:.1} GB", f / (KB * KB * KB))
    } else if f >= KB * KB {
        format!("{:.1} MB", f / (KB * KB))
    } else if f >= KB {
        format!("{:.0} KB", f / KB)
    } else if n == 1 {
        "1 byte".to_owned()
    } else {
        format!("{n} bytes")
    }
}

/// Decodes a byte stream that arrives in reads which may end inside a character.
#[derive(Debug, Default)]
pub struct Utf8Carry {
    pending: Vec<u8>,
}

impl Utf8Carry {
    /// The text in `bytes`, plus whatever the last read left incomplete. An incomplete sequence at
    /// the end is held for the next read; an invalid one becomes `�`, as a terminal would show it.
    pub fn decode(&mut self, bytes: &[u8]) -> String {
        let mut joined = std::mem::take(&mut self.pending);
        joined.extend_from_slice(bytes);
        let keep_from = match std::str::from_utf8(&joined) {
            Ok(_) => joined.len(),
            // `error_len() == None` is "ran out of input mid-character": the rest may come in the
            // next read. At most three bytes, so a stream of garbage cannot grow this.
            Err(e) if e.error_len().is_none() && joined.len() - e.valid_up_to() <= 3 => e.valid_up_to(),
            Err(_) => joined.len(),
        };
        self.pending = joined.split_off(keep_from);
        String::from_utf8_lossy(&joined).into_owned()
    }

    /// What is still held at end of stream, decoded however it can be.
    pub fn finish(&mut self) -> String {
        let rest = std::mem::take(&mut self.pending);
        String::from_utf8_lossy(&rest).into_owned()
    }
}

/// Removes terminal escape sequences and the control characters nothing can draw, from a stream.
///
/// Stateful because a sequence can be split across two reads (`\x1b[` in one, `31m` in the
/// next), and a stripper that looked at each read alone would print `31m`.
///
/// Kept: `\n`, `\t` and `\r` — the last for [`collapse_carriage_returns`] and the live view,
/// which both need to know where a redraw began. Removed: CSI (`ESC [ … final`), OSC and the other
/// string sequences (`ESC ] … BEL` or `ESC \`), two-byte escapes, every other C0 control and DEL.
/// A backspace removes the character before it when that character is in the same read, which is
/// how `man`'s overstrike (`_\bX`) and spinners come out readable.
#[derive(Debug, Default)]
pub struct AnsiStripper {
    state: Escape,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum Escape {
    #[default]
    Text,
    /// After `ESC`.
    Esc,
    /// Inside `ESC [ …`, waiting for a final byte in `0x40..=0x7E`.
    Csi,
    /// Inside a string sequence (OSC, DCS, PM, APC, SOS), until BEL or `ESC \`.
    Str,
    /// `ESC` inside a string sequence: `\` ends it.
    StrEsc,
    /// After `ESC (`, `ESC )` and friends, which take one more byte.
    Charset,
}

impl AnsiStripper {
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(bytes.len());
        for &b in bytes {
            self.state = match self.state {
                Escape::Text => match b {
                    0x1b => Escape::Esc,
                    b'\n' | b'\t' | b'\r' => {
                        out.push(b);
                        Escape::Text
                    }
                    0x08 => {
                        pop_char(&mut out);
                        Escape::Text
                    }
                    // C1 CSI as a single byte is not valid UTF-8 text on its own; as a lead or
                    // continuation byte it is part of a character, so only C0 and DEL go.
                    0x00..=0x1f | 0x7f => Escape::Text,
                    _ => {
                        out.push(b);
                        Escape::Text
                    }
                },
                Escape::Esc => match b {
                    b'[' => Escape::Csi,
                    b']' | b'P' | b'^' | b'_' | b'X' => Escape::Str,
                    b'(' | b')' | b'*' | b'+' | b'-' | b'.' | b'/' | b'#' | b'%' => Escape::Charset,
                    0x1b => Escape::Esc,
                    _ => Escape::Text,
                },
                Escape::Csi => match b {
                    0x40..=0x7e => Escape::Text,
                    // A CSI can be interrupted by a new escape.
                    0x1b => Escape::Esc,
                    _ => Escape::Csi,
                },
                Escape::Str => match b {
                    0x07 => Escape::Text,
                    0x1b => Escape::StrEsc,
                    _ => Escape::Str,
                },
                Escape::StrEsc => match b {
                    b'\\' => Escape::Text,
                    0x1b => Escape::StrEsc,
                    _ => Escape::Str,
                },
                Escape::Charset => Escape::Text,
            };
        }
        out
    }
}

/// Remove the last UTF-8 character from `out`, if there is one.
fn pop_char(out: &mut Vec<u8>) {
    while let Some(b) = out.pop() {
        // Stop at the lead byte (or an ASCII byte): continuation bytes are `10xxxxxx`.
        if (b & 0xC0) != 0x80 {
            break;
        }
    }
}

/// The text a terminal would show once every carriage return had redrawn its line: in each line,
/// only what follows the last `\r`. `\r\n` is an ordinary line ending.
///
/// What is stored and pasted. A `curl -#` or a `pip install` redraws one line hundreds of times;
/// keeping every redraw would paste a screenful of `#`s where the user saw one bar.
pub fn collapse_carriage_returns(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for (i, line) in text.split('\n').enumerate() {
        if i > 0 {
            out.push('\n');
        }
        let line = line.strip_suffix('\r').unwrap_or(line);
        match line.rfind('\r') {
            Some(at) => out.push_str(&line[at + 1..]),
            None => out.push_str(line),
        }
    }
    out
}

/// The first line with something on it, trimmed, at most `max_chars` characters — the history
/// row's one-line summary of what a command printed.
pub fn first_line(text: &str, max_chars: usize) -> String {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
    let mut out: String = line.chars().take(max_chars).collect();
    if line.chars().count() > max_chars {
        out.push('…');
    }
    out
}

/// A string cut to at most `max_bytes`, keeping the head and the tail and saying what is missing
/// in between — [`HeadTail`] for text already in memory, for what `commands.db` keeps.
pub fn head_and_tail(text: &str, max_bytes: usize) -> (String, bool) {
    if text.len() <= max_bytes {
        return (text.to_owned(), false);
    }
    let mut kept = HeadTail::new(max_bytes / 2, max_bytes / 2);
    kept.push(text.as_bytes());
    (kept.text(), true)
}

#[cfg(test)]
mod tests {
    use super::*;

    // ── Bounds ───────────────────────────────────────────────────────────

    #[test]
    fn a_stream_inside_the_caps_is_kept_whole_and_says_nothing_is_missing() {
        let mut kept = HeadTail::new(8, 8);
        kept.push(b"hello ");
        kept.push(b"world");
        assert_eq!(kept.text(), "hello world");
        assert!(kept.is_whole());
        assert_eq!(kept.total(), 11);
    }

    #[test]
    fn a_long_stream_keeps_its_first_and_last_bytes_and_counts_the_middle() {
        // The regression: a `yes` or a `find /` held every byte in memory.
        let mut kept = HeadTail::new(4, 4);
        for _ in 0..1000 {
            kept.push(b"abcdefghij");
        }
        assert_eq!(kept.total(), 10_000);
        assert_eq!(kept.omitted(), 10_000 - 8);
        let text = kept.text();
        assert!(text.starts_with("abcd\n"), "{text}");
        assert!(text.ends_with("\nghij"), "{text}");
        assert!(text.contains("omitted"), "{text}");
    }

    #[test]
    fn the_tail_rolls_one_byte_at_a_time_as_well_as_in_large_reads() {
        let mut kept = HeadTail::new(2, 3);
        for b in b"0123456789" {
            kept.push(&[*b]);
        }
        assert_eq!(kept.last(3), "789");
        let mut big = HeadTail::new(2, 3);
        big.push(b"0123456789");
        assert_eq!(big.last(3), "789");
        assert_eq!(kept.text(), big.text());
    }

    #[test]
    fn a_cut_through_a_character_never_shows_a_replacement_character() {
        let mut kept = HeadTail::new(5, 5);
        // "é" is two bytes; the caps fall inside one at both ends.
        kept.push("aaaaé".repeat(10).as_bytes());
        assert!(!kept.text().contains('\u{FFFD}'), "{}", kept.text());
    }

    // ── Text ─────────────────────────────────────────────────────────────

    #[test]
    fn a_character_split_across_two_reads_comes_out_whole() {
        let mut carry = Utf8Carry::default();
        let bytes = "naïve 日本".as_bytes();
        let mut out = String::new();
        for chunk in bytes.chunks(1) {
            out.push_str(&carry.decode(chunk));
        }
        out.push_str(&carry.finish());
        assert_eq!(out, "naïve 日本");
    }

    #[test]
    fn invalid_bytes_become_replacement_characters_rather_than_growing_the_carry() {
        let mut carry = Utf8Carry::default();
        let out = carry.decode(&[b'a', 0xff, 0xfe, b'b']);
        assert_eq!(out, "a\u{FFFD}\u{FFFD}b");
        assert!(carry.finish().is_empty());
    }

    // ── Escapes ──────────────────────────────────────────────────────────

    fn strip(input: &[u8]) -> String {
        String::from_utf8(AnsiStripper::default().feed(input)).unwrap()
    }

    #[test]
    fn colour_and_cursor_sequences_are_removed() {
        assert_eq!(strip(b"\x1b[1;31merror\x1b[0m: no"), "error: no");
        assert_eq!(strip(b"\x1b[2K\x1b[1Gdone"), "done");
        assert_eq!(strip(b"a\x1b[?25lb\x1b[?25hc"), "abc");
    }

    #[test]
    fn a_title_or_hyperlink_sequence_is_removed_whichever_terminator_it_uses() {
        assert_eq!(strip(b"\x1b]0;my title\x07after"), "after");
        assert_eq!(strip(b"\x1b]8;;https://x.test\x1b\\link\x1b]8;;\x1b\\"), "link");
    }

    #[test]
    fn a_sequence_split_across_reads_is_still_removed() {
        // Without state, the second read would print `31mred`.
        let mut s = AnsiStripper::default();
        let mut out = s.feed(b"\x1b[");
        out.extend(s.feed(b"31mred"));
        out.extend(s.feed(b"\x1b"));
        out.extend(s.feed(b"[0m!"));
        assert_eq!(String::from_utf8(out).unwrap(), "red!");
    }

    #[test]
    fn controls_go_but_newlines_tabs_and_carriage_returns_stay() {
        assert_eq!(strip(b"a\x00b\x07c\td\re\nf\x7f"), "abc\td\re\nf");
    }

    #[test]
    fn overstrike_comes_out_as_the_plain_letters() {
        // `man` without a pager emits `_\bX` for underline and `X\bX` for bold.
        assert_eq!(strip(b"_\x08N_\x08A_\x08M_\x08E"), "NAME");
        assert_eq!(strip(b"B\x08Bo\x08ol\x08ld\x08d"), "Bold");
    }

    #[test]
    fn non_ascii_text_passes_through_untouched() {
        assert_eq!(strip("café — 日本 🐦".as_bytes()), "café — 日本 🐦");
    }

    // ── Carriage returns and summaries ───────────────────────────────────

    #[test]
    fn a_redrawn_line_keeps_only_its_last_redraw() {
        assert_eq!(collapse_carriage_returns("10%\r50%\r100%\ndone"), "100%\ndone");
        assert_eq!(collapse_carriage_returns("a\r\nb\r\n"), "a\nb\n");
        assert_eq!(collapse_carriage_returns("plain"), "plain");
    }

    #[test]
    fn the_first_line_skips_blank_lines_and_is_cut_to_length() {
        assert_eq!(first_line("\n\n  hello world  \nnext", 80), "hello world");
        assert_eq!(first_line("abcdef", 3), "abc…");
        assert_eq!(first_line("", 3), "");
    }

    #[test]
    fn head_and_tail_says_when_it_cut() {
        assert_eq!(head_and_tail("short", 64), ("short".to_owned(), false));
        let (kept, cut) = head_and_tail(&"x".repeat(1000), 100);
        assert!(cut);
        assert!(kept.len() < 200);
        assert!(kept.contains("omitted"));
    }

    #[test]
    fn byte_counts_read_the_way_a_person_says_them() {
        assert_eq!(human_bytes(1), "1 byte");
        assert_eq!(human_bytes(512), "512 bytes");
        assert_eq!(human_bytes(64_000), "64 KB");
        assert_eq!(human_bytes(3_200_000), "3.2 MB");
    }
}
