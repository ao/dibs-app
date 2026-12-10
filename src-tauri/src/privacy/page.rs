//! `docs/privacy.md`'s generated blocks, rendered from the same tables as Settings › Privacy.
//!
//! The page is hand-written around four blocks, each between `<!-- generated:NAME -->` and
//! `<!-- /generated:NAME -->`. A test refuses a page whose blocks are not what [`render`] writes
//! today, and prints the command that rewrites them (`write_privacy_page`, run on purpose: a writer
//! run on every `cargo test` would race the test that compares). S-OSS links the page from the
//! README; S-REL ports its blocks to the site.

/// The page's generated blocks, in page order.
pub const BLOCKS: &[&str] = &["password-managers", "cannot-tell", "never-leaves", "network"];

/// A block's markdown, or `None` for a name that is not one. Deterministic, every line ends in a
/// newline, and none ends in a space.
pub fn render(block: &str) -> Option<String> {
    let facts = super::facts();
    let mut out = String::new();
    match block {
        "password-managers" => {
            for m in &facts.password_managers {
                out.push_str(&format!("- {} (`{}`)\n", m.name, m.bundle_id));
            }
        }
        "cannot-tell" => {
            for route in &facts.cannot_tell {
                out.push_str(&format!("- {}\n", route.says));
            }
        }
        "never-leaves" => {
            for sentence in &facts.never_leaves {
                out.push_str(&format!("- {sentence}\n"));
            }
        }
        "network" => {
            let (own, others): (Vec<_>, Vec<_>) = facts.network.iter().partition(|c| c.connection == "socket");
            out.push_str("### Dibs's own connections\n\n");
            for call in own {
                out.push_str(&network_item(call));
            }
            out.push_str("\n### Not Dibs's own connections\n\n");
            for call in others {
                out.push_str(&network_item(call));
            }
        }
        _ => return None,
    }
    Some(out)
}

/// One call as a list item: what, where, what it sends, when, and its switch.
fn network_item(call: &super::NetworkCallView) -> String {
    let mut item = format!("- **{}**", call.what);
    if !call.hosts.is_empty() {
        let hosts: Vec<String> = call.hosts.iter().map(|h| format!("`{h}`")).collect();
        item.push_str(&format!(": {}", hosts.join(", ")));
    }
    item.push_str(&format!("\n  - {}\n  - {}\n  - {}\n", call.sends, call.when, switch_text(call)));
    item
}

/// The switch as the page says it: a setting by its place in Settings and its shipped state.
fn switch_text(call: &super::NetworkCallView) -> String {
    match (call.switch.as_str(), &call.setting, call.on_by_default) {
        ("setting", Some(key), Some(on)) => {
            let def = crate::settings::SCHEMA.iter().find(|d| d.key == key.as_str());
            let (section, label) = def.map_or(("Settings", key.as_str()), |d| (d.section, d.label));
            format!("Switch: Settings › {section} › *{label}*, {} as shipped.", if on { "on" } else { "off" })
        }
        ("askProvider", ..) => "Switch: Ask, in Settings › Ask.".to_owned(),
        ("youRunIt", ..) => "Switch: none; it happens only when you do it.".to_owned(),
        _ => "Switch: none of its own.".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &str = "../docs/privacy.md";
    const WRITE: &str = "cargo test --manifest-path src-tauri/Cargo.toml --lib write_privacy_page -- --ignored";

    fn markers(name: &str) -> (String, String) {
        (format!("<!-- generated:{name} -->\n"), format!("<!-- /generated:{name} -->"))
    }

    /// The text between a block's markers.
    fn block<'a>(page: &'a str, name: &str) -> &'a str {
        let (open, close) = markers(name);
        let start = page.find(&open).unwrap_or_else(|| panic!("docs/privacy.md has no {open:?}")) + open.len();
        let end = start + page[start..].find(&close).unwrap_or_else(|| panic!("docs/privacy.md has no {close:?}"));
        &page[start..end]
    }

    #[test]
    fn the_privacy_page_is_what_the_tables_say() {
        let page = std::fs::read_to_string(PAGE).expect("docs/privacy.md");
        for name in BLOCKS {
            let want = render(name).unwrap_or_else(|| panic!("{name} renders nothing"));
            assert!(!want.trim().is_empty(), "{name} renders nothing");
            assert_eq!(block(&page, name), want, "docs/privacy.md's {name} block is stale — run `{WRITE}`");
        }
        assert_eq!(render("no-such-block"), None);
    }

    /// DIBS-M84 criterion 4, and the copy rules (spec 0.5.0 §2): the history is said to be
    /// unencrypted, in those words, and nothing calls it safe or secure.
    #[test]
    fn the_page_says_the_history_is_not_encrypted_and_never_calls_it_safe() {
        let page = std::fs::read_to_string(PAGE).expect("docs/privacy.md");
        assert!(page.contains("not encrypted"), "the page must say the history is not encrypted");
        let lower = page.to_lowercase();
        for banned in ["encrypted at rest", "secure storage", " safe", "free forever", "always free", "native"] {
            assert!(!lower.contains(banned), "the page says {banned:?}");
        }
        // The name is Dibs, and "HQ" must not survive as a token: another vendor ships a Mac app
        // called HQ. The check flattens line breaks so wrapping cannot hide one.
        let flat = page.split_whitespace().collect::<Vec<_>>().join(" ");
        assert_eq!(flat.matches("HQ").count(), 0, "the page calls the app HQ");
        for line in page.lines() {
            assert_eq!(line, line.trim_end(), "a trailing space: {line:?}");
        }
    }

    /// Review I3. (a) A delete here does not reach a history a copy from before 0.5.0 kept in its own
    /// folder, and the page says so. It no longer sends the reader to Settings › Storage for that
    /// folder: Dibs stopped moving a history out of it, and the row that showed it went with the
    /// move (the 0.5.1 design, decision 2), so the sentence would point at nothing. (b) With sync on
    /// the history goes to the sync folder, so the page does not say it stays here.
    #[test]
    fn the_page_says_a_delete_does_not_reach_a_copy_from_before_0_5_0_nor_that_the_history_stays_here() {
        let page = std::fs::read_to_string(PAGE).expect("docs/privacy.md");
        let flat = page.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(
            flat.contains("Deleting them here does not reach a history that a copy from before 0.5.0 kept in its own folder"),
            "the copy from before 0.5.0 is not said to be out of a delete's reach"
        );
        assert!(!flat.contains("Settings › Storage shows that folder"), "the page points at a row that is gone");
        assert!(!flat.contains("What Dibs keeps stays on this Mac"), "the history is said to stay here");
        assert!(flat.contains("Dibs keeps what you copy in files on this Mac that only your user account can read."));
    }

    /// REL2 finding 5. Before 0.5.0 a copy a password manager marked as concealed was refused by
    /// its type, before a byte was read, as it is now (`v0.4.1:src-tauri/src/capture/filter.rs:203-228`),
    /// and never synced (`v0.4.1:src-tauri/src/sync/local.rs:328`). Only the unmarked ones were
    /// recorded like any copy, so the page does not say all of them were.
    #[test]
    fn the_page_says_only_unmarked_password_manager_copies_were_kept_before_0_5_0() {
        let page = std::fs::read_to_string(PAGE).expect("docs/privacy.md");
        let flat = page.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(!flat.contains("Copies from password managers made before Dibs 0.5.0 were recorded like any copy"));
        assert!(flat.contains(
            "Before Dibs 0.5.0, the copies a password manager did not mark as concealed, such as every copy \
             from Apple's Passwords, were recorded like any copy, and synced if sync was on."
        ));
    }

    #[test]
    fn hiding_copy_explains_direct_insertion_and_external_replays() {
        let page = std::fs::read_to_string(PAGE).expect("docs/privacy.md");
        let flat = page.split_whitespace().collect::<Vec<_>>().join(" ");
        for claim in [
            "A new clip Dibs makes is inserted directly into the history, not captured back from Dibs's pasteboard write",
            "Source resolution and insertion happen together under the secrecy-transition lock",
            "the command reports success only after the row exists",
            "A hidden, missing or unreadable source refuses the insert synchronously",
            "`derivedFromUncertain` in its insertion transaction",
            "selecting part of a hidden clip, trimming it or normalising it cannot make it ordinary",
            "An Ask answer whose exact sources can no longer be named stays on this Mac",
            "Every Dibs pasteboard write is now copy/paste delivery only",
            "Dibs never overwrites the copy being saved",
            "Another app copied at the same moment; check your clipboard.",
            "the state is an ordinary copy and passes through the same type-list privacy gate",
            "A ConcealedType marker still refuses it before any byte is read",
            "A write with an explicit empty source set remains ordinary",
        ] {
            assert!(flat.contains(claim), "the hide contract does not say {claim:?}");
        }
    }

    /// The writer: `docs/privacy.md` with every block rewritten from the tables. Run on purpose.
    #[test]
    #[ignore = "writes docs/privacy.md; run it after changing a table, then commit the page"]
    fn write_privacy_page() {
        let mut page = std::fs::read_to_string(PAGE).expect("docs/privacy.md");
        for name in BLOCKS {
            let (open, close) = markers(name);
            let start = page.find(&open).expect("the opening marker") + open.len();
            let end = start + page[start..].find(&close).expect("the closing marker");
            page.replace_range(start..end, &render(name).expect("a block"));
        }
        std::fs::write(PAGE, page).expect("write docs/privacy.md");
    }
}
