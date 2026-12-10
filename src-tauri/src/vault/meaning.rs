//! The vault's passages, for "find by meaning" (design G5): what recall's worker embeds into
//! `semantic.db`, and the rows a match by meaning comes back as.
//!
//! Read from the vault's own index, so they are the passages it already decided to keep: no
//! conflict copy, nothing under a dot folder, Obsidian's excluded files, a note over 1 MiB or one
//! in iCloud and not on this Mac. On top of that, the two privacy rules for explicit Ask
//! attachments (`privacy.rs`) apply before vectors are made: a note marked private (`dibs: private`,
//! `#private`) offers no passage, and a passage that looks like a credential — or matches the
//! user's `clipboard.ignoredRegexps` — is withheld, so no vector is made of it. Only vectors leave
//! here, keyed `<path>#<n>`: recall keeps no vault text.

use super::{lock, sync, Vault};
use crate::recall::{VaultChunk, VaultChunks, VaultSource};
use std::sync::atomic::Ordering;

/// `<path>#<n>` as its parts. `None` for an id that is not one.
pub fn split_chunk_id(id: &str) -> Option<(&str, i64)> {
    let (path, ord) = id.rsplit_once('#')?;
    Some((path, ord.parse().ok()?))
}

impl VaultSource for Vault {
    fn changes(&self) -> u64 {
        // The vault switched, erased or turned off moves the generation; a note indexed moves the
        // index's own count. Either is a reason to look again.
        let writes = sync::lock(&self.index).as_ref().map_or(0, |ix| ix.changes());
        (self.generation.load(Ordering::SeqCst) << 40) ^ writes ^ u64::from(self.is_available())
    }

    fn chunks(&self) -> VaultChunks {
        if self.searchable().is_err() {
            return VaultChunks::Off;
        }
        // A first pass half done would read as most notes gone; wait for it to finish.
        if lock(&self.runtime).indexing {
            return VaultChunks::NotReady;
        }
        let guard = sync::lock(&self.index);
        let Some(ix) = guard.as_ref() else { return VaultChunks::NotReady };
        match ix.chunk_versions() {
            Ok(chunks) => VaultChunks::Ready(chunks),
            Err(e) => {
                tracing::warn!("vault: could not list passages for recall: {e}");
                VaultChunks::NotReady
            }
        }
    }

    fn texts(&self, ids: &[String]) -> Vec<(String, VaultChunk)> {
        let secrets = super::privacy::Secrets::new(&self.settings.get_string_list("clipboard.ignoredRegexps").unwrap_or_default());
        let guard = sync::lock(&self.index);
        ids.iter()
            .map(|id| {
                let chunk = match (guard.as_ref(), split_chunk_id(id)) {
                    (Some(ix), Some((path, ord))) => match ix.chunk_of(path, ord) {
                        Ok(Some((true, _, _))) => VaultChunk::Withheld,
                        Ok(Some((false, heading, body))) => {
                            if secrets.found_in(&body) || heading.as_deref().is_some_and(|h| secrets.found_in(h)) {
                                VaultChunk::Withheld
                            } else {
                                let text = match heading {
                                    Some(h) => format!("{h}\n{body}"),
                                    None => body,
                                };
                                VaultChunk::Text(text)
                            }
                        }
                        Ok(None) | Err(_) => VaultChunk::Gone,
                    },
                    _ => VaultChunk::Gone,
                };
                (id.clone(), chunk)
            })
            .collect()
    }
}

impl Vault {
    /// The notes `chunk ids` (`<path>#<n>`, best first) belong to, as the field's rows — one per
    /// note, at its best passage, never a note marked private, at most `limit`. Empty without a
    /// searchable vault.
    pub fn hits_for_chunks(&self, ids: &[String], limit: usize) -> Vec<super::index::VaultHit> {
        if self.searchable().is_err() {
            return Vec::new();
        }
        let guard = sync::lock(&self.index);
        let Some(ix) = guard.as_ref() else { return Vec::new() };
        let mut seen = std::collections::HashSet::new();
        let mut out = Vec::new();
        for id in ids {
            if out.len() >= limit {
                break;
            }
            let Some((path, ord)) = split_chunk_id(id) else { continue };
            if !seen.insert(path.to_owned()) {
                continue;
            }
            if matches!(ix.chunk_of(path, ord), Ok(Some((true, _, _)))) {
                continue;
            }
            if let Ok(Some(hit)) = ix.hit_at(path, ord) {
                out.push(hit);
            }
        }
        if let Ok(id) = self.ask_id() {
            for hit in &mut out {
                hit.vault_id = Some(id.clone());
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Settings;
    use std::fs;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    struct NoOpener;
    impl super::super::Opener for NoOpener {
        fn open(&self, _: &str, _: bool) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn vault(notes: &[(&str, &str)]) -> (tempfile::TempDir, tempfile::TempDir, Arc<Vault>) {
        let data = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join("vault");
        fs::create_dir_all(root.join(".obsidian")).unwrap();
        fs::write(root.join(".obsidian/app.json"), "{}").unwrap();
        for (rel, text) in notes {
            let path = root.join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        let settings = Arc::new(Settings::load(data.path()));
        settings.set(super::super::SETTING_PATH, serde_json::json!(root.to_string_lossy())).unwrap();
        let v = Vault::new(
            &super::super::Dirs { data: data.path().to_path_buf(), cache: data.path().join("Caches") },
            settings,
            Some(home.path().to_path_buf()),
            Arc::new(NoOpener),
        );
        v.start();
        let deadline = Instant::now() + Duration::from_secs(10);
        while v.status().state != "ready" && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(30));
        }
        assert_eq!(v.status().state, "ready");
        (data, home, v)
    }

    const PLAN: &str = "# Lighthouse\nRepaint in May.\n\n## Keys\npassword: hunter2hunter2\n";

    #[test]
    fn passages_offered_to_recall_leave_out_private_notes_conflicts_and_credentials() {
        let (_d, _h, v) = vault(&[
            ("Plan.md", PLAN),
            ("Safe.md", "---\ndibs: private\n---\nThe safe's combination.\n"),
            ("Plan.sync-conflict-20261027-101500-ABCDEFG.md", "an older plan"),
            (".trash/Gone.md", "deleted words"),
        ]);
        let VaultChunks::Ready(chunks) = v.chunks() else { panic!("the vault is ready") };
        let ids: Vec<&str> = chunks.iter().map(|(id, _)| id.as_str()).collect();
        assert!(ids.iter().all(|id| id.starts_with("Plan.md#")), "{ids:?}");
        assert!(ids.len() >= 2, "{ids:?}");
        let texts = v.texts(&chunks.iter().map(|(id, _)| id.clone()).collect::<Vec<_>>());
        assert!(texts.iter().any(|(_, c)| matches!(c, VaultChunk::Text(t) if t.contains("Repaint in May"))), "{texts:?}");
        assert!(texts.iter().any(|(_, c)| *c == VaultChunk::Withheld), "the password passage: {texts:?}");
        assert!(!texts.iter().any(|(_, c)| matches!(c, VaultChunk::Text(t) if t.contains("hunter2"))));
        assert_eq!(v.texts(&["Safe.md#0".to_owned()])[0].1, VaultChunk::Withheld, "a private note by name is withheld too");
        assert_eq!(v.texts(&["Nowhere.md#0".to_owned()])[0].1, VaultChunk::Gone);
    }

    #[test]
    fn obsidian_turned_off_offers_nothing_and_moves_the_counter() {
        let (_d, _h, v) = vault(&[("Plan.md", PLAN)]);
        let before = v.changes();
        v.settings.set(super::super::SETTING_ENABLED, serde_json::json!(false)).unwrap();
        assert_eq!(v.chunks(), VaultChunks::Off);
        assert_ne!(v.changes(), before);
    }

    #[test]
    fn a_match_by_meaning_is_a_vault_row_at_its_passage_once_per_note() {
        let (_d, _h, v) = vault(&[("Projects/Plan.md", PLAN), ("Safe.md", "---\ndibs: private\n---\nsecret words\n")]);
        // Chunk 0 is the text before the first heading — empty here; #1 is under "Lighthouse".
        let hits = v.hits_for_chunks(&["Projects/Plan.md#1".into(), "Projects/Plan.md#2".into(), "Safe.md#0".into()], 5);
        assert_eq!(hits.len(), 1, "{hits:?}");
        assert_eq!((hits[0].path.as_str(), hits[0].title.as_str(), hits[0].folder.as_str()), ("Projects/Plan.md", "Plan", "Projects"));
        assert_eq!(hits[0].heading.as_deref(), Some("Lighthouse"));
        assert!(hits[0].snippet.contains("Repaint in May"), "{:?}", hits[0].snippet);
    }
}
