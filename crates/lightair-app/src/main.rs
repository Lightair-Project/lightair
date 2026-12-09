//! Lightair's entry point: the application is the `lightair_app` library (`lib.rs`).

// Windows: a window app, no console (development builds keep theirs, for the log)
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

fn main() {
    lightair_app::run();
}
