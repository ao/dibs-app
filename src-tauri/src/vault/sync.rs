//! Bringing the index into step with the vault.
//!
//! **Incremental by stamp.** A full pass walks the vault (stat only), compares each note's
//! `mtime` and size with what the index holds, and reads and parses only the notes that
//! differ. On the owner's 580 notes an unchanged vault is a walk and nothing else.
//!
//! **Batched, and the lock is let go between batches.** The index is behind one mutex that
//! searches also take; a first index of 50,000 notes holding it throughout would freeze the
//! field for the length of the scan. Files are read and parsed outside the lock, and written
//! [`BATCH`] at a time inside it.
//!
//! **Targeted for the common case.** The watcher hands over the paths that changed; a handful
//! of notes saved in Obsidian is a handful of stats and re-parses, not a walk. Anything less
//! certain — a folder renamed, a delete, an overflow — is a full pass, which is always correct.

use super::index::{Change, Index, Result};
use super::parse::{self, ParsedNote};
use super::scan::{self, Rules, Stamp};
use std::collections::HashSet;
use std::path::Path;
use std::sync::Mutex;
use std::time::Instant;

pub const BATCH: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReadProblem {
    ChangedWhileReading,
    Refused,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Report {
    pub added: u32,
    pub updated: u32,
    pub removed: u32,
    pub unchanged: u32,
    pub conflicts: u32,
    pub too_large: u32,
    /// Notes in iCloud, not on this Mac: counted, not read.
    pub dataless: u32,
    /// Notes which could not be read safely for another reason. Their prior index rows stay.
    pub read_refused: u32,
    first_read_problem: Option<ReadProblem>,
    pub elapsed_ms: u32,
}

impl Report {
    pub fn changed(&self) -> bool {
        self.added + self.updated + self.removed > 0
    }

    pub fn problem(&self) -> Option<String> {
        let reason = match self.first_read_problem? {
            ReadProblem::ChangedWhileReading => "a note changed while Dibs was reading it",
            ReadProblem::Refused => "a note could not be opened through the safe reader",
        };
        let (notes, prior) = if self.read_refused == 1 {
            ("note", "Any previous index entry was kept")
        } else {
            ("notes", "Their previous index entries were kept")
        };
        Some(format!(
            "Dibs could not read {} vault {notes} safely ({reason}). {prior}, and Dibs will try again on the next full scan",
            self.read_refused
        ))
    }

    fn refused(&mut self, error: crate::fs_anchor::ReadError) {
        match error {
            crate::fs_anchor::ReadError::NotDownloaded => self.dataless += 1,
            crate::fs_anchor::ReadError::TooLarge => self.too_large += 1,
            crate::fs_anchor::ReadError::ChangedWhileReading => {
                self.read_refused += 1;
                self.first_read_problem.get_or_insert(ReadProblem::ChangedWhileReading);
            }
            crate::fs_anchor::ReadError::Io(_) => {
                self.read_refused += 1;
                self.first_read_problem.get_or_insert(ReadProblem::Refused);
            }
        }
    }
}

fn read_note(root: &Path, rel: &str) -> std::result::Result<ParsedNote, crate::fs_anchor::ReadError> {
    // The walker supplies the exact on-disk relative name. Write-side title rules trim and reject
    // bytes that are valid in an existing filename, so indexing goes straight through the strict
    // anchored reader without applying those creation rules.
    let anchor = crate::fs_anchor::Anchor::open(root).map_err(crate::fs_anchor::ReadError::Io)?;
    let bytes = anchor.read_bounded(Path::new(rel), scan::MAX_NOTE_BYTES)?;
    let text = String::from_utf8_lossy(&bytes);
    let name = rel.rsplit('/').next().unwrap_or(rel);
    let stem = &name[..name.len() - 3];
    Ok(parse::parse(stem, &text))
}

/// A full incremental pass. `keep_going` is asked between batches; `false` stops the pass
/// (the vault was switched, or the index erased) with whatever was written so far.
pub fn full(index: &Mutex<Option<Index>>, root: &Path, rules: &Rules, keep_going: &dyn Fn() -> bool) -> Result<Report> {
    let started = Instant::now();
    let walk = scan::walk(root, rules);
    let known = match lock(index).as_ref() {
        Some(ix) => ix.stamps()?,
        None => return Ok(Report::default()),
    };
    let mut report = Report { conflicts: walk.conflicts.len() as u32, too_large: walk.too_large, ..Report::default() };

    report.dataless = walk.dataless.len() as u32;
    report.read_refused = walk.refused.len() as u32;
    if !walk.refused.is_empty() {
        report.first_read_problem = Some(ReadProblem::Refused);
    }
    // An evicted note is still "present". A refused path is unknown rather than absent, so an
    // exact cached row, or every cached row below a refused directory, stays as it was.
    let present: HashSet<&str> = walk.notes.iter().map(|n| n.rel.as_str()).chain(walk.dataless.iter().map(String::as_str)).collect();
    let under_refusal = |rel: &str| {
        walk.refused.iter().any(|path| {
            path.is_empty() || rel == path || rel.strip_prefix(path).is_some_and(|rest| rest.starts_with('/'))
        })
    };
    let gone: Vec<&String> = known
        .keys()
        .filter(|rel| !present.contains(rel.as_str()) && !under_refusal(rel))
        .collect();
    let todo: Vec<&scan::FoundNote> = walk.notes.iter().filter(|n| known.get(&n.rel) != Some(&n.stamp)).collect();
    report.unchanged = (walk.notes.len() - todo.len()) as u32;

    for batch in todo.chunks(BATCH) {
        if !keep_going() {
            return Ok(report);
        }
        let mut parsed: Vec<(&scan::FoundNote, ParsedNote)> = Vec::new();
        for note in batch {
            match read_note(root, &note.rel) {
                Ok(parsed_note) => parsed.push((*note, parsed_note)),
                Err(error) => report.refused(error),
            }
        }
        let changes: Vec<Change<'_>> = parsed
            .iter()
            .map(|(n, note)| Change::Upsert { rel: &n.rel, stamp: n.stamp, note })
            .collect();
        let mut guard = lock(index);
        // Asked again under the lock: a switch of vault empties the index under this same
        // lock, so a batch parsed from the old vault is either written before that or not at all.
        if !keep_going() {
            return Ok(report);
        }
        let Some(ix) = guard.as_mut() else { return Ok(report) };
        ix.apply(&changes)?;
        for (n, _) in &parsed {
            if known.contains_key(&n.rel) {
                report.updated += 1;
            } else {
                report.added += 1;
            }
        }
    }

    let mut guard = lock(index);
    if !keep_going() {
        return Ok(report);
    }
    let Some(ix) = guard.as_mut() else { return Ok(report) };
    let removals: Vec<Change<'_>> = gone.iter().map(|rel| Change::Remove { rel }).collect();
    for batch in removals.chunks(BATCH) {
        ix.apply(batch)?;
    }
    report.removed = gone.len() as u32;
    ix.set_conflicts(&walk.conflicts)?;
    report.elapsed_ms = started.elapsed().as_millis().min(u128::from(u32::MAX)) as u32;
    Ok(report)
}

/// The outcome of a targeted update.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Targeted {
    Done(Report),
    /// More changed than a targeted update should take on; a full pass is cheaper.
    NeedsFull,
}

/// More notes than this touched by one batch (a folder of thousands renamed) is a full pass.
pub const TARGETED_NOTES_MAX: usize = 2_000;

/// Update just these paths — vault-relative, as the watcher saw them change — by looking at
/// each one again, never by walking the vault:
///
/// - a `.md` that is there is read and indexed (or counted as a conflict copy), unless it is
///   in iCloud;
/// - a `.md` that is gone is removed — which is how a rename is handled, as the old path gone
///   and the new one there;
/// - a folder that is there is walked, and one that is gone has everything under it removed;
/// - and the `name N.md` beside any `name.md` that came or went is looked at again, since
///   whether it is an iCloud conflict copy depends on its sibling.
///
/// Each note's stamp is asked for on its own (`Index::stamp`), not the whole index's.
pub fn targeted(
    index: &Mutex<Option<Index>>,
    root: &Path,
    rules: &Rules,
    rels: &[String],
    keep_going: &dyn Fn() -> bool,
) -> Result<Targeted> {
    let started = Instant::now();
    let mut report = Report::default();
    let mut candidates: Vec<(String, Stamp)> = Vec::new();
    let mut removes: Vec<String> = Vec::new();
    let mut gone_dirs: Vec<String> = Vec::new();
    let mut conflicts_add: Vec<String> = Vec::new();
    let mut conflicts_remove: Vec<String> = Vec::new();
    let mut siblings: Vec<String> = Vec::new();
    let exists = |p: &str| scan::absolute(root, p).is_file();

    let look = |rel: &str, meta: &std::fs::Metadata, candidates: &mut Vec<(String, Stamp)>, removes: &mut Vec<String>, conflicts_add: &mut Vec<String>, conflicts_remove: &mut Vec<String>, report: &mut Report| {
        if meta.len() > scan::MAX_NOTE_BYTES {
            report.too_large += 1;
            removes.push(rel.to_owned());
        } else if scan::is_dataless(meta) {
            report.dataless += 1;
        } else if scan::is_conflict_copy(rel, exists) {
            conflicts_add.push(rel.to_owned());
            removes.push(rel.to_owned());
        } else {
            conflicts_remove.push(rel.to_owned());
            candidates.push((rel.to_owned(), Stamp::of(meta)));
        }
    };

    for rel in rels {
        if rules.excludes(rel) {
            continue;
        }
        let path = scan::absolute(root, rel);
        match std::fs::symlink_metadata(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if scan::is_markdown(rel) {
                    removes.push(rel.clone());
                    conflicts_remove.push(rel.clone());
                    siblings.push(rel.clone());
                } else {
                    gone_dirs.push(rel.clone());
                }
            }
            Err(_) => {}
            Ok(meta) if meta.is_dir() => {
                let sub = scan::walk_with(root, &path, rules, &scan::is_dataless);
                report.too_large += sub.too_large;
                report.dataless += sub.dataless.len() as u32;
                if !sub.refused.is_empty() {
                    report.read_refused += sub.refused.len() as u32;
                    report.first_read_problem.get_or_insert(ReadProblem::Refused);
                }
                conflicts_add.extend(sub.conflicts.iter().cloned());
                removes.extend(sub.conflicts);
                candidates.extend(sub.notes.into_iter().map(|n| (n.rel, n.stamp)));
            }
            Ok(meta) if meta.is_file() && scan::is_markdown(rel) => {
                look(rel, &meta, &mut candidates, &mut removes, &mut conflicts_add, &mut conflicts_remove, &mut report);
                siblings.push(rel.clone());
            }
            // A note replaced by a symlink is no longer one Dibs reads.
            Ok(_) if scan::is_markdown(rel) => removes.push(rel.clone()),
            Ok(_) => {}
        }
        if candidates.len() > TARGETED_NOTES_MAX {
            return Ok(Targeted::NeedsFull);
        }
    }
    // `name N.md` beside a `name.md` that came or went.
    for rel in siblings {
        let stem = &rel[..rel.len() - 3];
        for n in 2..=9 {
            let twin = format!("{stem} {n}.md");
            if let Ok(meta) = std::fs::symlink_metadata(scan::absolute(root, &twin)) {
                if meta.is_file() && !rules.excludes(&twin) {
                    look(&twin, &meta, &mut candidates, &mut removes, &mut conflicts_add, &mut conflicts_remove, &mut report);
                }
            }
        }
    }

    let mut parsed: Vec<(String, Stamp, ParsedNote)> = Vec::new();
    for (rel, stamp) in candidates {
        match read_note(root, &rel) {
            Ok(note) => parsed.push((rel, stamp, note)),
            Err(error) => report.refused(error),
        }
    }

    let mut guard = lock(index);
    // As in `full`, asked under the lock a switch or an erase empties the index under: these
    // notes were read from the vault this job started on, and must not land in another's.
    if !keep_going() {
        return Ok(Targeted::Done(report));
    }
    let Some(ix) = guard.as_mut() else { return Ok(Targeted::Done(report)) };
    let mut changes: Vec<Change<'_>> = Vec::new();
    for (rel, stamp, note) in &parsed {
        match ix.stamp(rel)? {
            Some(known) if known == *stamp => report.unchanged += 1,
            Some(_) => {
                report.updated += 1;
                changes.push(Change::Upsert { rel, stamp: *stamp, note });
            }
            None => {
                report.added += 1;
                changes.push(Change::Upsert { rel, stamp: *stamp, note });
            }
        }
    }
    let mut under: Vec<String> = Vec::new();
    for dir in &gone_dirs {
        under.extend(ix.paths_under(dir)?);
    }
    for rel in removes.iter().chain(under.iter()) {
        if ix.stamp(rel)?.is_some() {
            report.removed += 1;
            changes.push(Change::Remove { rel });
        }
    }
    ix.apply(&changes)?;
    ix.update_conflicts(&conflicts_add, &conflicts_remove, &gone_dirs)?;
    report.elapsed_ms = started.elapsed().as_millis().min(u128::from(u32::MAX)) as u32;
    Ok(Targeted::Done(report))
}

/// The index lock, recovered from a poisoned state: a panic mid-batch leaves a SQLite
/// transaction rolled back, which is a consistent index.
pub fn lock(index: &Mutex<Option<Index>>) -> std::sync::MutexGuard<'_, Option<Index>> {
    index.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn with_index() -> Mutex<Option<Index>> {
        Mutex::new(Some(Index::open_in_memory().unwrap()))
    }

    fn write(root: &Path, rel: &str, body: &str) {
        let p = scan::absolute(root, rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, body).unwrap();
    }

    fn search(index: &Mutex<Option<Index>>, q: &str) -> Vec<String> {
        lock(index).as_ref().unwrap().search(q, 20).unwrap().into_iter().map(|h| h.path).collect()
    }

    #[cfg(unix)]
    #[test]
    fn a_refused_walk_keeps_cached_notes_and_reports_the_refusal() {
        use std::os::unix::fs::PermissionsExt;

        let v = tempfile::tempdir().unwrap();
        write(v.path(), "Projects/Plan.md", "lighthouse-token");
        let index = with_index();
        full(&index, v.path(), &Rules::default(), &|| true).unwrap();
        let folder = v.path().join("Projects");
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o000)).unwrap();

        let report = full(&index, v.path(), &Rules::default(), &|| true).unwrap();

        fs::set_permissions(&folder, fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(report.removed, 0, "a refusal is not evidence that the note was deleted");
        assert!(report.read_refused > 0, "the refusal disappeared from the vault status");
        assert_eq!(search(&index, "lighthouse-token"), vec!["Projects/Plan.md"]);
    }

    #[test]
    fn a_full_pass_adds_then_only_reads_what_changed() {
        let v = tempfile::tempdir().unwrap();
        write(v.path(), "a.md", "alpha");
        write(v.path(), "b.md", "bravo");
        write(v.path(), "b.sync-conflict-20261027-000000-XXXXXXX.md", "bravo old");
        let index = with_index();
        let r = full(&index, v.path(), &Rules::default(), &|| true).unwrap();
        assert_eq!((r.added, r.updated, r.removed, r.conflicts), (2, 0, 0, 1));
        assert_eq!(search(&index, "bravo"), vec!["b.md"], "the conflict copy is never a note");

        let r = full(&index, v.path(), &Rules::default(), &|| true).unwrap();
        assert_eq!((r.added, r.updated, r.unchanged), (0, 0, 2));
        assert!(!r.changed());

        write(v.path(), "a.md", "alpha and charlie");
        fs::remove_file(v.path().join("b.md")).unwrap();
        let r = full(&index, v.path(), &Rules::default(), &|| true).unwrap();
        assert_eq!((r.updated, r.removed), (1, 1));
        assert_eq!(search(&index, "charlie"), vec!["a.md"]);
        assert!(search(&index, "bravo").is_empty());
        let counts = lock(&index).as_ref().unwrap().counts().unwrap();
        assert_eq!((counts.notes, counts.conflicts), (1, 1), "a Syncthing copy is a copy with or without its original");
    }

    #[test]
    fn a_full_pass_reads_the_exact_names_the_vault_walk_listed() {
        // A5: reading is not writing. Leading whitespace and a backslash are ordinary filename
        // bytes on macOS; normalising them can index another note's text or silently drop a note.
        let v = tempfile::tempdir().unwrap();
        write(v.path(), " lead.md", "leading-space-token");
        write(v.path(), "lead.md", "plain-name-token");
        write(v.path(), "a\\b.md", "backslash-token");
        let index = with_index();

        let report = full(&index, v.path(), &Rules::default(), &|| true).unwrap();

        assert_eq!(report.added, 3);
        assert_eq!(search(&index, "leading-space-token"), vec![" lead.md"]);
        assert_eq!(search(&index, "plain-name-token"), vec!["lead.md"]);
        assert_eq!(search(&index, "backslash-token"), vec!["a\\b.md"]);
    }

    #[test]
    fn a_pass_told_to_stop_stops() {
        let v = tempfile::tempdir().unwrap();
        for i in 0..(BATCH * 2 + 5) {
            write(v.path(), &format!("n{i}.md"), "x");
        }
        let index = with_index();
        let calls = std::cell::Cell::new(0);
        // Two questions per batch (before parsing, and again under the lock): yes to the first
        // batch's two, no from then on.
        let r = full(&index, v.path(), &Rules::default(), &|| {
            calls.set(calls.get() + 1);
            calls.get() <= 2
        })
        .unwrap();
        assert_eq!(r.added as usize, BATCH);
    }

    #[test]
    fn targeted_updates_saved_notes_and_handles_deletes_renames_and_folders_without_a_walk() {
        let v = tempfile::tempdir().unwrap();
        write(v.path(), "a.md", "one");
        write(v.path(), "Folder/inner.md", "deep");
        let index = with_index();
        full(&index, v.path(), &Rules::default(), &|| true).unwrap();
        let done = |rels: &[&str]| match targeted(&index, v.path(), &Rules::default(), &rels.iter().map(|r| r.to_string()).collect::<Vec<_>>(), &|| true).unwrap() {
            Targeted::Done(r) => r,
            Targeted::NeedsFull => panic!("{rels:?} needed a full pass"),
        };

        write(v.path(), "a.md", "one two three");
        write(v.path(), "new.md", "fresh");
        let r = done(&["a.md", "new.md"]);
        assert_eq!((r.added, r.updated, r.removed), (1, 1, 0));
        assert_eq!(search(&index, "three"), vec!["a.md"]);

        fs::rename(v.path().join("a.md"), v.path().join("renamed.md")).unwrap();
        let r = done(&["a.md", "renamed.md"]);
        assert_eq!((r.added, r.removed), (1, 1));
        assert_eq!(search(&index, "three"), vec!["renamed.md"]);

        fs::rename(v.path().join("Folder"), v.path().join("Moved")).unwrap();
        done(&["Folder", "Moved"]);
        assert_eq!(search(&index, "deep"), vec!["Moved/inner.md"]);

        assert!(matches!(targeted(&index, v.path(), &Rules::default(), &[".obsidian/workspace.json".into()], &|| true).unwrap(), Targeted::Done(_)));
    }

    #[test]
    fn a_deleted_original_turns_its_icloud_twin_into_a_note() {
        let v = tempfile::tempdir().unwrap();
        write(v.path(), "Plan.md", "original");
        write(v.path(), "Plan 2.md", "twin");
        let index = with_index();
        full(&index, v.path(), &Rules::default(), &|| true).unwrap();
        assert_eq!(lock(&index).as_ref().unwrap().counts().unwrap(), crate::vault::index::Counts { notes: 1, conflicts: 1 });
        fs::remove_file(v.path().join("Plan.md")).unwrap();
        targeted(&index, v.path(), &Rules::default(), &["Plan.md".into()], &|| true).unwrap();
        assert_eq!(lock(&index).as_ref().unwrap().counts().unwrap(), crate::vault::index::Counts { notes: 1, conflicts: 0 });
        assert_eq!(search(&index, "twin"), vec!["Plan 2.md"]);
    }

    #[test]
    fn a_targeted_job_from_a_vault_no_longer_current_writes_nothing() {
        // Read from vault A, and by the time it has the lock the user has switched to B (or
        // erased the index): A's notes must not land in B's index.
        let v = tempfile::tempdir().unwrap();
        write(v.path(), "a.md", "from the old vault");
        let index = with_index();
        let r = targeted(&index, v.path(), &Rules::default(), &["a.md".into()], &|| false).unwrap();
        assert_eq!(r, Targeted::Done(Report { elapsed_ms: 0, ..Report::default() }));
        assert_eq!(lock(&index).as_ref().unwrap().counts().unwrap().notes, 0);
    }

    #[test]
    #[ignore = "a measurement, not a check: `cargo test --release vault_scale -- --ignored --nocapture`"]
    fn vault_scale() {
        // The owner-sized vault (580 notes) and the design size (50,000), generated. Notes are a
        // few paragraphs with headings, frontmatter and tags, 0.5–6 KB, the shape of a working
        // vault; 66 conflict copies in the small one, as in the owner's.
        for (notes, conflicts) in [(580usize, 66usize), (50_000, 400)] {
            let v = tempfile::tempdir().unwrap();
            let words = ["deploy", "roadmap", "invoice", "meeting", "kubernetes", "budget", "travel", "recipe", "garden", "piano", "tax", "lease"];
            let t = Instant::now();
            for i in 0..notes {
                let w = words[i % words.len()];
                let w2 = words[(i * 7 + 3) % words.len()];
                let paras = 2 + i % 12;
                let mut body = format!("---\naliases: [{w} {i}]\ntags: [{w2}, area/{w}]\n---\n# {w} notes {i}\n");
                for p in 0..paras {
                    body.push_str(&format!("## Section {p}\nWe discussed the {w} plan with the {w2} team on day {p}. Unique token zx{i}q{p}. #{w2}\n- [ ] follow up {p}\n\n"));
                }
                write(v.path(), &format!("Folder{}/{w} note {i}.md", i % 40), &body);
            }
            for i in 0..conflicts {
                write(v.path(), &format!("Folder{}/{} note {i}.sync-conflict-20261027-101500-ABCDEFG.md", i % 40, words[i % words.len()]), "old");
            }
            let generated = t.elapsed();
            let index = with_index();
            let t = Instant::now();
            let r = full(&index, v.path(), &Rules::default(), &|| true).unwrap();
            let first = t.elapsed();
            let t = Instant::now();
            let again = full(&index, v.path(), &Rules::default(), &|| true).unwrap();
            let rescan = t.elapsed();
            let mut search_times = Vec::new();
            for q in ["roadmap", "kubernetes budget", "zx123q4", "follow up", "pia", "section 3 garden", "tax"] {
                let t = Instant::now();
                let hits = lock(&index).as_ref().unwrap().search(q, 20).unwrap();
                search_times.push((q, t.elapsed(), hits.len()));
            }
            println!(
                "vault_scale notes={notes} conflicts={} generate={generated:?} first_index={first:?} ({} added) unchanged_rescan={rescan:?} ({} unchanged)",
                r.conflicts, r.added, again.unchanged
            );
            for (q, d, n) in search_times {
                println!("vault_scale notes={notes} search {q:?}: {d:?} ({n} hits)");
            }
            assert_eq!(r.added as usize, notes);
            assert_eq!(r.conflicts as usize, conflicts);
        }
    }
}
