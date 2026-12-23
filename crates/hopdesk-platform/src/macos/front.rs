//! The app in front, noted as it changes so that a key never waits for it.

use std::sync::Mutex;

use objc2_app_kit::NSWorkspace;

use crate::lock;

#[derive(Default)]
pub struct Front(Mutex<String>);

impl Front {
    /// On the main thread, which is what keeps the workspace's answer current.
    pub fn refresh(&self) {
        let app = NSWorkspace::sharedWorkspace().frontmostApplication();
        let id = app.and_then(|app| app.bundleIdentifier());
        *lock(&self.0) = id.map(|id| id.to_string().to_lowercase()).unwrap_or_default();
    }

    pub fn get(&self) -> String {
        lock(&self.0).clone()
    }
}
