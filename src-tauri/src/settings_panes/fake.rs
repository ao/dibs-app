//! A [`SettingsHost`] for tests: facts and languages as given, every open recorded, and what
//! the real host refuses refused here too (AGENTS.md §1.5).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use super::facts::Facts;
use super::host::{OpenTarget, SettingsHost};

#[derive(Default)]
pub struct FakeHost {
    /// The user's languages, best first: `["de", "en"]`.
    pub preferred: Vec<String>,
    pub facts: Facts,
    /// `(domain, key, value)`.
    pub preferences: Vec<(String, String, bool)>,
    pub disabled: Vec<String>,
    pub signed_in: Option<bool>,
    pub build: Option<String>,
    /// What `open` was asked, in order.
    pub opened: Mutex<Vec<OpenTarget>>,
    /// How many times anything was asked — `nothing_is_read_while_the_switch_is_off`'s observable.
    pub asked: AtomicUsize,
}

impl FakeHost {
    pub fn english() -> Self {
        Self { preferred: vec!["en".into()], signed_in: Some(true), build: Some("25G241".into()), ..Self::default() }
    }

    pub fn opened(&self) -> Vec<OpenTarget> {
        self.opened.lock().unwrap().clone()
    }

    pub fn asked(&self) -> usize {
        self.asked.load(Ordering::SeqCst)
    }

    fn ask(&self) {
        self.asked.fetch_add(1, Ordering::SeqCst);
    }
}

impl SettingsHost for FakeHost {
    /// The first preferred language the bundle has, by its whole tag and then by its language
    /// alone (`de-DE` → `de`) — a plain version of what macOS does.
    fn localization(&self, available: &[String]) -> Option<String> {
        self.ask();
        for want in &self.preferred {
            let want = want.replace('-', "_");
            if let Some(hit) = available.iter().find(|a| **a == want) {
                return Some(hit.clone());
            }
            let lang = want.split('_').next().unwrap_or("");
            if let Some(hit) = available.iter().find(|a| *a == lang) {
                return Some(hit.clone());
            }
        }
        None
    }

    fn languages(&self) -> Vec<String> {
        self.ask();
        self.preferred.clone()
    }

    fn facts(&self) -> Facts {
        self.ask();
        self.facts.clone()
    }

    fn preference(&self, domain: &str, key: &str) -> Option<bool> {
        self.ask();
        Some(self.preferences.iter().any(|(d, k, v)| d == domain && k == key && *v))
    }

    fn disabled(&self) -> Vec<String> {
        self.ask();
        self.disabled.clone()
    }

    fn signed_in(&self) -> Option<bool> {
        self.ask();
        self.signed_in
    }

    fn open(&self, target: &OpenTarget) -> Result<(), String> {
        self.ask();
        match target {
            OpenTarget::Url(url) if url.starts_with(super::ids::SCHEME) => {}
            OpenTarget::PrefPane(path) if path.extension().is_some_and(|e| e == "prefPane") => {}
            _ => return Err("that is not a System Settings pane".into()),
        }
        self.opened.lock().unwrap().push(target.clone());
        Ok(())
    }

    fn type_icon_png(&self, _uti: &str, _edge: u32) -> Option<Vec<u8>> {
        self.ask();
        None
    }

    fn os_build(&self) -> Option<String> {
        self.ask();
        self.build.clone()
    }
}
