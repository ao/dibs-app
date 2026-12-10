//! `obsidian://` URIs and links to a note, written the way Obsidian writes them.

use super::config::LinkFormat;

/// Percent-encode everything but RFC 3986's unreserved characters. Obsidian decodes its URI
/// parameters with `decodeURIComponent`, so `%20` (never `+`) for a space and `%2F` for `/`.
pub fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3 / 2);
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// A link path inside a Markdown link: spaces and the characters that would end the link are
/// encoded, `/` is kept — what Obsidian itself writes for `[x](Folder/My%20Note.md)`.
fn encode_path(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            ' ' => out.push_str("%20"),
            '(' => out.push_str("%28"),
            ')' => out.push_str("%29"),
            '<' => out.push_str("%3C"),
            '>' => out.push_str("%3E"),
            '#' => out.push_str("%23"),
            '%' => out.push_str("%25"),
            '^' => out.push_str("%5E"),
            _ => out.push(c),
        }
    }
    out
}

/// `obsidian://open?vault=…&file=…`. `vault` is Obsidian's id for it when known, else its
/// folder name; `rel` is vault-relative, with or without `.md`.
pub fn open_uri(vault: &str, rel: &str) -> String {
    let file = rel.strip_suffix(".md").unwrap_or(rel);
    format!("obsidian://open?vault={}&file={}", encode(vault), encode(file))
}

/// `obsidian://daily?vault=…&silent=true` — Obsidian creates today's note with its own
/// template machinery (Templater included) when it does not exist. `silent`, which the URI
/// actions that create notes accept, asks it not to open the note in front of the user: Dibs
/// is about to write to it.
pub fn daily_uri(vault: &str) -> String {
    format!("obsidian://daily?vault={}&silent=true", encode(vault))
}

/// A link to a note, as the user's own settings would write it.
///
/// - Wikilinks (the default): `[[Title]]` when no other note shares the title, else
///   `[[Folder/Title]]` — Obsidian's "shortest path when possible". `absolute` always writes
///   the path. `relative` has no note to be relative to here, so it is written from the root.
/// - Markdown links (`useMarkdownLinks`): `[Title](Folder/Title.md)`, encoded as Obsidian
///   encodes them.
///
/// `heading` adds `#Heading`.
pub fn note_link(rel: &str, heading: Option<&str>, markdown: bool, format: LinkFormat, title_is_unique: bool) -> String {
    let no_ext = rel.strip_suffix(".md").unwrap_or(rel);
    let title = no_ext.rsplit('/').next().unwrap_or(no_ext);
    let heading = heading.map(str::trim).filter(|h| !h.is_empty());
    if markdown {
        let mut target = encode_path(rel);
        if let Some(h) = heading {
            target.push('#');
            target.push_str(&encode_path(h));
        }
        let text = match heading {
            Some(h) => format!("{title} › {h}"),
            None => title.to_owned(),
        };
        return format!("[{}]({target})", text.replace(['[', ']'], ""));
    }
    let path = if format == LinkFormat::Shortest && title_is_unique { title } else { no_ext };
    match heading {
        Some(h) => format!("[[{path}#{}]]", h.replace(['[', ']', '|'], "")),
        None => format!("[[{path}]]"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uris_encode_like_decode_uri_component_expects() {
        assert_eq!(open_uri("obsidianvault", "Daily/2026-10-27.md"), "obsidian://open?vault=obsidianvault&file=Daily%2F2026-10-27");
        assert_eq!(open_uri("My Vault", "Notes/a & b.md"), "obsidian://open?vault=My%20Vault&file=Notes%2Fa%20%26%20b");
        assert_eq!(open_uri("v", "Café.md"), "obsidian://open?vault=v&file=Caf%C3%A9");
        assert_eq!(daily_uri("0123abcd"), "obsidian://daily?vault=0123abcd&silent=true");
    }

    #[test]
    fn wikilinks_are_shortest_when_unique() {
        assert_eq!(note_link("Projects/Roadmap.md", None, false, LinkFormat::Shortest, true), "[[Roadmap]]");
        assert_eq!(note_link("Projects/Roadmap.md", None, false, LinkFormat::Shortest, false), "[[Projects/Roadmap]]");
        assert_eq!(note_link("Projects/Roadmap.md", None, false, LinkFormat::Absolute, true), "[[Projects/Roadmap]]");
        assert_eq!(note_link("Roadmap.md", Some("Q4 [draft]"), false, LinkFormat::Shortest, true), "[[Roadmap#Q4 draft]]");
    }

    #[test]
    fn markdown_links_encode_the_path() {
        assert_eq!(note_link("My Notes/Plan (v2).md", None, true, LinkFormat::Shortest, true), "[Plan (v2)](My%20Notes/Plan%20%28v2%29.md)");
        assert_eq!(note_link("Plan.md", Some("Next steps"), true, LinkFormat::Shortest, true), "[Plan › Next steps](Plan.md#Next%20steps)");
    }
}
