//! The devices Lightair's portable source kinds (`lightair_model::kinds`) choose from.

/// The cameras and capture cards: (name, the `device` setting: AVFoundation's unique id on
/// macOS, Media Foundation's symbolic link on Windows).
pub fn cameras() -> Vec<(String, String)> {
    #[cfg(any(target_os = "macos", windows))]
    {
        lightair_capture::camera::cameras().into_iter().map(|c| (c.name, c.id)).collect()
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    Vec::new()
}
