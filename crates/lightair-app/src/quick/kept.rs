//! What Quick Record remembers: the last setup, where things were put, and what has been said or
//! asked once. A file of its own beside the preferences (`quick-record.json`): the window writes
//! the preferences whole from its own copy.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// What's recorded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    #[default]
    Display,
    Window,
    Area,
}

/// A window, as it's found again: its app, and its title when the app has several.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WindowKept {
    pub app: String,
    pub title: String,
}

/// An area of a display, in the display's own pixels.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AreaKept {
    pub display: String,
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// A camera or microphone. The name is kept so the list can say what's missing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Device {
    pub id: String,
    pub name: String,
}

/// A corner of what's recorded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Corner {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

/// Where the camera's bubble is on what's recorded.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BubbleKept {
    /// The corner it's in…
    pub corner: Option<Corner>,
    /// …or its middle, shares of the width and height.
    pub middle: (f64, f64),
    /// Its side, a share of the shorter side.
    pub size: f64,
    pub round: bool,
    /// The corners of one that isn't round, a share of its side.
    pub corners: f64,
}

impl Default for BubbleKept {
    fn default() -> Self {
        Self { corner: Some(Corner::BottomRight), middle: (0.88, 0.82), size: 0.28, round: true, corners: 0.18 }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Kept {
    pub kind: Kind,
    /// The display chosen, by its id.
    pub display: Option<String>,
    pub window: Option<WindowKept>,
    pub area: Option<AreaKept>,
    pub camera: Option<Device>,
    pub mic: Option<Device>,
    /// The computer's sound.
    pub sound: bool,
    pub bubble: BubbleKept,
    /// Every part is kept too, for the Editor.
    pub raw: bool,
    /// Where the small time was put: its display, and its corner's place on it (shares).
    pub pill: Option<(String, f64, f64)>,
    /// "Zoom in where you click?" has been asked.
    pub zooms_asked: bool,
    /// It's been said that Lightair stays when its window closes.
    pub stays_said: bool,
    /// The bar was left for System Settings: for which permission, and when (Unix seconds). It comes
    /// back by itself once that's given, after macOS restarted Lightair for it too.
    pub come_back: Option<(String, i64)>,
    /// The last recording's folder, and its video once it's made.
    pub last: Option<PathBuf>,
    pub last_video: Option<PathBuf>,
    /// The recordings whose video isn't made yet, or whose parts are still to go (their folders).
    pub pending: Vec<PathBuf>,
    /// Lightair hid the desktop's icons (they're shown again as it quits).
    pub icons_hidden: bool,
}

impl Default for Kept {
    fn default() -> Self {
        Self {
            kind: Kind::Display,
            display: None,
            window: None,
            area: None,
            camera: None,
            mic: None,
            sound: false,
            bubble: BubbleKept::default(),
            raw: true,
            pill: None,
            zooms_asked: false,
            stays_said: false,
            come_back: None,
            last: None,
            last_video: None,
            pending: Vec::new(),
            icons_hidden: false,
        }
    }
}

fn path() -> PathBuf {
    lightair_platform::paths::data_dir().join("quick-record.json")
}

impl Kept {
    pub fn load() -> Kept {
        std::fs::read(path()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    pub fn save(&self) {
        let write = || -> std::io::Result<()> {
            let path = path();
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            let part = path.with_extension("part");
            std::fs::write(&part, serde_json::to_vec_pretty(self)?)?;
            std::fs::rename(part, path)
        };
        if let Err(e) = write() {
            tracing::warn!(%e, "quick record: its setup couldn't be kept");
        }
    }
}
