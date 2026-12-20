//! Lightair's entry point: the application is the `lightair_app` library (`lib.rs`).

// Windows: a window app, no console (development builds keep theirs, for the log)
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

fn main() {
    #[cfg(windows)]
    per_monitor_dpi();
    lightair_app::run();
}

/// Windows: Per-Monitor V2 DPI awareness, set before any window exists. The embedded manifest is
/// meant to ask for it too, but a manifest GPUI's own library carries doesn't always reach the
/// program; asking in code makes windows rescale (and the OS leave them unscaled) when moved
/// between monitors of different scales. With the manifest already in force the call is
/// refused, harmlessly.
#[cfg(windows)]
fn per_monitor_dpi() {
    use windows_sys::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};
    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
}
