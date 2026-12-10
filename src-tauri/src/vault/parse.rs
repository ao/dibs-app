//! What the index keeps of one note: its title, aliases, tags, and its body in chunks under
//! the heading each chunk sits beneath.
//!
//! **Read, never interpreted.** This is not a Markdown renderer and not a YAML parser. It
//! recognises the handful of shapes Obsidian itself reads for these four things — a
//! frontmatter block between `---` lines, `aliases:`/`tags:` as a flow list, a block list or
//! a bare value, ATX headings outside code fences, `#tags` in the text — and treats everything
//! else as text to search. A note it cannot make sense of is still indexed, by its title and
//! its words; nothing here can fail.
//!
//! **Why chunks.** A search hit inside a 30 KB note is far more useful as "under *Decisions*,
//! the paragraph that says …" than as "somewhere in this note", and Ask's citations are
//! `[[note#heading]]`. So the body is split at headings, and a long section again at a line
//! boundary near [`CHUNK_TARGET`] characters.

/// About how many characters a chunk holds before it is split at the next line.
pub const CHUNK_TARGET: usize = 1_500;
/// The most chunks one note contributes. The index keys a chunk as `file_id << 12 | ord`, so
/// this is a hard limit; a 1 MiB note at 1,500 characters a chunk is about 700.
pub const MAX_CHUNKS: usize = 4_095;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Chunk {
    /// The nearest heading above this chunk, as written (without the `#`s). `None` before the
    /// first heading.
    pub heading: Option<String>,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ParsedNote {
    pub title: String,
    pub aliases: Vec<String>,
    pub tags: Vec<String>,
    /// Never empty: chunk 0 always exists, so a note with no body is still a row the index
    /// can find by its title.
    pub chunks: Vec<Chunk>,
    /// Every heading, in order, for indexed passages and vault citations.
    pub headings: Vec<String>,
    /// Marked private (`privacy::is_private`): never handed to Ask.
    pub private: bool,
}

/// Parse a note. `stem` is the file name without `.md`, which is what Obsidian calls the note.
pub fn parse(stem: &str, text: &str) -> ParsedNote {
    let (frontmatter, body) = split_frontmatter(text);
    let mut note = ParsedNote { title: stem.to_owned(), ..ParsedNote::default() };
    if let Some(fm) = frontmatter {
        note.aliases = list_field(fm, &["aliases", "alias"]);
        for tag in list_field(fm, &["tags", "tag"]) {
            push_tag(&mut note.tags, &tag);
        }
    }

    let mut fences = Fences::default();
    let mut current = Chunk::default();
    for line in body.split_inclusive('\n') {
        let bare = line.trim_end_matches(['\n', '\r']);
        if fences.is_code(bare) {
            push_text(&mut note, &mut current, line);
            continue;
        }
        if let Some(heading) = heading_text(bare) {
            flush(&mut note, &mut current);
            current.heading = Some(heading.clone());
            note.headings.push(heading);
            continue;
        }
        inline_tags(bare, &mut note.tags);
        push_text(&mut note, &mut current, line);
    }
    flush(&mut note, &mut current);
    if note.chunks.is_empty() {
        note.chunks.push(Chunk::default());
    }
    note.private = super::privacy::is_private(frontmatter, &note.tags);
    note
}

/// `(frontmatter, body)`. The frontmatter is the text between a first line of `---` and the
/// next line of `---` or `...`; without both, there is none and the whole text is body.
pub fn split_frontmatter(text: &str) -> (Option<&str>, &str) {
    let rest = text.strip_prefix('\u{feff}').unwrap_or(text);
    let Some(after) = rest.strip_prefix("---\n").or_else(|| rest.strip_prefix("---\r\n")) else {
        return (None, text);
    };
    let mut offset = 0;
    for line in after.split_inclusive('\n') {
        let bare = line.trim_end_matches(['\n', '\r']);
        if bare == "---" || bare == "..." {
            let fm = &after[..offset];
            let body = &after[offset + line.len()..];
            return (Some(fm), body);
        }
        offset += line.len();
    }
    (None, text)
}

/// The values of the first of `keys` present in a frontmatter block, as a list:
/// `key: [a, "b c"]`, `key: a, b`, `key: a`, or `key:` followed by `  - a` lines.
fn list_field(fm: &str, keys: &[&str]) -> Vec<String> {
    let lines: Vec<&str> = fm.lines().collect();
    for key in keys {
        for (i, line) in lines.iter().enumerate() {
            let Some(rest) = line.strip_prefix(key).and_then(|r| r.trim_start().strip_prefix(':')) else {
                continue;
            };
            let rest = rest.trim();
            let mut out = Vec::new();
            if rest.is_empty() {
                for item in &lines[i + 1..] {
                    let t = item.trim_start();
                    let Some(value) = t.strip_prefix("- ").or_else(|| (t == "-").then_some("")) else {
                        if t.is_empty() {
                            continue;
                        }
                        break;
                    };
                    push_value(&mut out, value);
                }
            } else {
                let inner = rest.strip_prefix('[').and_then(|r| r.strip_suffix(']')).unwrap_or(rest);
                let tags_style = *key == "tags" || *key == "tag";
                for part in inner.split(',') {
                    // `tags: a b` is a list of two in Obsidian; an alias may contain spaces.
                    if tags_style && !inner.contains(',') && !rest.starts_with('[') {
                        for word in part.split_whitespace() {
                            push_value(&mut out, word);
                        }
                    } else {
                        push_value(&mut out, part);
                    }
                }
            }
            return out;
        }
    }
    Vec::new()
}

fn push_value(out: &mut Vec<String>, raw: &str) {
    let v = raw.trim().trim_matches(|c| c == '"' || c == '\'').trim();
    if !v.is_empty() && !out.iter().any(|x| x == v) {
        out.push(v.to_owned());
    }
}

fn push_tag(tags: &mut Vec<String>, raw: &str) {
    let tag = raw.trim().trim_start_matches('#');
    if !tag.is_empty() && !tags.iter().any(|t| t.eq_ignore_ascii_case(tag)) {
        tags.push(tag.to_owned());
    }
}

/// `#tag` in a line of text: preceded by the start or whitespace, made of letters, digits,
/// `_`, `-` and `/`, and not all digits (`#1` is an issue number, not a tag). Inline code is
/// skipped.
fn inline_tags(line: &str, tags: &mut Vec<String>) {
    if !line.contains('#') {
        return;
    }
    let mut in_code = false;
    let mut prev = ' ';
    let chars: Vec<char> = line.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '`' {
            in_code = !in_code;
        } else if c == '#' && !in_code && prev.is_whitespace() {
            let tag: String = chars[i + 1..]
                .iter()
                .take_while(|ch| ch.is_alphanumeric() || matches!(ch, '_' | '-' | '/'))
                .collect();
            if !tag.is_empty() && !tag.chars().all(|ch| ch.is_ascii_digit()) {
                push_tag(tags, &tag);
                i += tag.chars().count();
            }
        }
        prev = c;
        i += 1;
    }
}

/// An ATX heading's text: one to six `#`, a space, the text, optional closing `#`s.
pub fn heading_text(line: &str) -> Option<String> {
    heading_level(line).map(|(_, text)| text)
}

/// `(level, text)` for an ATX heading line.
pub fn heading_level(line: &str) -> Option<(usize, String)> {
    let indent = line.len() - line.trim_start_matches(' ').len();
    if indent > 3 {
        return None;
    }
    let t = &line[indent..];
    let hashes = t.chars().take_while(|c| *c == '#').count();
    if hashes == 0 || hashes > 6 {
        return None;
    }
    let rest = &t[hashes..];
    if !rest.is_empty() && !rest.starts_with([' ', '\t']) {
        return None;
    }
    let text = rest.trim();
    let text = text.trim_end_matches('#').trim_end();
    Some((hashes, text.to_owned()))
}

/// Which lines are code, line by line: a fence of three or more backticks or tildes opens a
/// block, and only a fence of the same character, at least as long, with nothing after it,
/// closes it. One definition, for the parser and for the writer's heading search alike, so
/// the two never disagree about whether `# Log` is a heading.
#[derive(Debug, Default, Clone, Copy)]
pub struct Fences(Option<(char, usize)>);

impl Fences {
    /// Feed the next line (without its line ending). `true` for a fence line or a line inside
    /// a fenced block.
    pub fn is_code(&mut self, bare: &str) -> bool {
        if let Some(open) = fence_marker(bare) {
            match self.0 {
                None => self.0 = Some(open),
                Some((c, n)) if open.0 == c && open.1 >= n && bare.trim_start().trim_start_matches(c).trim().is_empty() => {
                    self.0 = None
                }
                Some(_) => {}
            }
            return true;
        }
        self.0.is_some()
    }
}

/// A code fence opener/closer: three or more backticks or tildes.
fn fence_marker(line: &str) -> Option<(char, usize)> {
    let t = line.trim_start();
    if line.len() - t.len() > 3 {
        return None;
    }
    let c = t.chars().next()?;
    if c != '`' && c != '~' {
        return None;
    }
    let n = t.chars().take_while(|ch| *ch == c).count();
    (n >= 3).then_some((c, n))
}

fn push_text(note: &mut ParsedNote, current: &mut Chunk, line: &str) {
    if current.text.len() >= CHUNK_TARGET && note.chunks.len() + 1 < MAX_CHUNKS {
        let heading = current.heading.clone();
        flush(note, current);
        current.heading = heading;
    }
    current.text.push_str(line);
}

fn flush(note: &mut ParsedNote, current: &mut Chunk) {
    let chunk = std::mem::take(current);
    let blank = chunk.text.trim().is_empty();
    // Chunk 0 is kept even when empty (the note's own row); any later empty chunk — a heading
    // with nothing under it — still carries its heading, which is searchable.
    if note.chunks.len() >= MAX_CHUNKS {
        if let Some(last) = note.chunks.last_mut() {
            last.text.push_str(&chunk.text);
        }
        return;
    }
    if blank && chunk.heading.is_none() && !note.chunks.is_empty() {
        return;
    }
    note.chunks.push(Chunk { heading: chunk.heading, text: if blank { String::new() } else { chunk.text } });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn title_is_the_file_name_and_aliases_and_tags_come_from_frontmatter() {
        let text = "---\naliases: [Runbook, \"Deploy steps\"]\ntags:\n  - ops\n  - '#deploy'\ncreated: 2026-10-01\n---\n# Deploy\nship it #release\n";
        let n = parse("Deploy runbook", text);
        assert_eq!(n.title, "Deploy runbook");
        assert_eq!(n.aliases, vec!["Runbook", "Deploy steps"]);
        assert_eq!(n.tags, vec!["ops", "deploy", "release"]);
        assert_eq!(n.headings, vec!["Deploy"]);
    }

    #[test]
    fn every_frontmatter_list_shape_obsidian_reads() {
        for (fm, want) in [
            ("aliases: one", vec!["one"]),
            ("aliases: one, two words", vec!["one", "two words"]),
            ("alias: solo", vec!["solo"]),
            ("aliases:\n- a\n- b\nnext: x", vec!["a", "b"]),
            ("aliases: []", vec![]),
        ] {
            let n = parse("x", &format!("---\n{fm}\n---\nbody"));
            assert_eq!(n.aliases, want, "{fm}");
        }
        let n = parse("x", "---\ntags: alpha beta\n---\n");
        assert_eq!(n.tags, vec!["alpha", "beta"]);
    }

    #[test]
    fn no_closing_fence_means_no_frontmatter() {
        let n = parse("x", "---\naliases: nope\nbody without a close");
        assert!(n.aliases.is_empty());
        assert!(n.chunks[0].text.contains("aliases: nope"), "the whole text stays searchable");
    }

    #[test]
    fn headings_split_chunks_and_code_fences_hide_hashes() {
        let text = "intro\n# One\nfirst\n```sh\n# not a heading #nottag\n```\n## Two ##\nsecond #real\n";
        let n = parse("x", text);
        assert_eq!(n.headings, vec!["One", "Two"]);
        assert_eq!(n.chunks.len(), 3);
        assert_eq!(n.chunks[0].heading, None);
        assert_eq!(n.chunks[0].text, "intro\n");
        assert_eq!(n.chunks[1].heading.as_deref(), Some("One"));
        assert!(n.chunks[1].text.contains("# not a heading"));
        assert_eq!(n.chunks[2].heading.as_deref(), Some("Two"));
        assert_eq!(n.tags, vec!["real"]);
    }

    #[test]
    fn hash_forms_that_are_not_tags() {
        let n = parse("x", "issue #12 and a#b and `#code` and #ok/nested and ##double\n#7a\n");
        assert_eq!(n.tags, vec!["ok/nested", "7a"]);
    }

    #[test]
    fn not_headings() {
        for line in ["#tag", "####### seven", "    # indented code", "#"] {
            if line == "#" {
                assert_eq!(heading_text(line).as_deref(), Some(""));
                continue;
            }
            assert!(heading_text(line).is_none(), "{line}");
        }
        assert_eq!(heading_level("### Three ###"), Some((3, "Three".to_owned())));
    }

    #[test]
    fn a_long_section_splits_near_the_target_and_keeps_its_heading() {
        let para = "word ".repeat(60) + "\n"; // 301 bytes
        let text = format!("# Big\n{}", para.repeat(20));
        let n = parse("x", &text);
        assert!(n.chunks.len() >= 4, "{}", n.chunks.len());
        for c in &n.chunks[1..] {
            assert_eq!(c.heading.as_deref(), Some("Big"));
            assert!(c.text.len() <= CHUNK_TARGET + para.len());
        }
        let total: usize = n.chunks.iter().map(|c| c.text.len()).sum();
        assert_eq!(total, para.len() * 20, "no text is lost at a split");
    }

    #[test]
    fn an_empty_note_still_has_its_row() {
        let n = parse("Empty", "");
        assert_eq!(n.chunks.len(), 1);
        assert_eq!(n.chunks[0], Chunk::default());
    }

    #[test]
    fn the_chunk_count_is_capped_without_losing_text() {
        let text = "# h\nx\n".repeat(MAX_CHUNKS + 50);
        let n = parse("x", &text);
        assert_eq!(n.chunks.len(), MAX_CHUNKS);
        let xs: usize = n.chunks.iter().map(|c| c.text.matches('x').count()).sum();
        assert_eq!(xs, MAX_CHUNKS + 50);
    }

    #[test]
    fn a_bom_and_crlf_frontmatter_are_read() {
        let n = parse("x", "\u{feff}---\r\naliases: [A]\r\n---\r\nbody\r\n");
        assert_eq!(n.aliases, vec!["A"]);
    }
}
