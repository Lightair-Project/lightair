//! Workspace modes (docs/05-interface-shell.md, "Window anatomy"; SH-03): a mode is a named
//! arrangement of the panels. **Edit** is the layout the window opens with, **Live** puts Chat,
//! Activity and Outputs large beside the canvas with the mixer alone below, **Minimal** leaves
//! the canvas and its primary actions. A layout you arranged yourself is saved as a mode of its
//! own ("Save layout as a mode"). Switching only moves panels: it never touches the show.
//!
//! Modes are saved per display setup (the displays' number and sizes), since a laptop's
//! arrangement would be wrong on the studio's three screens, in `modes.json` beside the
//! preferences: they are about this computer, not the workspace. So is the arrangement last
//! used (where each panel is, and the floating windows' frames: shell/dock_windows.rs), saved
//! as it changes and put back at launch.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use gpui_kit::component::dock::DockAreaState;
use serde::{Deserialize, Serialize};

use super::*;

/// The modes that come with Lightair.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum Preset {
    Edit,
    Live,
    Minimal,
}

impl Preset {
    pub const ALL: [Preset; 3] = [Preset::Edit, Preset::Live, Preset::Minimal];

    pub fn name(self) -> &'static str {
        match self {
            Preset::Edit => "Edit",
            Preset::Live => "Live",
            Preset::Minimal => "Minimal",
        }
    }
}

/// A layout the person arranged and saved.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct SavedMode {
    pub name: String,
    pub layout: DockAreaState,
    /// Its floating windows.
    #[serde(default)]
    pub floating: Vec<super::dock_windows::FloatingLayout>,
}

/// What a display setup remembers.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(super) struct DisplayModes {
    /// The mode in use: a preset's name or a saved mode's.
    pub current: Option<String>,
    pub custom: Vec<SavedMode>,
    /// The panels as they were last arranged.
    #[serde(default)]
    pub last: Option<super::dock_windows::Arrangement>,
    /// The Editor's dock: its own layout in use and arrangement (a dock per place).
    #[serde(default)]
    pub editor: PlaceModes,
}

/// What a place's own dock remembers on a display setup.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(super) struct PlaceModes {
    pub current: Option<String>,
    #[serde(default)]
    pub last: Option<super::dock_windows::Arrangement>,
}

/// `modes.json`: each display setup's modes.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(super) struct ModesFile {
    pub displays: BTreeMap<String, DisplayModes>,
}

impl ModesFile {
    /// Keeps `arrangement` as the last one used for `place` on the displays `key` names.
    pub(super) fn keep_last(
        &mut self,
        key: String,
        place: super::dock_windows::DockPlace,
        arrangement: super::dock_windows::Arrangement,
    ) {
        let setup = self.displays.entry(key).or_default();
        match place {
            super::dock_windows::DockPlace::Live => setup.last = Some(arrangement),
            super::dock_windows::DockPlace::Editor => setup.editor.last = Some(arrangement),
        }
    }

    /// The arrangement last used for `place` on the displays `key` names.
    pub(super) fn last(&self, key: &str, place: super::dock_windows::DockPlace) -> Option<super::dock_windows::Arrangement> {
        let setup = self.displays.get(key)?;
        match place {
            super::dock_windows::DockPlace::Live => setup.last.clone(),
            super::dock_windows::DockPlace::Editor => setup.editor.last.clone(),
        }
    }
}

pub(super) fn path() -> PathBuf {
    crate::prefs::path().with_file_name("modes.json")
}

pub(super) fn load_from(file: &Path) -> ModesFile {
    std::fs::read_to_string(file).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

pub(super) fn save_to(file: &Path, modes: &ModesFile) -> std::io::Result<()> {
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = file.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(modes).map_err(std::io::Error::other)?)?;
    std::fs::rename(tmp, file)
}

/// A key for the displays the window sits among: how many and how big ("2:1512x982+2560x1440").
pub(super) fn display_key(sizes: &[(u32, u32)]) -> String {
    let mut parts: Vec<String> = sizes.iter().map(|(w, h)| format!("{w}x{h}")).collect();
    parts.sort();
    format!("{}:{}", sizes.len(), parts.join("+"))
}

/// A name for a new saved layout that no mode has yet ("Layout 2").
pub(super) fn next_name(taken: &[String]) -> String {
    (1..).map(|n| format!("Layout {n}")).find(|n| !taken.contains(n)).expect("endless")
}

impl StudioWindow {
    fn display_key_now(&self, cx: &App) -> String {
        let sizes: Vec<(u32, u32)> = cx
            .displays()
            .iter()
            .map(|d| {
                let b = d.bounds();
                (f32::from(b.size.width) as u32, f32::from(b.size.height) as u32)
            })
            .collect();
        display_key(&sizes)
    }

    /// The mode in use on these displays (Edit until one is chosen), for the place on screen.
    pub(super) fn current_mode(&self, cx: &App) -> String {
        let displays = load_from(&path()).displays;
        let setup = displays.get(&self.display_key_now(cx));
        let current = match self.dock_place() {
            super::dock_windows::DockPlace::Live => setup.and_then(|d| d.current.clone()),
            super::dock_windows::DockPlace::Editor => setup.and_then(|d| d.editor.current.clone()),
        };
        current.unwrap_or_else(|| Preset::Edit.name().to_string())
    }

    /// The saved layouts on these displays.
    pub(super) fn saved_modes(&self, cx: &App) -> Vec<String> {
        load_from(&path())
            .displays
            .get(&self.display_key_now(cx))
            .map(|d| d.custom.iter().map(|m| m.name.clone()).collect())
            .unwrap_or_default()
    }

    fn remember(&self, name: &str, cx: &App) {
        let key = self.display_key_now(cx);
        let mut file = load_from(&path());
        let setup = file.displays.entry(key).or_default();
        match self.dock_place() {
            super::dock_windows::DockPlace::Live => setup.current = Some(name.to_string()),
            super::dock_windows::DockPlace::Editor => setup.editor.current = Some(name.to_string()),
        }
        let _ = save_to(&path(), &file);
    }

    /// Switches to a mode by name: a preset, or a saved layout. The floating windows are the
    /// mode's (a preset has none).
    pub(super) fn switch_mode(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        // the Editor has its own layouts
        if self.dock_place() == super::dock_windows::DockPlace::Editor {
            // (⌥⌘1–3 and the presets' names pick the Editor's three in the same order)
            let name = match name {
                "Live" => "Audio",
                "Minimal" => "Canvas and timeline",
                n => n,
            };
            let Some(layout) = super::editor_dock::EditorLayout::by_name(name) else { return };
            self.apply_editor_layout(layout, window, cx);
            self.remember(name, cx);
            self.studio.update(cx, |s, _| s.issue = Some(format!("{name} layout").into()));
            self.refresh_window_menu(cx);
            cx.notify();
            return;
        }
        let (Some(dock), Some(panels)) = (self.dock.clone(), self.dock_panels.clone()) else { return };
        if let Some(preset) = Preset::ALL.into_iter().find(|p| p.name() == name) {
            self.apply_preset(preset, window, cx);
        } else {
            let key = self.display_key_now(cx);
            let Some(saved) = load_from(&path()).displays.get(&key).and_then(|d| d.custom.iter().find(|m| m.name == name).cloned())
            else {
                return;
            };
            let arrangement = super::dock_windows::Arrangement { main: saved.layout, floating: saved.floating };
            if !self.apply_arrangement(arrangement, window, cx) {
                dock.update(cx, |area, cx| super::docking::populate_dock(&panels, Preset::Edit, area, window, cx));
                self.studio.update(cx, |s, _| s.issue = Some(format!("Couldn't load the layout “{name}”.").into()));
                return;
            }
        }
        self.remember(name, cx);
        self.studio.update(cx, |s, _| s.issue = Some(format!("{name} layout").into()));
        cx.notify();
    }

    /// A preset's arrangement: the main window's dock only, every floating window closed.
    pub(super) fn apply_preset(&mut self, preset: Preset, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(dock), Some(panels)) = (self.dock.clone(), self.dock_panels.clone()) else { return };
        self.floating_stash = None;
        self.close_dock_windows(cx);
        dock.update(cx, |area, cx| super::docking::populate_dock(&panels, preset, area, window, cx));
    }

    /// Saves where every panel is now, for the next launch on these displays.
    pub(super) fn save_arrangement(&self, cx: &mut App) {
        let Some(arrangement) = self.arrangement(cx) else { return };
        let mut file = load_from(&path());
        file.keep_last(self.display_key_now(cx), self.dock_place(), arrangement);
        let _ = save_to(&path(), &file);
    }

    /// The arrangement last used on these displays, if one was saved, for the place on screen.
    pub(super) fn last_arrangement(&self, cx: &App) -> Option<super::dock_windows::Arrangement> {
        load_from(&path()).last(&self.display_key_now(cx), self.dock_place())
    }

    /// Saves the panels as they are now as a mode of their own.
    pub(super) fn save_layout_as_mode(&mut self, cx: &mut Context<Self>) {
        // (the Editor keeps its three layouts and the one last arranged)
        if self.dock_place() == super::dock_windows::DockPlace::Editor {
            return;
        }
        let Some(super::dock_windows::Arrangement { main: layout, floating }) = self.arrangement(cx) else { return };
        let key = self.display_key_now(cx);
        let mut file = load_from(&path());
        let entry = file.displays.entry(key).or_default();
        let taken: Vec<String> =
            Preset::ALL.iter().map(|p| p.name().to_string()).chain(entry.custom.iter().map(|m| m.name.clone())).collect();
        let name = next_name(&taken);
        entry.custom.push(SavedMode { name: name.clone(), layout, floating });
        entry.current = Some(name.clone());
        let _ = save_to(&path(), &file);
        self.studio.update(cx, |s, _| s.issue = Some(format!("Saved as the mode “{name}”").into()));
        cx.notify();
    }

    /// Forgets a saved layout (the presets stay).
    pub(super) fn delete_mode(&mut self, name: &str, cx: &mut Context<Self>) {
        let key = self.display_key_now(cx);
        let mut file = load_from(&path());
        if let Some(entry) = file.displays.get_mut(&key) {
            entry.custom.retain(|m| m.name != name);
            if entry.current.as_deref() == Some(name) {
                entry.current = None;
            }
        }
        let _ = save_to(&path(), &file);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::{ModesFile, display_key, load_from, next_name, save_to};

    #[test]
    fn displays_are_told_apart_by_their_number_and_sizes() {
        assert_eq!(display_key(&[(1512, 982)]), "1:1512x982");
        assert_eq!(display_key(&[(2560, 1440), (1512, 982)]), display_key(&[(1512, 982), (2560, 1440)]), "their order doesn't matter");
        assert_ne!(display_key(&[(1512, 982)]), display_key(&[(1512, 982), (2560, 1440)]));
    }

    #[test]
    fn a_new_layout_gets_a_name_no_mode_has() {
        assert_eq!(next_name(&[]), "Layout 1");
        assert_eq!(next_name(&["Layout 1".into(), "Edit".into()]), "Layout 2");
        assert_eq!(next_name(&["Layout 2".into()]), "Layout 1");
    }

    #[test]
    fn modes_are_kept_per_display_setup() {
        let dir = std::env::temp_dir().join(format!("lightair-modes-{}", std::process::id()));
        let file = dir.join("modes.json");
        assert!(load_from(&file).displays.is_empty(), "no file: no modes");
        let mut modes = ModesFile::default();
        modes.displays.entry("1:1512x982".into()).or_default().current = Some("Live".into());
        save_to(&file, &modes).unwrap();
        let back = load_from(&file);
        assert_eq!(back.displays["1:1512x982"].current.as_deref(), Some("Live"));
        assert!(!back.displays.contains_key("2:1512x982+2560x1440"), "another setup starts fresh");
        std::fs::write(&file, b"nonsense").unwrap();
        assert!(load_from(&file).displays.is_empty(), "a damaged file is no modes, not a crash");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A modes.json written before floating windows (saved layouts without them, no arrangement
    /// last used) still loads with its layouts; the arrangement saved after it keeps its
    /// floating windows' frames and displays, and the old layouts stay.
    #[test]
    fn layouts_saved_before_floating_windows_survive_and_floating_windows_are_kept() {
        use gpui_kit::component::dock::DockAreaState;

        use super::super::dock_windows::{Arrangement, FloatingLayout};

        let dir = std::env::temp_dir().join(format!("lightair-modes-floating-{}", std::process::id()));
        let file = dir.join("modes.json");
        std::fs::create_dir_all(&dir).unwrap();
        let layout = serde_json::to_value(DockAreaState::default()).unwrap();
        let before = serde_json::json!({
            "displays": {"1:1512x982": {"current": "Streaming", "custom": [{"name": "Streaming", "layout": layout}]}}
        });
        std::fs::write(&file, serde_json::to_vec(&before).unwrap()).unwrap();

        let mut modes = load_from(&file);
        let setup = modes.displays.get_mut("1:1512x982").expect("the old file's display setup");
        assert_eq!(setup.current.as_deref(), Some("Streaming"));
        assert_eq!(setup.custom.len(), 1, "the saved layout is still there");
        assert!(setup.custom[0].floating.is_empty() && setup.last.is_none());

        setup.last = Some(Arrangement {
            main: DockAreaState::default(),
            floating: vec![FloatingLayout {
                bounds: [1600.0, 80.0, 420.0, 640.0],
                display: Some(2),
                layout: DockAreaState::default(),
            }],
        });
        save_to(&file, &modes).unwrap();
        let back = load_from(&file);
        let setup = &back.displays["1:1512x982"];
        let floating = &setup.last.as_ref().expect("the arrangement last used").floating;
        assert_eq!(floating.len(), 1);
        assert_eq!((floating[0].bounds, floating[0].display), ([1600.0, 80.0, 420.0, 640.0], Some(2)));
        assert_eq!(setup.custom[0].name, "Streaming", "the old layout stays");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The arrangement last used is kept for each place (Live's and the Editor's docks) and each
    /// display setup apart, and comes back from the file as it was kept.
    #[test]
    fn the_last_arrangement_is_kept_per_place_and_per_display_setup() {
        use gpui_kit::component::dock::DockAreaState;

        use super::super::dock_windows::{Arrangement, DockPlace, FloatingLayout};

        // told apart by a floating window's place
        let arranged = |x: f32| Arrangement {
            main: DockAreaState::default(),
            floating: vec![FloatingLayout {
                bounds: [x, 0.0, 400.0, 300.0],
                display: None,
                layout: DockAreaState::default(),
            }],
        };
        let x_of = |a: Option<Arrangement>| a.map(|a| a.floating[0].bounds[0]);
        let (laptop, studio) = ("1:1512x982".to_string(), "2:1512x982+2560x1440".to_string());
        let mut modes = ModesFile::default();
        modes.keep_last(laptop.clone(), DockPlace::Live, arranged(1.0));
        modes.keep_last(laptop.clone(), DockPlace::Editor, arranged(2.0));
        modes.keep_last(studio.clone(), DockPlace::Editor, arranged(3.0));
        modes.keep_last(laptop.clone(), DockPlace::Editor, arranged(4.0));

        let dir = std::env::temp_dir().join(format!("lightair-modes-places-{}", std::process::id()));
        let file = dir.join("modes.json");
        save_to(&file, &modes).unwrap();
        let back = load_from(&file);
        let _ = std::fs::remove_dir_all(dir);

        assert_eq!(x_of(back.last(&laptop, DockPlace::Live)), Some(1.0), "Live's, untouched by the Editor's");
        assert_eq!(x_of(back.last(&laptop, DockPlace::Editor)), Some(4.0), "the Editor's latest on the laptop");
        assert_eq!(x_of(back.last(&studio, DockPlace::Editor)), Some(3.0), "the studio's own");
        assert_eq!(x_of(back.last(&studio, DockPlace::Live)), None, "nothing kept for Live there yet");
    }
}
