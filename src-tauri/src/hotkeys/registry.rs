//! Maps global accelerators to surfaces.
//!
//! A registry rather than a hardcoded shortcut, so a new surface claims a hotkey
//! without touching another surface's code (spec §6). This is what let the Ask
//! surface take ⌥Space without the clipboard stream being involved.

use crate::contracts::SurfaceId;
use crate::platform::{Hotkeys, PlatformError, Result};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

pub struct HotkeyRegistry {
    backend: Arc<dyn Hotkeys>,
    bindings: Mutex<HashMap<SurfaceId, String>>,
    /// Held across every change of a registration — a bind, an unbind, a rebind's two halves and
    /// the read of the settings it binds from — so two changes never interleave (final hunt 040
    /// #8). `set_setting` runs off the main thread since 0.4.0, and `MacHotkeys::register` is a
    /// round trip to it: Ask AI on read ⌥Space and went to the OS; off, meanwhile, released a chord
    /// that was not registered yet; then on's registration landed, and ⌥Space was taken from every
    /// app with Ask AI off. Not `bindings`' lock: that one is read on every keypress
    /// (`surface_for`), which must not wait for a main-thread round trip.
    turn: Mutex<()>,
}

impl HotkeyRegistry {
    pub fn new(backend: Arc<dyn Hotkeys>) -> Self {
        Self {
            backend,
            bindings: Mutex::new(HashMap::new()),
            turn: Mutex::new(()),
        }
    }

    fn take_turn(&self) -> std::sync::MutexGuard<'_, ()> {
        // A panic inside a registration leaves nothing half-written that a later turn could trip
        // on: `bindings` is updated only after the OS answered.
        self.turn.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Bind an accelerator to a surface.
    ///
    /// Registers with the OS *before* recording the mapping, so a refused bind
    /// cannot leave behind a binding that does not exist. That ordering is why a
    /// hotkey conflict shows up in settings instead of as a dead keystroke.
    pub fn bind(&self, surface: SurfaceId, accelerator: &str) -> Result<()> {
        let _turn = self.take_turn();
        self.bind_in_turn(surface, accelerator)
    }

    fn bind_in_turn(&self, surface: SurfaceId, accelerator: &str) -> Result<()> {
        if accelerator.trim().is_empty() {
            // An empty accelerator means "unbound", which is a legitimate
            // configuration (the settings surface ships that way).
            return Ok(());
        }

        self.backend.register(surface.label_for_hotkey(), accelerator)?;
        self.bindings
            .lock()
            .unwrap()
            .insert(surface, accelerator.to_string());
        Ok(())
    }

    /// Move a surface to a different accelerator, releasing the old one first — in one turn.
    pub fn rebind(&self, surface: SurfaceId, accelerator: &str) -> Result<()> {
        let _turn = self.take_turn();
        self.unbind_in_turn(surface);
        self.bind_in_turn(surface, accelerator)
    }

    /// Move a surface to the accelerator the settings give it now ([`configured_accelerator`]), and
    /// hand `then` the accelerator and whether the OS took it — the read, the rebind and `then` in
    /// one turn, so of two rebinds at once the one that read the settings last binds last, and
    /// what `then` records (the hotkey banner's conflicts) is that one's too.
    pub fn rebind_configured<R>(
        &self,
        surface: SurfaceId,
        settings: &crate::settings::Settings,
        then: impl FnOnce(&str, Result<()>) -> R,
    ) -> R {
        let _turn = self.take_turn();
        let accelerator = configured_accelerator(surface, settings);
        self.unbind_in_turn(surface);
        let outcome = self.bind_in_turn(surface, &accelerator);
        then(&accelerator, outcome)
    }

    /// Run `work` in the registry's turn: for a registration that is not a surface's — the
    /// stickies' chord (`stickies::commands`), on a backend of its own — so it is one more change
    /// that never interleaves with the others. Never from the main thread: a registration inside
    /// `work` waits for it.
    pub fn in_turn<R>(&self, work: impl FnOnce() -> R) -> R {
        let _turn = self.take_turn();
        work()
    }

    pub fn unbind(&self, surface: SurfaceId) {
        let _turn = self.take_turn();
        self.unbind_in_turn(surface);
    }

    fn unbind_in_turn(&self, surface: SurfaceId) {
        self.backend.unregister(surface.label_for_hotkey());
        self.bindings.lock().unwrap().remove(&surface);
    }

    /// Which surface owns this accelerator, if any. The global-shortcut handler
    /// uses this to route a keypress to a surface.
    pub fn surface_for(&self, accelerator: &str) -> Option<SurfaceId> {
        self.bindings
            .lock()
            .unwrap()
            .iter()
            .find(|(_, a)| a.as_str() == accelerator)
            .map(|(s, _)| *s)
    }

    pub fn accelerator_for(&self, surface: SurfaceId) -> Option<String> {
        self.bindings.lock().unwrap().get(&surface).cloned()
    }

    /// Every current binding, for the settings UI.
    pub fn all(&self) -> Vec<(SurfaceId, String)> {
        let mut v: Vec<_> = self
            .bindings
            .lock()
            .unwrap()
            .iter()
            .map(|(s, a)| (*s, a.clone()))
            .collect();
        v.sort_by_key(|(s, _)| s.label());
        v
    }
}

impl SurfaceId {
    /// The id handed to the OS hotkey backend. Distinct from `label()` (the
    /// window label) so the two can diverge later without silent breakage.
    pub fn label_for_hotkey(&self) -> &'static str {
        match self {
            SurfaceId::Clipboard => "surface.clipboard",
            SurfaceId::Ask => "surface.ask",
            SurfaceId::Settings => "surface.settings",
        }
    }
}

/// The accelerator `surface` should hold right now. Empty means "unbound".
///
/// One function for startup ([`bind_all_from_settings`]) and for every live
/// rebind (`ipc::commands::rebind_surface`), so the two cannot disagree about
/// whether a chord is held — which is the bug class `rebind_surface` was written
/// to end.
///
/// **Ask holds nothing while Ask AI is off.** Its chord opens a surface that is
/// not drawn, and as a *global* shortcut it would also take the keystroke away
/// from every other application for no benefit. Unbinding it means the stored
/// chord is kept, not cleared: switching AI back on restores the one the user
/// chose.
pub fn configured_accelerator(surface: SurfaceId, settings: &crate::settings::Settings) -> String {
    if surface == SurfaceId::Ask && !crate::ai::enabled(settings) {
        return String::new();
    }
    settings
        .get_str(surface.hotkey_setting_key())
        .unwrap_or_default()
}

/// Bind every surface from its configured accelerator.
///
/// A failure to bind one surface must not prevent the others, and must not
/// prevent launch: an app that refuses to start because another program owns a
/// hotkey is worse than one that starts and says so (spec §10). Returns the
/// surfaces that could not be bound, for the UI to report.
pub fn bind_all_from_settings(
    registry: &HotkeyRegistry,
    settings: &crate::settings::Settings,
) -> Vec<(SurfaceId, PlatformError)> {
    let mut failures = Vec::new();

    for surface in [SurfaceId::Clipboard, SurfaceId::Ask, SurfaceId::Settings] {
        let accel = configured_accelerator(surface, settings);
        if let Err(e) = registry.bind(surface, &accel) {
            tracing::error!("could not bind {accel} for {:?}: {e}", surface);
            failures.push((surface, e));
        }
    }

    failures
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::fake::FakeHotkeys;

    fn registry() -> (HotkeyRegistry, Arc<FakeHotkeys>) {
        let fake = Arc::new(FakeHotkeys::new());
        (HotkeyRegistry::new(fake.clone()), fake)
    }

    #[test]
    fn binds_multiple_surfaces_to_distinct_accelerators() {
        let (reg, fake) = registry();

        reg.bind(SurfaceId::Clipboard, "CmdOrCtrl+Shift+C").unwrap();
        reg.bind(SurfaceId::Ask, "Alt+Space").unwrap();

        assert_eq!(fake.registered().len(), 2);
        assert_eq!(reg.surface_for("Alt+Space"), Some(SurfaceId::Ask));
        assert_eq!(
            reg.surface_for("CmdOrCtrl+Shift+C"),
            Some(SurfaceId::Clipboard)
        );
    }

    #[test]
    fn rebinding_releases_the_old_accelerator() {
        let (reg, fake) = registry();
        reg.bind(SurfaceId::Clipboard, "CmdOrCtrl+Shift+C").unwrap();

        reg.rebind(SurfaceId::Clipboard, "CmdOrCtrl+Shift+V").unwrap();

        assert_eq!(
            fake.registered(),
            vec![(
                "surface.clipboard".to_string(),
                "CmdOrCtrl+Shift+V".to_string()
            )]
        );
        assert_eq!(reg.surface_for("CmdOrCtrl+Shift+C"), None);
        assert_eq!(
            reg.accelerator_for(SurfaceId::Clipboard).as_deref(),
            Some("CmdOrCtrl+Shift+V")
        );
    }

    #[test]
    fn rejects_an_accelerator_already_taken_and_leaves_no_phantom_binding() {
        let (reg, _fake) = registry();
        reg.bind(SurfaceId::Clipboard, "Alt+Space").unwrap();

        let err = reg.bind(SurfaceId::Ask, "Alt+Space").unwrap_err();

        assert!(matches!(err, PlatformError::HotkeyTaken(_)));
        // The failed bind must not have overwritten the successful one.
        assert_eq!(reg.surface_for("Alt+Space"), Some(SurfaceId::Clipboard));
        assert_eq!(reg.accelerator_for(SurfaceId::Ask), None);
    }

    #[test]
    fn an_empty_accelerator_means_unbound_rather_than_an_error() {
        // The settings surface ships with no hotkey. That is a configuration,
        // not a failure, and must not produce a startup error.
        let (reg, fake) = registry();

        reg.bind(SurfaceId::Settings, "").unwrap();

        assert!(fake.registered().is_empty());
        assert_eq!(reg.accelerator_for(SurfaceId::Settings), None);
    }

    #[test]
    fn rebinding_to_an_accelerator_owned_by_another_surface_fails_but_frees_nothing_else() {
        let (reg, _fake) = registry();
        reg.bind(SurfaceId::Clipboard, "Alt+Space").unwrap();
        reg.bind(SurfaceId::Ask, "CmdOrCtrl+Shift+A").unwrap();

        // Ask tries to take the clipboard's accelerator.
        let err = reg.rebind(SurfaceId::Ask, "Alt+Space").unwrap_err();

        assert!(matches!(err, PlatformError::HotkeyTaken(_)));
        // Ask is now unbound (its old accelerator was released before the failed
        // bind) but the clipboard is untouched. Losing your own binding on a
        // failed rebind is acceptable; corrupting someone else's is not.
        assert_eq!(reg.surface_for("Alt+Space"), Some(SurfaceId::Clipboard));
        assert_eq!(reg.accelerator_for(SurfaceId::Ask), None);
    }

    #[test]
    fn all_returns_bindings_in_a_stable_order() {
        let (reg, _fake) = registry();
        reg.bind(SurfaceId::Ask, "Alt+Space").unwrap();
        reg.bind(SurfaceId::Clipboard, "CmdOrCtrl+Shift+C").unwrap();

        let all = reg.all();

        // Stable order so the settings UI does not reshuffle between renders.
        assert_eq!(all[0].0, SurfaceId::Ask);
        assert_eq!(all[1].0, SurfaceId::Clipboard);
    }

    fn settings_as_shipped() -> (tempfile::TempDir, crate::settings::Settings) {
        let dir = tempfile::tempdir().unwrap();
        let settings = crate::settings::Settings::load(dir.path());
        (dir, settings)
    }

    fn ids(fake: &FakeHotkeys) -> Vec<String> {
        fake.registered().into_iter().map(|(id, _)| id).collect()
    }

    #[test]
    fn the_ask_chord_is_handed_to_the_os_only_while_ai_is_on() {
        // ⌥Space with AI off would open a surface that is not drawn — and, being a *global*
        // chord, it would also take the keystroke away from every other application for
        // nothing. So with `ai.enabled` false it is not registered at all, and the
        // keypress reaches the frontmost app as if Dibs were not there.
        let (_dir, settings) = settings_as_shipped();
        // Ask ships with no chord since 0.1.5 (it is ⌘5 in the window), so this is a user
        // who gave it one — which is the case worth proving: a chord they chose is still
        // withheld while AI is off.
        settings
            .set("hotkey.surface.ask", serde_json::json!("Alt+Space"))
            .unwrap();
        let (reg, fake) = registry();

        let failures = bind_all_from_settings(&reg, &settings);

        assert!(failures.is_empty(), "{failures:?}");
        assert!(!ids(&fake).contains(&"surface.ask".to_owned()), "{:?}", fake.registered());
        assert_eq!(reg.accelerator_for(SurfaceId::Ask), None);
        // Everything else binds exactly as before.
        assert!(ids(&fake).contains(&"surface.clipboard".to_owned()));

        settings.set(crate::ai::ENABLED_KEY, serde_json::json!(true)).unwrap();
        let (reg, fake) = registry();
        bind_all_from_settings(&reg, &settings);
        assert!(
            fake.registered().contains(&("surface.ask".to_owned(), "Alt+Space".to_owned())),
            "{:?}",
            fake.registered()
        );
        assert_eq!(reg.accelerator_for(SurfaceId::Ask).as_deref(), Some("Alt+Space"));
    }

    /// A backend whose first `register` parks until the test lets it go — the main-thread round
    /// trip `MacHotkeys::register` makes, held open.
    struct ParkedHotkeys {
        inner: FakeHotkeys,
        armed: std::sync::atomic::AtomicBool,
        parked: Mutex<std::sync::mpsc::Sender<()>>,
        go: Mutex<std::sync::mpsc::Receiver<()>>,
    }

    impl Hotkeys for ParkedHotkeys {
        fn register(&self, id: &str, accelerator: &str) -> Result<()> {
            if self.armed.swap(false, std::sync::atomic::Ordering::SeqCst) {
                self.parked.lock().unwrap().send(()).unwrap();
                self.go.lock().unwrap().recv().unwrap();
            }
            self.inner.register(id, accelerator)
        }

        fn unregister(&self, id: &str) {
            self.inner.unregister(id);
        }
    }

    #[test]
    fn ask_ai_on_then_off_at_once_leaves_the_ask_chord_released() {
        // Final hunt 040 #8: `set_setting` runs off the main thread since 0.4.0, and a rebind was
        // a read of the settings, an unbind and a bind, with nothing held across them. Ask AI on
        // read ⌥Space and went to the OS; off, meanwhile, read "no chord" and released a chord
        // that was not registered yet; then on's registration landed — ⌥Space grabbed from every
        // app with Ask AI off. A rebind now reads the settings and binds in one turn, so the one
        // that reads last binds last.
        let (_dir, settings) = settings_as_shipped();
        settings.set("hotkey.surface.ask", serde_json::json!("Alt+Space")).unwrap();
        settings.set(crate::ai::ENABLED_KEY, serde_json::json!(true)).unwrap();
        let (parked_tx, parked_rx) = std::sync::mpsc::channel();
        let (go_tx, go_rx) = std::sync::mpsc::channel();
        let backend = Arc::new(ParkedHotkeys {
            inner: FakeHotkeys::new(),
            armed: std::sync::atomic::AtomicBool::new(true),
            parked: Mutex::new(parked_tx),
            go: Mutex::new(go_rx),
        });
        let reg = HotkeyRegistry::new(backend.clone());
        let off_done = std::sync::atomic::AtomicBool::new(false);

        std::thread::scope(|scope| {
            // On: parks inside the OS registration of ⌥Space.
            let on = scope.spawn(|| reg.rebind_configured(SurfaceId::Ask, &settings, |_, outcome| outcome));
            parked_rx.recv().unwrap();
            // Off, while on is still with the OS.
            settings.set(crate::ai::ENABLED_KEY, serde_json::json!(false)).unwrap();
            let off = scope.spawn(|| {
                let done = reg.rebind_configured(SurfaceId::Ask, &settings, |_, outcome| outcome);
                off_done.store(true, std::sync::atomic::Ordering::SeqCst);
                done
            });
            // Every chance for off to finish first — a bounded count of yields, never a time. Held
            // to its turn it cannot; without one it does, and on's late registration wins.
            // A deadline, not a count of yields: under the whole suite's load (the container release gate,
            // 2026-12-07) a count ran out in milliseconds, before the thread or task it waits for was scheduled.
            let give_up_at = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while std::time::Instant::now() < give_up_at {
                if off_done.load(std::sync::atomic::Ordering::SeqCst) {
                    break;
                }
                std::thread::yield_now();
            }
            go_tx.send(()).unwrap();
            on.join().unwrap().unwrap();
            off.join().unwrap().unwrap();
        });

        assert!(!ids(&backend.inner).contains(&"surface.ask".to_owned()), "{:?}", backend.inner.registered());
        assert_eq!(reg.accelerator_for(SurfaceId::Ask), None);
    }

    #[test]
    fn a_keypress_is_routed_while_a_rebind_waits_for_the_main_thread() {
        // The turn is held across `MacHotkeys::register`, which waits for the main thread
        // (`tauri-plugin-global-shortcut` runs the OS call there and blocks on its answer). The
        // global-shortcut handler that routes a keypress runs ON the main thread and reads
        // `all()`: if routing waited for the turn, a chord pressed during a rebind — Ask AI
        // switched in Settings — would leave the main thread waiting for a worker that waits for
        // the main thread, and the app would hang. Routing reads only `bindings`, so it answers
        // while the rebind is parked. A bounded count of yields, never a time; on a regression
        // the parked rebind is let go, so the test fails rather than hangs.
        let (_dir, settings) = settings_as_shipped();
        settings.set("hotkey.surface.ask", serde_json::json!("Alt+Space")).unwrap();
        settings.set(crate::ai::ENABLED_KEY, serde_json::json!(true)).unwrap();
        let (parked_tx, parked_rx) = std::sync::mpsc::channel();
        let (go_tx, go_rx) = std::sync::mpsc::channel();
        let backend = Arc::new(ParkedHotkeys {
            inner: FakeHotkeys::new(),
            armed: std::sync::atomic::AtomicBool::new(false),
            parked: Mutex::new(parked_tx),
            go: Mutex::new(go_rx),
        });
        let reg = HotkeyRegistry::new(backend.clone());
        reg.bind(SurfaceId::Clipboard, "CmdOrCtrl+Shift+V").unwrap();
        backend.armed.store(true, std::sync::atomic::Ordering::SeqCst);
        let routed_done = std::sync::atomic::AtomicBool::new(false);

        let (answered, routed) = std::thread::scope(|scope| {
            let rebind = scope.spawn(|| reg.rebind_configured(SurfaceId::Ask, &settings, |_, outcome| outcome));
            parked_rx.recv().unwrap();
            // The main thread's handler, while the rebind holds the turn and waits for it.
            let routing = scope.spawn(|| {
                let found = crate::hotkeys::surface_for_shortcut(
                    &reg.all(),
                    &"CmdOrCtrl+Shift+V".parse().expect("a chord the plugin parses"),
                );
                routed_done.store(true, std::sync::atomic::Ordering::SeqCst);
                found
            });
            // A deadline, not a count of yields: under the whole suite's load (the container release gate,
            // 2026-12-07) a count ran out in milliseconds, before the thread or task it waits for was scheduled.
            let give_up_at = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while std::time::Instant::now() < give_up_at {
                if routed_done.load(std::sync::atomic::Ordering::SeqCst) {
                    break;
                }
                std::thread::yield_now();
            }
            let answered = routed_done.load(std::sync::atomic::Ordering::SeqCst);
            go_tx.send(()).unwrap();
            rebind.join().unwrap().unwrap();
            (answered, routing.join().unwrap())
        });

        assert!(answered, "routing a keypress waited for a rebind's turn — the main thread would deadlock");
        assert_eq!(routed, Some(SurfaceId::Clipboard));
        assert_eq!(reg.accelerator_for(SurfaceId::Ask).as_deref(), Some("Alt+Space"));
    }

    #[test]
    fn switching_ai_off_releases_the_ask_chord_without_touching_the_others() {
        // `set_setting`'s `ai.enabled` arm rebinds Ask to `configured_accelerator`, the same
        // value startup binds — so turning AI off takes effect now rather than at the next
        // launch (the stale-hotkey bug `rebind_surface` exists for), and turning it on
        // registers the chord the user had chosen, not the default.
        let (_dir, settings) = settings_as_shipped();
        settings.set(crate::ai::ENABLED_KEY, serde_json::json!(true)).unwrap();
        settings.set("hotkey.surface.ask", serde_json::json!("CmdOrCtrl+Shift+K")).unwrap();
        let (reg, fake) = registry();
        bind_all_from_settings(&reg, &settings);
        assert_eq!(reg.accelerator_for(SurfaceId::Ask).as_deref(), Some("CmdOrCtrl+Shift+K"));

        settings.set(crate::ai::ENABLED_KEY, serde_json::json!(false)).unwrap();
        reg.rebind(SurfaceId::Ask, &configured_accelerator(SurfaceId::Ask, &settings)).unwrap();
        assert!(!ids(&fake).contains(&"surface.ask".to_owned()), "{:?}", fake.registered());
        assert!(ids(&fake).contains(&"surface.clipboard".to_owned()));

        settings.set(crate::ai::ENABLED_KEY, serde_json::json!(true)).unwrap();
        reg.rebind(SurfaceId::Ask, &configured_accelerator(SurfaceId::Ask, &settings)).unwrap();
        assert_eq!(reg.accelerator_for(SurfaceId::Ask).as_deref(), Some("CmdOrCtrl+Shift+K"));
    }
}
