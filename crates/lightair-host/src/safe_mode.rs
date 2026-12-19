//! Safe mode (lightair-docs lightair/docs/plans/safe-mode.md): Lightair runs without plugins, so a
//! plugin that crashes can't stop it from opening. While it's on, VST3 and Audio Unit effects
//! aren't loaded (their slots pass audio through and keep their place, `plugins`), browser sources
//! don't open Chromium (`web`), and add-on packages that run code don't start (the app's
//! `helpers_host` and `scripts_host`). Nothing in the workspace changes; it lasts until Lightair
//! quits. The app decides it as it starts (`lightair-app/src/safe_mode.rs`).

use std::sync::atomic::{AtomicBool, Ordering};

static ON: AtomicBool = AtomicBool::new(false);

/// Turns safe mode on for this run (before the workspace opens).
pub fn turn_on() {
    ON.store(true, Ordering::Relaxed);
}

/// Whether plugins are off.
pub fn on() -> bool {
    ON.load(Ordering::Relaxed)
}
