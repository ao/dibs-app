//! The "similar things" of design §7 that are verbs rather than places: **Keep Awake**, **Wi‑Fi on
//! and off** and **Start Screen Saver**, as `system.*` commands beside Lock Screen and Toggle
//! Bluetooth (`actions::system`) — so the launcher lists them the way it lists those, by
//! `commandsOnly`'s `system.` namespace.
//!
//! Here rather than in `actions::system`'s table because each needs one native call the
//! `SystemControls` trait does not have, and this stream owns its own seam ([`Extras`],
//! `platform/macos/system_settings.rs`) rather than widening a shared trait. The shape is the
//! same: **read → decide → set**, the deciding half pure and tested on a fake.
//!
//! | Verb | How | Asks for |
//! |---|---|---|
//! | Keep Awake / Stop Keeping Awake | `IOPMAssertionCreateWithName` (`PreventUserIdleDisplaySleep`) and `IOPMAssertionRelease` | nothing: "no special privileges are necessary" |
//! | Toggle Wi‑Fi | CoreWLAN `-[CWInterface setPower:error:]` | nothing, measured on macOS 26.7.1 — unless the user turned on Wi‑Fi's "require administrator" option, when macOS refuses or asks, and the toast says where |
//! | Start Screen Saver | `NSWorkspace` opens `/System/Library/CoreServices/ScreenSaverEngine.app` | nothing |
//!
//! None spawns a process, so none declares `Permission::Shell`.
//!
//! **Keep Awake's state is visible**: its row reads "Stop Keeping Awake" while it holds, and the
//! toast says for how long it held. The assertion is released by the second run and when Dibs
//! quits (`lib.rs`'s `on_exit`); macOS also drops an assertion whose process has gone, so a crash
//! cannot leave the Mac awake.

use std::sync::{Arc, Mutex};
use std::time::Instant;

use async_trait::async_trait;

use crate::actions::{Action, ActionContext, ActionError, Result};
use crate::contracts::{ActionKind, ActionResult, Permission, ToastVariant};

/// The native half: `platform/macos/system_settings.rs`'s `MacExtras`, or a fake.
pub trait Extras: Send + Sync {
    /// Whether Wi‑Fi is on, or `None` with no Wi‑Fi interface.
    fn wifi_power(&self) -> Option<bool>;
    fn set_wifi_power(&self, on: bool) -> std::result::Result<(), String>;
    /// Hold the Mac awake, returning the assertion to release.
    fn hold_awake(&self) -> std::result::Result<u32, String>;
    fn release_awake(&self, assertion: u32) -> std::result::Result<(), String>;
    fn start_screen_saver(&self) -> std::result::Result<(), String>;
}

/// The native handle, and the one Keep Awake assertion this process holds, if any.
pub struct KeepAwake {
    extras: Arc<dyn Extras>,
    held: Mutex<Option<(u32, Instant)>>,
}

impl KeepAwake {
    pub fn new(extras: Arc<dyn Extras>) -> Self {
        Self { extras, held: Mutex::new(None) }
    }

    pub fn is_held(&self) -> bool {
        self.held.lock().unwrap().is_some()
    }

    /// Release it, if held — every way out (`lib.rs`'s `on_exit`).
    pub fn release(&self) {
        if let Some((assertion, _)) = self.held.lock().unwrap().take() {
            if let Err(err) = self.extras.release_awake(assertion) {
                tracing::warn!("keep awake: the assertion would not release on the way out: {err}");
            }
        }
    }
}

/// The three verbs, sharing one native handle and one Keep Awake.
pub fn all(keep_awake: Arc<KeepAwake>) -> Vec<Arc<dyn Action>> {
    let extras = keep_awake.extras.clone();
    vec![
        Arc::new(Verb { kind: Which::KeepAwake, extras: extras.clone(), keep_awake: keep_awake.clone() }),
        Arc::new(Verb { kind: Which::Wifi, extras: extras.clone(), keep_awake: keep_awake.clone() }),
        Arc::new(Verb { kind: Which::ScreenSaver, extras, keep_awake }),
    ]
}

#[derive(Clone, Copy)]
enum Which {
    KeepAwake,
    Wifi,
    ScreenSaver,
}

struct Verb {
    kind: Which,
    extras: Arc<dyn Extras>,
    keep_awake: Arc<KeepAwake>,
}

fn toast(message: impl Into<String>) -> Result<ActionResult> {
    Ok(ActionResult::Toast { message: message.into(), variant: ToastVariant::Info })
}

/// `1 h 12 min`, `25 min`, `less than a minute`.
pub fn held_for(seconds: u64) -> String {
    let minutes = seconds / 60;
    match (minutes / 60, minutes % 60) {
        (0, 0) => "less than a minute".to_owned(),
        (0, m) => format!("{m} min"),
        (h, 0) => format!("{h} h"),
        (h, m) => format!("{h} h {m} min"),
    }
}

impl Verb {
    fn act(&self) -> Result<ActionResult> {
        match self.kind {
            Which::KeepAwake => {
                let mut held = self.keep_awake.held.lock().unwrap();
                match held.take() {
                    Some((assertion, since)) => {
                        if let Err(err) = self.extras.release_awake(assertion) {
                            *held = Some((assertion, since));
                            return Err(ActionError::Failed(format!("macOS would not let this Mac sleep again: {err}")));
                        }
                        toast(format!("This Mac can sleep again — it was kept awake for {}.", held_for(since.elapsed().as_secs())))
                    }
                    None => {
                        let assertion = self.extras.hold_awake().map_err(|err| ActionError::Failed(format!("macOS would not keep this Mac awake: {err}")))?;
                        *held = Some((assertion, Instant::now()));
                        toast("Keeping this Mac awake until you stop it or quit Dibs.")
                    }
                }
            }
            Which::Wifi => {
                let on = self
                    .extras
                    .wifi_power()
                    .ok_or_else(|| ActionError::Failed("this Mac did not report a Wi‑Fi interface".into()))?;
                self.extras.set_wifi_power(!on).map_err(|err| {
                    ActionError::Failed(format!(
                        "macOS would not turn Wi‑Fi {}: {err}. If this Mac asks for an administrator to change Wi‑Fi, that is \
                         set in System Settings › Wi‑Fi.",
                        if on { "off" } else { "on" }
                    ))
                })?;
                toast(if on { "Wi‑Fi off." } else { "Wi‑Fi on." })
            }
            Which::ScreenSaver => {
                self.extras.start_screen_saver().map_err(ActionError::Failed)?;
                // The screen saver covers everything; the panel goes first, as for Lock Screen.
                Ok(ActionResult::Close)
            }
        }
    }
}

#[async_trait]
impl Action for Verb {
    fn id(&self) -> &str {
        match self.kind {
            Which::KeepAwake => "system.keepawake",
            Which::Wifi => "system.wifi",
            Which::ScreenSaver => "system.screensaver",
        }
    }

    /// Keep Awake says what it will do now: "Stop Keeping Awake" while it holds.
    fn title(&self) -> &str {
        match self.kind {
            Which::KeepAwake if self.keep_awake.is_held() => "Stop Keeping Awake",
            Which::KeepAwake => "Keep Awake",
            Which::Wifi => "Toggle Wi-Fi",
            Which::ScreenSaver => "Start Screen Saver",
        }
    }

    fn keywords(&self) -> Vec<&str> {
        match self.kind {
            Which::KeepAwake => vec!["awake", "caffeinate", "caffeine", "coffee", "amphetamine", "insomnia", "no sleep", "prevent sleep", "stay awake"],
            Which::Wifi => vec!["wifi", "wi-fi", "wireless", "airport", "internet", "network", "offline"],
            Which::ScreenSaver => vec!["screensaver", "screen saver", "saver"],
        }
    }

    fn icon(&self) -> Option<&str> {
        Some(match self.kind {
            Which::KeepAwake => "☕",
            Which::Wifi => "📡",
            Which::ScreenSaver => "🌌",
        })
    }

    fn kind(&self) -> ActionKind {
        ActionKind::Global
    }

    fn needs(&self) -> &[Permission] {
        &[]
    }

    /// On a blocking thread, as `actions::system`'s verbs run: CoreWLAN and IOKit wait on daemons.
    async fn run(&self, _ctx: &ActionContext) -> Result<ActionResult> {
        let me = Verb { kind: self.kind, extras: self.extras.clone(), keep_awake: self.keep_awake.clone() };
        tokio::task::spawn_blocking(move || me.act())
            .await
            .map_err(|err| ActionError::Failed(format!("the verb did not finish: {err}")))?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    #[derive(Default)]
    struct FakeExtras {
        wifi: Mutex<Option<bool>>,
        refuse_wifi: bool,
        next: AtomicU32,
        held: Mutex<Vec<u32>>,
        released: Mutex<Vec<u32>>,
        savers: AtomicU32,
    }

    impl Extras for FakeExtras {
        fn wifi_power(&self) -> Option<bool> {
            *self.wifi.lock().unwrap()
        }
        fn set_wifi_power(&self, on: bool) -> std::result::Result<(), String> {
            if self.refuse_wifi {
                return Err("an administrator must approve this".into());
            }
            *self.wifi.lock().unwrap() = Some(on);
            Ok(())
        }
        fn hold_awake(&self) -> std::result::Result<u32, String> {
            let id = self.next.fetch_add(1, Ordering::SeqCst) + 1;
            self.held.lock().unwrap().push(id);
            Ok(id)
        }
        fn release_awake(&self, assertion: u32) -> std::result::Result<(), String> {
            self.released.lock().unwrap().push(assertion);
            Ok(())
        }
        fn start_screen_saver(&self) -> std::result::Result<(), String> {
            self.savers.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    fn verbs(extras: &Arc<FakeExtras>) -> (Vec<Arc<dyn Action>>, Arc<KeepAwake>) {
        let keep = Arc::new(KeepAwake::new(extras.clone()));
        (all(keep.clone()), keep)
    }

    fn run(verb: &Arc<dyn Action>) -> Result<ActionResult> {
        crate::actions::test_support::block_on(verb.run(&ActionContext::global()))
    }

    fn by_id<'a>(verbs: &'a [Arc<dyn Action>], id: &str) -> &'a Arc<dyn Action> {
        verbs.iter().find(|v| v.id() == id).unwrap()
    }

    #[test]
    fn keep_awake_holds_one_assertion_and_the_second_run_releases_it() {
        let extras = Arc::new(FakeExtras::default());
        let (verbs, keep) = verbs(&extras);
        let verb = by_id(&verbs, "system.keepawake");
        assert_eq!(verb.title(), "Keep Awake");
        run(verb).unwrap();
        assert!(keep.is_held());
        assert_eq!(verb.title(), "Stop Keeping Awake", "the row says what ↵ will do now");
        let Ok(ActionResult::Toast { message, .. }) = run(verb) else { panic!("a toast") };
        assert!(message.starts_with("This Mac can sleep again"), "{message}");
        assert_eq!(*extras.held.lock().unwrap(), [1]);
        assert_eq!(*extras.released.lock().unwrap(), [1]);
        assert_eq!(verb.title(), "Keep Awake");
    }

    #[test]
    fn quitting_releases_a_held_assertion_once() {
        let extras = Arc::new(FakeExtras::default());
        let (verbs, keep) = verbs(&extras);
        run(by_id(&verbs, "system.keepawake")).unwrap();
        keep.release();
        keep.release();
        assert_eq!(*extras.released.lock().unwrap(), [1]);
        assert!(!keep.is_held());
    }

    #[test]
    fn wifi_reads_then_sets_the_other_state() {
        let extras = Arc::new(FakeExtras { wifi: Mutex::new(Some(true)), ..FakeExtras::default() });
        let (verbs, _) = verbs(&extras);
        let Ok(ActionResult::Toast { message, .. }) = run(by_id(&verbs, "system.wifi")) else { panic!() };
        assert_eq!(message, "Wi‑Fi off.");
        assert_eq!(*extras.wifi.lock().unwrap(), Some(false));
    }

    #[test]
    fn a_refused_wifi_change_says_where_it_is_allowed() {
        let extras = Arc::new(FakeExtras { wifi: Mutex::new(Some(false)), refuse_wifi: true, ..FakeExtras::default() });
        let (verbs, _) = verbs(&extras);
        let Err(ActionError::Failed(message)) = run(by_id(&verbs, "system.wifi")) else { panic!() };
        assert!(message.contains("turn Wi‑Fi on") && message.contains("System Settings › Wi‑Fi"), "{message}");
        let none = Arc::new(FakeExtras::default());
        let (verbs, _) = super::tests::verbs(&none);
        assert!(run(by_id(&verbs, "system.wifi")).is_err(), "no interface is said, not guessed");
    }

    #[test]
    fn the_screen_saver_closes_the_panel_and_none_of_them_spawns_a_process() {
        let extras = Arc::new(FakeExtras::default());
        let (verbs, _) = verbs(&extras);
        assert!(matches!(run(by_id(&verbs, "system.screensaver")), Ok(ActionResult::Close)));
        assert_eq!(extras.savers.load(Ordering::SeqCst), 1);
        for verb in &verbs {
            assert!(verb.needs().is_empty(), "{} declares nothing", verb.id());
            assert!(verb.id().starts_with("system."), "the launcher lists `system.` verbs");
        }
    }

    #[test]
    fn how_long_it_held_reads_as_a_person_says_it() {
        assert_eq!(held_for(30), "less than a minute");
        assert_eq!(held_for(25 * 60), "25 min");
        assert_eq!(held_for(2 * 3600), "2 h");
        assert_eq!(held_for(72 * 60), "1 h 12 min");
    }
}
