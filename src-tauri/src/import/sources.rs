//! Which of Maccy, Clipy and Flycut are on this Mac, found without opening another app's container.
//!
//! Since macOS 14, reading another developer's container asks the user ("…would like to access data
//! from other apps"). Settings › Storage lists the sources every time it opens, so discovery must
//! never be what asks: a source is found by its app being installed, or by a file **outside**
//! `~/Library/Containers/`. The container is read only once the user clicks Import, and a refusal
//! there becomes a folder chooser, since a folder the user picks is one macOS lets Dibs read.

use super::item::ImportSource;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use ts_rs::TS;

/// A source Settings offers to import from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct FoundSource {
    pub source: ImportSource,
    pub name: String,
    /// Flycut writes its history when it quits, so the row says to quit it first.
    pub quit_first: bool,
    /// Clipy 1.2 or older, whose database Dibs cannot read: the row says to update Clipy.
    pub old_version: bool,
}

impl ImportSource {
    /// The app's bundle id, as `installed_apps` reports it.
    pub fn bundle_id(self) -> &'static str {
        match self {
            ImportSource::Maccy => "org.p0deje.Maccy",
            ImportSource::Clipy => "com.clipy-app.Clipy",
            ImportSource::Flycut => "com.generalarcade.flycut",
        }
    }
}

/// Where each source keeps its history, in the order they are tried. Maccy's and Clipy's are one
/// each — the file, and Clipy's folder (which holds `sqlite.db`, or 1.2's `default.realm`);
/// Flycut's are its own build's preferences, then the App Store build's, inside its container.
pub fn locations(home: &Path, source: ImportSource) -> Vec<PathBuf> {
    let library = home.join("Library");
    match source {
        ImportSource::Maccy => vec![library
            .join("Containers/org.p0deje.Maccy/Data/Library/Application Support/Maccy/Storage.sqlite")],
        ImportSource::Clipy => vec![library.join("Application Support/com.clipy-app.Clipy")],
        ImportSource::Flycut => vec![
            library.join("Preferences/com.generalarcade.flycut.plist"),
            library.join("Containers/com.generalarcade.flycut/Data/Library/Preferences/com.generalarcade.flycut.plist"),
        ],
    }
}

/// The file a source's history is in, inside `folder` — the folder [`locations`]'s file is in,
/// which is the one the folder chooser offers when macOS refused the read.
pub fn in_folder(folder: &Path, source: ImportSource) -> PathBuf {
    match source {
        ImportSource::Maccy => folder.join("Storage.sqlite"),
        ImportSource::Clipy => folder.to_path_buf(),
        ImportSource::Flycut => folder.join("com.generalarcade.flycut.plist"),
    }
}

/// Whether `path` is inside some app's container — never asked about before the user clicks.
pub fn in_a_container(home: &Path, path: &Path) -> bool {
    path.starts_with(home.join("Library/Containers"))
}

/// The sources on this Mac: each whose app is `installed`, or whose history is in a file outside
/// every container that `exists`. `exists` is never asked about a path inside one.
pub fn found(home: &Path, installed: &HashSet<String>, exists: &dyn Fn(&Path) -> bool) -> Vec<FoundSource> {
    let outside = |path: PathBuf| !in_a_container(home, &path) && exists(&path);
    ImportSource::ALL
        .into_iter()
        .filter_map(|source| {
            let app = installed.contains(source.bundle_id());
            let (on_disk, old_version) = match source {
                ImportSource::Clipy => {
                    let dir = &locations(home, source)[0];
                    let current = outside(dir.join("sqlite.db"));
                    let old = !current && outside(dir.join("default.realm"));
                    (current || old, old)
                }
                _ => (locations(home, source).into_iter().any(outside), false),
            };
            (app || on_disk).then(|| FoundSource {
                source,
                name: source.name().to_owned(),
                quit_first: source == ImportSource::Flycut,
                old_version,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    fn home() -> PathBuf {
        PathBuf::from("/Users/someone")
    }

    #[test]
    fn sources_are_found_by_their_app_or_by_a_file_outside_any_container() {
        let installed: HashSet<String> = ["org.p0deje.Maccy".to_owned()].into();
        let clipy_db = home().join("Library/Application Support/com.clipy-app.Clipy/sqlite.db");
        let exists = |p: &Path| p == clipy_db;

        let found = found(&home(), &installed, &exists);

        assert_eq!(
            found.iter().map(|f| f.source).collect::<Vec<_>>(),
            [ImportSource::Maccy, ImportSource::Clipy],
            "Flycut is neither installed nor has a file"
        );
        assert!(found.iter().all(|f| !f.old_version));
    }

    #[test]
    fn nothing_installed_and_nothing_on_disk_finds_nothing() {
        assert!(found(&home(), &HashSet::new(), &|_| false).is_empty());
    }

    #[test]
    fn discovery_never_looks_inside_another_apps_container() {
        // Opening Settings must not be what makes macOS ask about another app's data.
        let asked = RefCell::new(Vec::new());
        let exists = |p: &Path| {
            asked.borrow_mut().push(p.to_path_buf());
            true
        };
        let installed: HashSet<String> = ImportSource::ALL.iter().map(|s| s.bundle_id().to_owned()).collect();

        found(&home(), &installed, &exists);
        found(&home(), &HashSet::new(), &exists);

        assert!(!asked.borrow().is_empty());
        for path in asked.borrow().iter() {
            assert!(!path.to_string_lossy().contains("/Library/Containers/"), "asked about {path:?}");
        }
    }

    #[test]
    fn an_old_clipy_is_offered_and_says_so() {
        let realm = home().join("Library/Application Support/com.clipy-app.Clipy/default.realm");
        let exists = |p: &Path| p == realm;

        let found = found(&home(), &HashSet::new(), &exists);

        assert_eq!(found.len(), 1);
        assert_eq!(found[0].source, ImportSource::Clipy);
        assert!(found[0].old_version);
    }

    #[test]
    fn flycut_says_to_quit_it_first() {
        let installed: HashSet<String> = ["com.generalarcade.flycut".to_owned()].into();

        let found = found(&home(), &installed, &|_| false);

        assert_eq!(found.len(), 1);
        assert!(found[0].quit_first);
        assert_eq!(found[0].name, "Flycut");
    }

    #[test]
    fn a_chosen_folder_holds_the_file_the_location_names() {
        for source in ImportSource::ALL {
            let location = &locations(&home(), source)[0];
            let folder = match source {
                ImportSource::Clipy => location.clone(),
                _ => location.parent().unwrap().to_path_buf(),
            };
            assert_eq!(&in_folder(&folder, source), location, "{source:?}");
        }
    }
}
