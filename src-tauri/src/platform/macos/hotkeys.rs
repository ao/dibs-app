//! Global hotkey registration, backed by `tauri-plugin-global-shortcut`.

use crate::platform::{Hotkeys, PlatformError, Result};
use std::collections::HashMap;
use std::sync::Mutex;
use tauri::AppHandle;
use tauri_plugin_global_shortcut::GlobalShortcutExt;

pub struct MacHotkeys {
    app: AppHandle,
    /// The plugin keys on accelerator, not on our surface id, so we keep the
    /// mapping ourselves. Without it, `unregister` would have to release every
    /// accelerator — which would silently unbind other surfaces.
    by_id: Mutex<HashMap<String, String>>,
}

impl MacHotkeys {
    pub fn new(app: AppHandle) -> Self {
        Self {
            app,
            by_id: Mutex::new(HashMap::new()),
        }
    }
}

impl Hotkeys for MacHotkeys {
    fn register(&self, id: &str, accelerator: &str) -> Result<()> {
        self.app
            .global_shortcut()
            .register(accelerator)
            .map_err(|e| {
                // The OS does not cleanly distinguish "already taken" from other
                // failures, and either way the user's remedy is the same: pick a
                // different accelerator. So the message carries the accelerator,
                // which is what settings displays.
                PlatformError::HotkeyTaken(format!("{accelerator}: {e}"))
            })?;

        self.by_id
            .lock()
            .unwrap()
            .insert(id.to_string(), accelerator.to_string());
        Ok(())
    }

    fn unregister(&self, id: &str) {
        let accelerator = self.by_id.lock().unwrap().remove(id);
        if let Some(accel) = accelerator {
            if let Err(e) = self.app.global_shortcut().unregister(accel.as_str()) {
                tracing::warn!("failed to unregister {accel}: {e}");
            }
        }
    }
}
