//! Settings (⌘,; docs/14-data-persistence-settings.md, "Settings"): a window with a page per
//! area. Recording, streaming, clips and canvases travel with the workspace; General is this
//! Mac's. Each destination has its own settings too, in Outputs (click it).

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::component::{Disableable, Sizable};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use lightair_model::{ClipSettings, Command, Canvas, Reconnect, RecordingSettings, VideoEncoder};

use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::slider::{Slider, SliderEvent, SliderState};

use super::StudioWindow;
use crate::ui::{self, tok};
use crate::ui::ScrollY;

pub(super) mod search;
mod guests_page;

/// The canvas frame rates offered, as numerator and denominator: the broadcast ones are n/1001.
const CANVAS_RATES: [(u32, u32); 10] = [
    (24000, 1001),
    (24, 1),
    (25, 1),
    (30000, 1001),
    (30, 1),
    (48, 1),
    (50, 1),
    (60000, 1001),
    (60, 1),
    (120, 1),
];

/// "29.97", "60": a canvas's frame rate as people name it.
pub(crate) fn canvas_fps_label(num: u32, den: u32) -> String {
    let fps = num as f64 / den.max(1) as f64;
    match (num, den) {
        (24000, 1001) => "23.976".into(),
        (30000, 1001) => "29.97".into(),
        (60000, 1001) => "59.94".into(),
        _ if (fps - fps.round()).abs() < 0.0005 => format!("{}", fps.round() as u32),
        _ => format!("{fps:.3}").trim_end_matches('0').trim_end_matches('.').to_string(),
    }
}

/// A canvas being edited: its name and size fields, and the frame rate picked.
pub(crate) struct CanvasEdit {
    id: lightair_model::Id,
    name: Entity<InputState>,
    width: Entity<InputState>,
    height: Entity<InputState>,
    /// The frame rate picked, as numerator and denominator (29.97 is 30000/1001).
    fps: (u32, u32),
    /// The colour space, range and matrix picked.
    colour: lightair_model::CanvasColour,
    /// HDR's SDR white and peak sliders (nits), and what follows them.
    nits: (Entity<SliderState>, Entity<SliderState>),
    _nits_events: Vec<Subscription>,
    error: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Page {
    General,
    Audio,
    Camera,
    Recording,
    Streaming,
    Clips,
    Canvases,
    Shortcuts,
    Midi,
    Remote,
    Guests,
    Connections,
    Permissions,
    CoHost,
    Voices,
    Editor,
    About,
}

const PAGES: &[(Page, &str, &str)] = &[
    (Page::General, "General", "settings"),
    (Page::Audio, "Audio", "audio-lines"),
    (Page::Recording, "Recording", "circle-dot"),
    (Page::Streaming, "Streaming", "radio"),
    (Page::Clips, "Clips", "scissors"),
    (Page::Canvases, "Canvases", "proportions"),
    (Page::Editor, "Editor", "clapperboard"),
    (Page::Camera, "Camera", "camera"),
    (Page::Shortcuts, "Shortcuts", "keyboard"),
    (Page::Midi, "MIDI", "piano"),
    (Page::Remote, "Remote control", "radio-tower"),
    (Page::Guests, "Guests", "users"),
    (Page::Connections, "Connections", "plug"),
    (Page::Permissions, "Permissions", "shield-check"),
    (Page::Voices, "Voices", "megaphone"),
    (Page::CoHost, "AI co-host", "bot"),
    (Page::About, "About", "info"),
];

/// The page whose name (lower case) is `name`.
pub(super) fn page_named(name: &str) -> Option<Page> {
    PAGES.iter().find(|(_, l, _)| l.to_ascii_lowercase() == name).map(|(p, ..)| *p)
}

// What the pages show that's slow to find out (the disk, the network, the system): kept, and asked
// again on a thread of their own (`crate::slow`), never while drawing.

/// The paired Hue bridge (hue.json): forgotten when one is paired or forgotten.
pub(super) static HUE_BRIDGE: crate::slow::Slow<Option<(String, String)>> =
    crate::slow::Slow::new(std::time::Duration::from_secs(30), |_| lightair_live::integrations::hue_bridge());
/// Lightair's camera in other apps: what sets it up or takes it away (a device search).
static VCAM_SETUP: crate::slow::Slow<Vec<lightair_host::vcam::Setup>> =
    crate::slow::Slow::new(std::time::Duration::from_secs(2), |_| lightair_host::vcam::setup());
/// Windows: Lightair's camera is registered (a registry read).
static VCAM_INSTALLED: crate::slow::Slow<bool> =
    crate::slow::Slow::new(std::time::Duration::from_secs(2), |_| cfg!(windows) && lightair_host::vcam::installed());
/// Where players open the program over RTSP (finds this computer's address).
static RTSP_ADDRESS: crate::slow::Slow<Option<String>> =
    crate::slow::Slow::new(std::time::Duration::from_secs(5), |_| lightair_host::rtsp::address());
/// Elgato's Stream Deck app is installed, and the plugin packed into Lightair (if any).
static STREAM_DECK: crate::slow::Slow<(bool, Option<std::path::PathBuf>)> = crate::slow::Slow::new(std::time::Duration::from_secs(10), |_| {
    // Elgato's app, and the plugin packed into Lightair (macOS: in its Resources; Windows:
    // beside lightair.exe)
    let app = if cfg!(windows) {
        std::env::var_os("ProgramFiles").is_some_and(|p| std::path::Path::new(&p).join(r"Elgato\StreamDeck\StreamDeck.exe").exists())
    } else {
        std::path::Path::new("/Applications/Elgato Stream Deck.app").exists()
    };
    let plugin = std::env::current_exe()
        .ok()
        .and_then(|e| {
            if cfg!(windows) {
                Some(e.parent()?.join("Lightair.streamDeckPlugin"))
            } else {
                Some(e.parent()?.parent()?.join("Resources/Lightair.streamDeckPlugin"))
            }
        })
        .filter(|p| p.exists());
    (app, plugin)
});

/// The apps open now (their ids and names), looked at again at most every 5 seconds: asking the
/// system takes milliseconds, and the AI co-host page is drawn on every hover.
#[cfg(target_os = "macos")]
fn running_apps() -> Vec<(String, String)> {
    /// When the running apps were last listed, and the list.
    type Listed = Option<(std::time::Instant, Vec<(String, String)>)>;
    thread_local! {
        static APPS: std::cell::RefCell<Listed> = const { std::cell::RefCell::new(None) };
    }
    APPS.with_borrow_mut(|a| {
        if a.as_ref().is_none_or(|(t, _)| t.elapsed() >= std::time::Duration::from_secs(5)) {
            *a = Some((std::time::Instant::now(), crate::piair::input_mac::running_apps()));
        }
        a.as_ref().map(|(_, v)| v.clone()).unwrap_or_default()
    })
}

/// This program's path, as agents launch it.
fn this_exe() -> String {
    static EXE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    EXE.get_or_init(|| std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|_| "lightair".into())).clone()
}

/// Every keyboard shortcut, as the Shortcuts page lists them.
const SHORTCUTS: &[(&str, &[(&str, &str)])] = &[
    (
        "Objects",
        &[
            ("Cut, copy, paste", "⌘X  ⌘C  ⌘V"),
            ("Duplicate", "⌘D"),
            ("Delete", "⌫"),
            ("Rename", "↩"),
            ("Select all", "⌘A"),
            ("Deselect", "Esc"),
            ("Group / ungroup", "⌘G  ⇧⌘G"),
            ("Create empty / inside", "⇧⌘N  ⌥⇧N"),
            ("Bring forward / send backward", "⌘]  ⌘["),
            ("To front / to back", "⇧⌘]  ⇧⌘["),
            ("Show or hide / lock", "⇧⌘H  ⇧⌘L"),
            ("Nudge", "Arrow keys"),
            ("Rotate gizmo", "⇧⌘E"),
        ],
    ),
    (
        "Canvas",
        &[
            ("Zoom in / out", "⌘=  ⌘−"),
            ("Fit / actual size", "⌘0  ⌥⌘0"),
            ("Pan", "Scroll, Space-drag"),
            ("Crop", "⌥-drag a corner, drag an edge"),
        ],
    ),
    (
        "Show",
        &[
            ("Scene 1–9", "⌘1 … ⌘9"),
            ("Take (with Cue scenes)", "⌘↩"),
            ("Add marker", "⌘M"),
            ("Mute microphones", "⇧⌘M"),
            ("Undo / redo", "⌘Z  ⇧⌘Z"),
            ("Command palette", "⌘K"),
            ("Settings", "⌘,"),
        ],
    ),
];

impl StudioWindow {
    pub(super) fn toggle_settings(&mut self, cx: &mut Context<Self>) {
        self.settings_open = !self.settings_open;
        self.settings_arrive = self.settings_open;
        self.settings_results = false;
        NAV_PILL.with(|p| p.set(None));
        FOUND.with(|f| f.borrow_mut().take());
        cx.notify();
    }

    /// Opens Settings at a page.
    pub(super) fn open_settings(&mut self, page: Page, cx: &mut Context<Self>) {
        self.settings_arrive = !self.settings_open || !self.settings_search.read(cx).value().trim().is_empty();
        self.settings_open = true;
        self.settings_page = page;
        self.settings_results = false;
        NAV_PILL.with(|p| p.set(None));
        FOUND.with(|f| f.borrow_mut().take());
        cx.notify();
    }

    /// Settings has just opened (or opened at a page): an empty search, with the keyboard
    /// (unless a shortcut is being set). Run from the window's render, which has the window.
    pub(super) fn settings_arrived(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !std::mem::take(&mut self.settings_arrive) || !self.settings_open {
            return;
        }
        if !self.settings_search.read(cx).value().is_empty() {
            self.settings_search.update(cx, |s, cx| s.set_value("", window, cx));
        }
        if self.shortcut_capture.is_none() && self.editor_key_capture.is_none() {
            self.settings_search.update(cx, |s, cx| s.focus(window, cx));
        }
    }

    /// What's typed in Settings' search, as matched (empty: no search).
    pub(super) fn settings_query(&self, cx: &App) -> String {
        search::normal(&self.settings_search.read(cx).value())
    }

    /// The search changed: its results show (a page's inputs made first, as opening it would).
    pub(super) fn settings_search_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let searching = !self.settings_query(cx).is_empty();
        let started = searching && !self.settings_results;
        self.settings_results = searching;
        FOUND.with(|f| f.borrow_mut().take());
        if started {
            for p in [Page::Streaming, Page::CoHost, Page::Audio, Page::Remote] {
                self.prepare_settings_page(p, window, cx);
            }
        }
        cx.notify();
    }

    /// Enter in the search: the first page with a match opens.
    pub(super) fn settings_search_enter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let query = self.settings_query(cx);
        if query.is_empty() {
            return;
        }
        let me = cx.entity().downgrade();
        let first = PAGES.iter().map(|(p, ..)| *p).find(|p| {
            let p = *p;
            search::run(search::Mode::Collect, &query, p, Default::default(), me.clone(), || self.page_content(p, cx)).1.rows > 0
        });
        if let Some(p) = first {
            self.go_to_settings_page(p, window, cx);
        }
    }

    /// Settings shows `page` (from the nav or a result), its inputs made.
    pub(super) fn go_to_settings_page(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        self.settings_page = page;
        self.settings_results = false;
        self.shortcut_capture = None;
        self.settings_scroll.set_offset(point(px(0.), px(0.)));
        if !self.settings_query(cx).is_empty() {
            search::scroll_to_first(self.settings_scroll.clone());
        }
        self.prepare_settings_page(page, window, cx);
        cx.notify();
    }

    /// What a page needs before it's drawn: the custom DNS field, the co-host's site field, the
    /// headphone devices.
    fn prepare_settings_page(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        if page == Page::Streaming
            && self.dns_custom.is_none()
            && let lightair_model::Dns::Custom(_) = &self.prefs.dns
        {
            self.set_dns(self.prefs.dns.clone(), window, cx);
        }
        if page == Page::Remote {
            self.prepare_control(window, cx);
        }
        if page == Page::CoHost && self.streamer_site.is_none() {
            self.streamer_site = Some(cx.new(|cx| InputState::new(window, cx).placeholder("example.com")));
        }
        if page == Page::Audio {
            self.headphones_devices = self.studio.read(cx).engine().call(|_| lightair_host::monitoring::devices());
        }
    }

    /// A page's rows, as its builder makes them.
    fn page_content(&self, page: Page, cx: &mut Context<Self>) -> Div {
        match page {
            Page::General => self.general_page(cx),
            Page::Audio => self.audio_page(cx),
            Page::Camera => self.camera_page(cx),
            Page::Recording => self.recording_page(cx),
            Page::Streaming => self.streaming_page(cx),
            Page::Clips => self.clips_page(cx),
            Page::Canvases => self.canvases_page(cx),
            Page::Editor => self.editor_page(cx),
            Page::Shortcuts => self.shortcuts_page(cx),
            Page::Midi => self.midi_page(cx),
            Page::Remote => self.remote_page(cx),
            Page::Guests => self.guests_page(cx),
            Page::Connections => self.connections_page(cx),
            Page::Permissions => self.permissions_page(cx),
            Page::CoHost => self.cohost_page(cx),
            Page::Voices => self.voices_page(cx),
            Page::About => self.about_page(cx),
        }
    }

    fn set_recording(&mut self, f: impl FnOnce(&mut RecordingSettings), cx: &mut Context<Self>) {
        let mut settings = self.studio.read(cx).workspace().outputs.recording.clone();
        f(&mut settings);
        self.exec(Command::SetRecordingSettings { settings }, cx);
    }

    fn set_clips(&mut self, f: impl FnOnce(&mut ClipSettings), cx: &mut Context<Self>) {
        let mut settings = self.studio.read(cx).workspace().outputs.clips.clone();
        f(&mut settings);
        self.exec(Command::SetClipSettings { settings }, cx);
    }

    fn choose_recording_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths =
            cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: None });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else { return };
            let Some(dir) = paths.into_iter().next() else { return };
            let _ = this.update(cx, |this, cx| this.set_recording(|r| r.folder = Some(dir), cx));
        })
        .detach();
    }

    pub(super) fn edit_canvas(&mut self, id: lightair_model::Id, window: &mut Window, cx: &mut Context<Self>) {
        let Some(f) = self.studio.read(cx).workspace().canvas(id).cloned() else { return };
        let field = |value: String, window: &mut Window, cx: &mut Context<Self>| {
            let e = cx.new(|cx| InputState::new(window, cx));
            e.update(cx, |i, cx| i.set_value(value, window, cx));
            e
        };
        let name = field(f.name.clone(), window, cx);
        let width = field(f.width.to_string(), window, cx);
        let height = field(f.height.to_string(), window, cx);
        let fps = (f.fps_num, f.fps_den.max(1));
        let colour = self.studio.read(cx).workspace().canvas_colour(id);
        // HDR's SDR white and peak, in nits
        let (w0, w1) = lightair_model::CanvasColour::SDR_WHITE_RANGE;
        let (p0, p1) = lightair_model::CanvasColour::PEAK_RANGE;
        let white = cx.new(|_| {
            SliderState::new().min(w0 as f32).max(w1 as f32).step(1.).default_value(colour.sdr_white_nits as f32)
        });
        let peak = cx.new(|_| {
            SliderState::new().min(p0 as f32).max(p1 as f32).step(50.).default_value(colour.peak_nits as f32)
        });
        let follow = |peak: bool| {
            move |this: &mut Self, _: Entity<SliderState>, ev: &SliderEvent, cx: &mut Context<Self>| {
                let v = match ev {
                    SliderEvent::Change(v) | SliderEvent::Release(v) => v.end(),
                };
                if let Some(e) = &mut this.canvas_edit {
                    let n = v.round().max(0.) as u16;
                    if peak { e.colour.peak_nits = n } else { e.colour.sdr_white_nits = n }
                }
                cx.notify();
            }
        };
        let events = vec![cx.subscribe(&white, follow(false)), cx.subscribe(&peak, follow(true))];
        self.canvas_edit = Some(CanvasEdit {
            id,
            name,
            width,
            height,
            fps,
            colour,
            nits: (white, peak),
            _nits_events: events,
            error: None,
        });
        cx.notify();
    }

    /// Applies the canvas edit: the new size, with every top-level object reframed into it.
    fn apply_canvas_edit(&mut self, cx: &mut Context<Self>) {
        let Some(edit) = &mut self.canvas_edit else { return };
        let workspace = self.studio.read(cx).workspace().clone();
        let Some(old) = workspace.canvas(edit.id).cloned() else { return };
        let num = |e: &Entity<InputState>, cx: &App| e.read(cx).value().trim().parse::<u32>().ok();
        let (Some(w), Some(h)) = (num(&edit.width, cx), num(&edit.height, cx)) else {
            edit.error = Some("Width and height are whole numbers of pixels.".into());
            cx.notify();
            return;
        };
        if !(16..=7680).contains(&w) || !(16..=7680).contains(&h) {
            edit.error = Some("A canvas is 16 to 7680 pixels each way.".into());
            cx.notify();
            return;
        }
        let name = edit.name.read(cx).value().trim().to_string();
        let new = Canvas {
            name: if name.is_empty() { old.name.clone() } else { name },
            width: w & !1,
            height: h & !1,
            fps_num: edit.fps.0,
            fps_den: edit.fps.1,
            ..old.clone()
        };
        let mut commands = crate::setup::canvas_commands(&workspace, &old, &new);
        if edit.colour != workspace.canvas_colour(old.id) {
            commands.push(Command::SetCanvasColour { canvas: old.id, colour: edit.colour });
        }
        self.canvas_edit = None;
        self.exec(Command::Batch { label: format!("Change {}", new.name.to_lowercase()), commands }, cx);
    }

    /// The keys pressed for the global shortcut being set.
    pub(super) fn capture_shortcut(&mut self, k: &Keystroke, cx: &mut Context<Self>) {
        let Some(action) = self.shortcut_capture else { return };
        if k.key == "escape" {
            self.shortcut_capture = None;
            cx.notify();
            return;
        }
        // Wait for a key, not just modifiers.
        let Some(keys) = keystroke_keys(k) else { return };
        if crate::shortcuts::parse(&keys).is_none() {
            self.shortcut_note = Some(if cfg!(windows) { "Use Ctrl or Alt with a letter or number, or an F key.".into() } else { "Use ⌘, ⌃ or ⌥ with a letter or number, or an F key.".into() });
            cx.notify();
            return;
        }
        self.shortcut_capture = None;
        let mut list = self.prefs.global_shortcuts.clone();
        list.retain(|h| h.action != action && h.keys != keys);
        list.push(crate::prefs::GlobalShortcut { action, keys: keys.clone() });
        let refused = crate::shortcuts::register_all(&list.iter().map(|h| (h.action, h.keys.clone())).collect::<Vec<_>>());
        if refused.contains(&action) {
            list.retain(|h| h.action != action);
            crate::shortcuts::register_all(&list.iter().map(|h| (h.action, h.keys.clone())).collect::<Vec<_>>());
            self.shortcut_note = Some(format!("{} is taken by {} or another app.", crate::shortcuts::display(&keys), ui::OS));
        } else {
            self.shortcut_note = None;
        }
        self.set_pref(|p| p.global_shortcuts = list, cx);
    }

    /// A key pressed while an Editor command's keys are being chosen.
    pub(super) fn capture_editor_key(&mut self, k: &Keystroke, cx: &mut Context<Self>) {
        let Some(cmd) = self.editor_key_capture else { return };
        if k.key == "escape" && !k.modifiers.modified() {
            self.editor_key_capture = None;
            cx.notify();
            return;
        }
        let Some(keys) = keystroke_keys(k) else { return };
        self.editor_key_capture = None;
        self.set_editor_key(cmd, Some(keys), cx);
    }

    /// An Editor command's keys (`None`: its own again). Keys another command had leave it.
    fn set_editor_key(&mut self, cmd: crate::editor::commands::Cmd, keys: Option<String>, cx: &mut Context<Self>) {
        use crate::editor::commands::{display, reassign};
        // assigned or restored: another command with those keys gives them up
        let (list, gave) = reassign(&self.prefs.editor_keys, cmd, keys);
        self.shortcut_note =
            gave.map(|(other, keys)| format!("{} was {}’s: it has none now.", display(&keys), other.name()));
        crate::editor::commands::set_chosen(list.clone());
        self.set_pref(|p| p.editor_keys = list, cx);
    }

    pub(super) fn clear_shortcut(&mut self, action: crate::shortcuts::GlobalAction, cx: &mut Context<Self>) {
        let mut list = self.prefs.global_shortcuts.clone();
        list.retain(|h| h.action != action);
        crate::shortcuts::register_all(&list.iter().map(|h| (h.action, h.keys.clone())).collect::<Vec<_>>());
        self.set_pref(|p| p.global_shortcuts = list, cx);
    }

    /// The audio engine's buffer (frames), now and from now on.
    fn set_audio_block(&mut self, frames: usize, cx: &mut Context<Self>) {
        let workspace = self.studio.read(cx).workspace().clone();
        let done = self.studio.read(cx).engine().call(move |s| s.reconciler.set_audio_block(frames, &workspace));
        if done {
            self.set_pref(|p| p.audio_block = frames, cx);
        } else {
            self.studio.update(cx, |s, _| s.issue = Some("Change the buffer after the recording ends.".into()));
        }
    }

    /// The buffer audio interfaces open with, now (they're opened again) and from now on.
    fn set_input_buffer(&mut self, frames: u32, cx: &mut Context<Self>) {
        let workspace = self.studio.read(cx).workspace().clone();
        self.studio.read(cx).engine().call(move |s| {
            lightair_host::devices::set_input_buffer(frames);
            s.reconciler.refresh_audio(&workspace);
        });
        self.set_pref(|p| p.input_buffer = frames, cx);
    }

    /// Sets the mixer up as a template (one undo step), with the settings it wants.
    pub(super) fn use_audio_template(&mut self, t: lightair_model::templates::Template, cx: &mut Context<Self>) {
        let workspace = self.studio.read(cx).workspace().clone();
        self.exec(crate::mixer::template_command(&workspace, t), cx);
        if let Some(frames) = t.block() {
            self.set_audio_block(frames, cx);
        }
        if t == lightair_model::templates::Template::Podcast {
            crate::prefs::LOUDNESS_TARGET.store(-16, std::sync::atomic::Ordering::Relaxed);
            self.set_pref(|p| p.loudness_target = -16, cx);
        }
        cx.notify();
    }

    /// Tells the audio engine where and what to monitor, from the preferences.
    fn apply_headphones(&self, cx: &mut Context<Self>) {
        let p = &self.prefs;
        // the device by its id
        let device = p.low_latency_headphones.then(|| p.headphones_device.clone().map_or(String::new(), |(_, id)| id));
        let program = p.headphones_hear_program;
        self.studio.read(cx).engine().call(move |s| s.reconciler.set_headphones(device, program));
    }

    /// The most frames a second the canvases' previews show, now and from now on.
    pub(super) fn set_preview_fps(&mut self, fps: Option<u32>, cx: &mut Context<Self>) {
        for preview in self.previews.values() {
            preview.set_rate(fps);
        }
        self.set_pref(|p| p.preview_fps = fps, cx);
    }

    /// Windows: the graphics card's encoder driven through Media Foundation, or through its
    /// maker's own interface, for encoders started from now on; kept.
    pub(super) fn set_media_foundation_encoders(&mut self, on: bool, cx: &mut Context<Self>) {
        lightair_host::engine::set_media_foundation_encoders(on);
        self.set_pref(|p| p.media_foundation_encoders = on, cx);
    }

    /// Dark, light or the system's, now and from now on.
    fn set_appearance(&mut self, appearance: crate::prefs::Appearance, cx: &mut Context<Self>) {
        crate::ui::set_appearance(appearance, cx);
        self.set_pref(|p| p.appearance = appearance, cx);
    }

    pub(super) fn set_pref(&mut self, f: impl FnOnce(&mut crate::prefs::Preferences), cx: &mut Context<Self>) {
        f(&mut self.prefs);
        if let Err(e) = crate::prefs::save_to(&crate::prefs::path(), &self.prefs) {
            self.studio.update(cx, |s, _| s.issue = Some(format!("Couldn't save preferences: {e}").into()));
        }
        cx.notify();
    }

    pub(super) fn settings_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.settings_open {
            return None;
        }
        let page = self.settings_page;
        let query = self.settings_query(cx);
        let searching = !query.is_empty();
        let in_results = searching && self.settings_results;
        let me = cx.entity().downgrade();
        // what each page holds that matches: found by building every page with the search set,
        // once per query (not on every draw: a caret blink or a hover draws again)
        let found: Vec<(Page, search::Found)> = if searching {
            // (kept a second at most: a setting changed, a sign-in or a device can change what matches)
            let kept = FOUND.with(|f| {
                f.borrow().as_ref().filter(|(q, at, _)| *q == query && at.elapsed() < std::time::Duration::from_secs(1)).map(|(_, _, v)| v.clone())
            });
            kept.unwrap_or_else(|| {
                let v: Vec<(Page, search::Found)> = PAGES
                    .iter()
                    .map(|(p, ..)| {
                        let p = *p;
                        (p, search::run(search::Mode::Collect, &query, p, Default::default(), me.clone(), || self.page_content(p, cx)).1)
                    })
                    .collect();
                FOUND.with(|f| *f.borrow_mut() = Some((query.clone(), std::time::Instant::now(), v.clone())));
                v
            })
        } else {
            Vec::new()
        };
        let count = |p: Page| found.iter().find(|(q, _)| *q == p).map_or(0, |(_, f)| f.rows);
        let total: usize = found.iter().map(|(_, f)| f.rows).sum();

        // the nav: Results above the pages while searching; the chosen row's background slides
        // to it (rows 28 px tall, 2 apart, under 6 px of padding; Results takes 34 above them)
        let now = std::time::Instant::now();
        let index = PAGES.iter().position(|(p, ..)| *p == page).unwrap_or(0) as f32;
        let chosen_y = if in_results { 6.0 } else { 6.0 + if searching { 34.0 } else { 0.0 } + 30.0 * index };
        let (pill_y, pill_moving) = {
            let mut e = NAV_PILL.with(|p| p.get()).unwrap_or(ui::motion::Eased::new(chosen_y));
            let y = e.toward(chosen_y, now);
            NAV_PILL.with(|p| p.set(Some(e)));
            (y, e.moving(now))
        };
        let nav_row = |id: ElementId, icon: &'static str, label: &str, count: usize, on: bool, dim: bool| {
            let (dimmed, moving) = chip_lit(&ElementId::from((id.clone(), "dim")), dim);
            let colour = if on { tok::text() } else { ui::motion::mix_color(tok::text_secondary(), tok::text_tertiary(), dimmed) };
            div()
                .id(id)
                .flex()
                .items_center()
                .gap_2()
                .h(px(28.))
                .px_2()
                .rounded(px(6.))
                .cursor_pointer()
                .text_size(px(13.))
                .text_color(colour)
                .when(!on, |d| d.hover(|d| d.bg(tok::bg_raised())))
                .child(ui::icon(icon).size(px(14.)))
                .child(div().flex_1().min_w_0().truncate().child(label.to_string()))
                .when(count > 0, |d| {
                    d.child(div().flex_none().text_size(px(11.)).text_color(tok::text_secondary()).child(count.to_string()))
                })
                .child(ui::motion::ticking(moving))
        };
        let results_row = nav_row("settings-results".into(), "search", "Results", total, in_results, false)
            .on_click(cx.listener(|this, _, _, cx| {
                this.settings_results = true;
                cx.notify();
            }));
        let mut list = div().flex().flex_col().gap_0p5();
        for (i, (p, label, icon)) in PAGES.iter().enumerate() {
            let p = *p;
            let n = count(p);
            list = list.child(
                nav_row(("settings-page", i).into(), icon, label, n, !in_results && p == page, searching && n == 0)
                    .on_click(cx.listener(move |this, _, window, cx| this.go_to_settings_page(p, window, cx))),
            );
        }
        let nav = div()
            .relative()
            .flex()
            .flex_col()
            .w(px(176.))
            .flex_none()
            .px_2()
            .py(px(6.))
            .border_r_1()
            .border_color(tok::border())
            .child(
                div()
                    .absolute()
                    .left(px(8.))
                    .right(px(8.))
                    .top(px(pill_y))
                    .h(px(28.))
                    .rounded(px(6.))
                    .bg(tok::bg_selected()),
            )
            .child(div().absolute().child(ui::motion::ticking(pill_moving)))
            .child(ui::motion::reveal("settings-results-row", 0., searching, move || div().pb(px(6.)).child(results_row)))
            .child(list);

        let content = if in_results {
            if total == 0 {
                let typed = self.settings_search.read(cx).value().trim().to_string();
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_2()
                    .pt(px(150.))
                    .child(ui::icon("search").size(px(22.)).text_color(tok::text_tertiary()))
                    .child(div().text_size(px(13.)).text_color(tok::text_secondary()).child(format!("Nothing in Settings matches “{typed}”.")))
            } else {
                let mut all = div().flex().flex_col().gap_5();
                for (i, (p, f)) in found.iter().enumerate().filter(|(_, (_, f))| f.rows > 0) {
                    let p = *p;
                    let (el, _) = search::run(search::Mode::Results, &query, p, f.groups.clone(), me.clone(), || self.page_content(p, cx));
                    all = all.child(div().id(("settings-results-page", i)).child(el));
                }
                all
            }
        } else if searching {
            search::run(search::Mode::Page, &query, page, Default::default(), me.clone(), || self.page_content(page, cx)).0
        } else {
            self.page_content(page, cx)
        };
        let live = lightair_host::outputs::runtime().any_stream_running()
            || lightair_host::outputs::runtime().any_recording_running();
        let field = Input::new(&self.settings_search)
            .small()
            .cleanable(true)
            .prefix(ui::icon("search").size(px(13.)).text_color(tok::text_tertiary()));
        let field = if searching {
            field
        } else {
            field.suffix(div().text_size(px(11.)).text_color(tok::text_tertiary()).child(if cfg!(windows) { "Ctrl+F" } else { "⌘F" }))
        };
        let header = div()
            .flex_none()
            .flex()
            .items_center()
            .gap_3()
            .h(px(48.))
            .pl_4()
            .pr_3()
            .bg(tok::bg_header())
            .border_b_1()
            .border_color(tok::border_header())
            .child(div().flex_1().min_w_0().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).child("Settings"))
            .child(div().flex_none().w(px(300.)).child(field))
            .child(
                div().flex_1().min_w_0().flex().justify_end().child(
                    Button::new("settings-done")
                        .label("Done")
                        .small()
                        .primary()
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.toggle_settings(cx);
                            window.focus(&this.focus, cx);
                        })),
                ),
            );
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .justify_center()
                .items_center()
                .bg(tok::scrim())
                // a sheet: nothing behind it takes the mouse (scrolling here never pans the canvas)
                .occlude()
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| {
                    this.toggle_settings(cx);
                    window.focus(&this.focus, cx);
                }))
                .child(
                    div()
                        .id("settings")
                        .flex()
                        .flex_col()
                        .w(px(780.))
                        .h(px(580.))
                        .rounded(px(14.))
                        .overflow_hidden()
                        .bg(tok::bg_panel())
                        .border_1()
                        .border_color(tok::border_strong())
                        .shadow_lg()
                        .track_focus(&self.settings_focus)
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        // (a shortcut being set takes its keys first: `StudioWindow::_shortcut_keys`)
                        .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                            if this.shortcut_capture.is_some() || this.editor_key_capture.is_some() {
                                return;
                            }
                            let k = &ev.keystroke;
                            if k.key == "escape" {
                                // Esc clears the search first, then closes
                                if this.settings_search.read(cx).value().is_empty() {
                                    this.toggle_settings(cx);
                                    window.focus(&this.focus, cx);
                                } else {
                                    this.settings_search.update(cx, |s, cx| {
                                        s.set_value("", window, cx);
                                        s.focus(window, cx);
                                    });
                                    this.settings_results = false;
                                    cx.stop_propagation();
                                    cx.notify();
                                }
                            } else if k.key == "f" && k.modifiers.secondary(cx) && !k.modifiers.shift && !k.modifiers.alt {
                                this.settings_search.update(cx, |s, cx| s.focus(window, cx));
                                cx.stop_propagation();
                            }
                        }))
                        .child(header)
                        .child(
                            div()
                                .flex()
                                .flex_1()
                                .min_h_0()
                                .child(nav)
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .flex_1()
                                        .min_w_0()
                                        .when(live, |d| {
                                            d.child(
                                                div()
                                                    .px_5()
                                                    .pt_3()
                                                    .text_size(px(11.))
                                                    .text_color(tok::warn())
                                                    .child("Recording or live: changes apply the next time it starts."),
                                            )
                                        })
                                        .child(
                                            div()
                                                .id("settings-content")
                                                .flex_1()
                                                .min_h_0()
                                                .scroll_y_with("settings-content", &self.settings_scroll)
                                                .px_5()
                                                .pt_4()
                                                .pb_5()
                                                .child(content),
                                        ),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }

    // ------------------------------------------------------------ pages

    fn general_page(&self, cx: &mut Context<Self>) -> Div {
        let review = self.prefs.review_before_live;
        let confirm = self.prefs.confirm_end_stream;
        let studio = self.studio.read(cx);
        let workspace_dir = studio.workspace_dir();
        let name = studio.workspace().name.clone();
        let canvas = studio.workspace().primary_canvas();
        let canvas_fps = canvas.fps_num as f64 / canvas.fps_den.max(1) as f64;
        let fps = self.prefs.preview_fps;
        let mut rates = div().flex().gap_0p5().p_0p5().rounded(px(7.)).bg(tok::bg_panel());
        let choices = std::iter::once((None, format!("{canvas_fps:.0} fps · canvas")))
            .chain(crate::prefs::PREVIEW_RATES.into_iter().map(|r| (Some(r), format!("{r} fps"))));
        for (i, (r, label)) in choices.enumerate() {
            rates = rates.child(
                pref_chip(("preview-fps", i), label, fps == r)
                    .on_click(cx.listener(move |this, _, _, cx| this.set_preview_fps(r, cx))),
            );
        }
        use crate::prefs::Appearance;
        let now = self.prefs.appearance;
        let mut themes = div().flex().gap_0p5().p_0p5().rounded(px(7.)).bg(tok::bg_panel());
        let looks = [(Appearance::System, "Match system"), (Appearance::Dark, "Dark"), (Appearance::Light, "Light")];
        for (i, (a, label)) in looks.into_iter().enumerate() {
            themes = themes.child(
                pref_chip(("appearance", i), label.into(), now == a)
                    .on_click(cx.listener(move |this, _, _, cx| this.set_appearance(a, cx))),
            );
        }
        // Windows: the menus behind a button at the title bar's left, or in a row under it
        let in_row = self.prefs.menu_row;
        let mut menus = div().flex().gap_0p5().p_0p5().rounded(px(7.)).bg(tok::bg_panel());
        for (i, (row, label)) in [(false, "Menu button"), (true, "Menu bar")].into_iter().enumerate() {
            menus = menus.child(
                pref_chip(("menus", i), label.into(), in_row == row)
                    .on_click(cx.listener(move |this, _, _, cx| this.set_pref(|p| p.menu_row = row, cx))),
            );
        }
        pages()
            .child(group(&format!("This {}", ui::MACHINE)).child(row(
                "Set up for this computer",
                Some("Looks at the processor, graphics, encoders, displays, cameras and your upload, and recommends the canvas, bitrates and recording settings that suit them."),
                Button::new("run-setup").label("Run setup").xsmall().outline().on_click(cx.listener(|this, _, _, cx| {
                    this.settings_open = false;
                    this.open_setup(cx);
                })),
            )))
            .child(
                group("Window")
                    .child(row("Appearance", None, themes))
                    .when(cfg!(windows), |g| g.child(row("Menus", None, menus)))
                    .child(row(
                        "Preview frame rate",
                        Some("Fewer frames in the window cost less graphics work, on laptops with two graphics chips above all. Recording and streaming keep the canvas's rate."),
                        rates,
                    )),
            )
            .child(
                group("Going live")
                    .child(row(
                        "Review before going live",
                        Some("Show the destinations and checks first."),
                        switch("pref-review", review).on_click(
                            cx.listener(move |this, _, _, cx| this.set_pref(|p| p.review_before_live = !review, cx)),
                        ),
                    ))
                    .child(row(
                        "Start every destination together",
                        Some("Off: they start one at a time in the order of the list, each checked before the next, and you choose what to do about one that fails."),
                        switch("pref-start-together", self.prefs.start_together).on_click(cx.listener(move |this, _, _, cx| {
                            this.set_pref(|p| p.start_together = !p.start_together, cx)
                        })),
                    ))
                    .child(row(
                        "Ask before ending a stream",
                        Some("Ending takes a second click on the Live button."),
                        switch("pref-confirm-end", confirm).on_click(
                            cx.listener(move |this, _, _, cx| this.set_pref(|p| p.confirm_end_stream = !confirm, cx)),
                        ),
                    )),
            )
            .child(group_tip("Workspace", format!("General settings belong to this {}. The rest are saved with the workspace.", ui::MACHINE)).child(row_line(
                name.as_str(),
                workspace_dir.as_ref().map(|d| d.to_string_lossy().into_owned()).as_deref(),
                reveal_button("reveal-workspace", workspace_dir),
            )))
    }

    /// Voice isolation's two models: their size, and Download, Remove or the download's progress.
    fn isolation_group(&self, cx: &mut Context<Self>) -> Div {
        use crate::isolation::{MODELS, State};
        static REPAINT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        let mut g = group_tip(
            "Voice isolation",
            "Inworld Voice Isolator, a neural model on the Mac's GPU that keeps only the voice: fans, music, other people and the room's echo go. \
             Live, choose it in Noise suppression's Model (about 93 ms of delay; best on a Pro or Max chip). \
             For recordings, switch it on in the Editor's voice clean-up. Each model is a one-time download \
             (Apache-2.0).",
        );
        let mut busy = false;
        for (i, m) in MODELS.iter().enumerate() {
            let size = format!("{} MB", m.bytes / 1_000_000);
            let (status, control) = match crate::isolation::state(i) {
                State::Downloading(f) => {
                    busy = true;
                    (
                        format!("Downloading {size}"),
                        Button::new(("isolation-get", i))
                            .label(format!("{:.0}%", f * 100.0))
                            .small()
                            .outline()
                            .loading(true)
                            .into_any_element(),
                    )
                }
                _ if crate::isolation::present(i) => (
                    format!("Downloaded · {size}"),
                    Button::new(("isolation-remove", i))
                        .label("Remove")
                        .small()
                        .outline()
                        .on_click(cx.listener(move |_, _, _, cx| {
                            crate::isolation::remove(i);
                            cx.notify();
                        }))
                        .into_any_element(),
                ),
                state => (
                    match state {
                        State::Failed(e) => format!("Couldn't download: {e}"),
                        _ => format!("Not downloaded · {size}"),
                    },
                    Button::new(("isolation-get", i))
                        .label("Download")
                        .small()
                        .outline()
                        .on_click(cx.listener(move |_, _, _, cx| {
                            crate::isolation::download(i);
                            cx.notify();
                        }))
                        .into_any_element(),
                ),
            };
            let tip = if i == 0 {
                "For live sound: Noise suppression with the Voice isolation model."
            } else {
                "For recordings: the Editor's voice clean-up with Voice isolation."
            };
            g = g.child(row_status(m.name, &status, tip, control));
        }
        // drawn again while a download runs, for its progress
        if busy && !REPAINT.swap(true, std::sync::atomic::Ordering::Relaxed) {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(std::time::Duration::from_millis(500)).await;
                REPAINT.store(false, std::sync::atomic::Ordering::Relaxed);
                let _ = this.update(cx, |_, cx| cx.notify());
            })
            .detach();
        }
        g
    }

    fn audio_page(&self, cx: &mut Context<Self>) -> Div {
        let prefs = &self.prefs;
        let current = prefs.headphones_device.clone().unwrap_or((crate::mixer::SYSTEM_DEFAULT.into(), "default".into()));
        let devices = self.headphones_devices.clone();
        let me = cx.entity().downgrade();
        let device = Button::new("headphones-device").label(current.0.clone()).max_w(px(240.)).small().outline().dropdown_menu(
            move |mut menu, _, _| {
                for (name, id) in devices.iter().cloned() {
                    let me = me.clone();
                    let on = id == current.1;
                    menu = menu.item(gpui_kit::component::menu::PopupMenuItem::new(name.clone()).checked(on).on_click(
                        move |_, _, cx| {
                            if let Some(me) = me.upgrade() {
                                let (n, i) = (name.clone(), id.clone());
                                me.update(cx, |this, cx| {
                                    let (n2, i2) = (n.clone(), i.clone());
                                    this.studio
                                        .read(cx)
                                        .engine()
                                        .call(move |_| lightair_host::monitoring::set(&n2, &i2));
                                    this.set_pref(|p| p.headphones_device = (i != "default").then_some((n, i)), cx);
                                    this.apply_headphones(cx);
                                });
                            }
                        },
                    ));
                }
                menu
            },
        );
        let (direct, program) = (prefs.low_latency_headphones, prefs.headphones_hear_program);
        let mut hear = div().flex().gap_0p5().p_0p5().rounded(px(7.)).bg(tok::bg_panel());
        for (i, (p, label)) in [(false, "Cued tracks"), (true, "The stream")].into_iter().enumerate() {
            hear = hear.child(pref_chip(("headphones-hear", i), label.to_string(), program == p).on_click(cx.listener(
                move |this, _, _, cx| {
                    this.set_pref(|pr| pr.headphones_hear_program = p, cx);
                    this.apply_headphones(cx);
                },
            )));
        }
        let rate = prefs.sample_rate;
        let running = crate::prefs::RUNNING_SAMPLE_RATE.load(std::sync::atomic::Ordering::Relaxed);
        let rates: Vec<(String, bool, bool, Option<u32>)> = [(48_000, "48 kHz"), (44_100, "44.1 kHz")]
            .into_iter()
            .map(|(r, l)| (l.to_string(), rate == r, true, Some(r)))
            .collect();
        let mut rate_chips = div().flex().gap_0p5().p_0p5().rounded(px(7.)).bg(tok::bg_panel());
        for (i, (label, on, _, r)) in rates.into_iter().enumerate() {
            rate_chips = rate_chips.child(pref_chip(("sample-rate", i), label, on).on_click(cx.listener(
                move |this, _, _, cx| {
                    if let Some(r) = r {
                        this.set_pref(|p| p.sample_rate = r, cx);
                    }
                },
            )));
        }
        let block = prefs.audio_block;
        let mut blocks = div().flex().gap_0p5().p_0p5().rounded(px(7.)).bg(tok::bg_panel());
        for (i, frames) in lightair_host::audio_host::BLOCKS.into_iter().enumerate() {
            let ms = frames as f32 * 1000.0 / running.max(1) as f32;
            blocks = blocks.child(
                pref_chip(("audio-block", i), format!("{frames} · {ms:.1} ms"), block == frames)
                    .on_click(cx.listener(move |this, _, _, cx| this.set_audio_block(frames, cx))),
            );
        }
        // the interfaces' own buffer (what a microphone waits for before the mixer has it)
        let input_buffer = prefs.input_buffer;
        let mut input_buffers = div().flex().gap_0p5().p_0p5().rounded(px(7.)).bg(tok::bg_panel());
        for (i, frames) in lightair_host::devices::INPUT_BUFFERS.into_iter().enumerate() {
            let label = match frames {
                0 => "Auto".to_string(),
                1000.. => format!("{},{:03}", frames / 1000, frames % 1000),
                _ => frames.to_string(),
            };
            input_buffers = input_buffers.child(
                pref_chip(("input-buffer", i), label, input_buffer == frames)
                    .on_click(cx.listener(move |this, _, _, cx| this.set_input_buffer(frames, cx))),
            );
        }
        let mut templates = group_tip("Start from a template", "Replaces the mixer's tracks, buses and mixes. Undo brings them back.");
        for (i, t) in lightair_model::templates::Template::ALL.into_iter().enumerate() {
            templates = templates.child(row(
                t.name(),
                Some(t.description()),
                Button::new(("audio-template", i)).label("Use").small().outline().on_click(
                    cx.listener(move |this, _, _, cx| this.use_audio_template(t, cx)),
                ),
            ));
        }
        let isolation = crate::isolation::supported().then(|| self.isolation_group(cx));
        let target = prefs.loudness_target;
        let mut targets = div().flex().gap_0p5().p_0p5().rounded(px(7.)).bg(tok::bg_panel());
        for (i, (t, label)) in
            [(-14, "−14 Streaming"), (-16, "−16 Podcasts"), (-23, "−23 Broadcast")].into_iter().enumerate()
        {
            targets = targets.child(pref_chip(("loudness-target", i), label.to_string(), target == t).on_click(
                cx.listener(move |this, _, _, cx| {
                    crate::prefs::LOUDNESS_TARGET.store(t, std::sync::atomic::Ordering::Relaxed);
                    this.set_pref(|p| p.loudness_target = t, cx);
                }),
            ));
        }
        pages()
            .child(
                group("Listening")
                    .child(row("Headphones", Some("Where Listen in headphones plays."), device))
                    .child(row(
                        "Low-latency headphones",
                        Some("Straight from the mixer: a few milliseconds, for singing and playing along."),
                        switch("low-latency-headphones", direct).on_click(cx.listener(move |this, _, _, cx| {
                            this.set_pref(|p| p.low_latency_headphones = !direct, cx);
                            this.apply_headphones(cx);
                        })),
                    ))
                    .child(row("Hear", Some("The tracks you cue, or exactly what viewers hear."), hear)),
            )
            .child(templates)
            .children(isolation)
            .child(
                group_tip("Loudness", "YouTube, Twitch and Spotify even out to about −14 LUFS; Apple Podcasts −16; TV −23.")
                    .child(row("Target", Some("The mixer's LUFS readout turns green on it."), targets)),
            )
            .child(
                group("Engine")
                    .child(row("Sample rate", Some("48 kHz suits video; 44.1 kHz matches music files."), rate_chips))
                    .child(row(
                        "Buffer",
                        Some(if cfg!(windows) {
                            "Smaller: less delay when you hear yourself. Larger: lighter on the PC."
                        } else {
                            "Smaller: less delay when you hear yourself. Larger: lighter on the Mac."
                        }),
                        blocks,
                    ))
                    .child(row(
                        "Input buffer",
                        Some(
                            "Frames an audio interface collects before the mixer has them. Smaller: a microphone heard sooner, but it can crackle. 64 frames is 1.3 ms at 48 kHz. Auto uses the device's own. Interfaces open again when this changes, with a brief gap.",
                        ),
                        input_buffers,
                    ))
                    .when(rate != running, |g| {
                        g.child(
                            div()
                                .px_1()
                                .text_size(px(11.))
                                .text_color(tok::warn())
                                .child("Takes effect the next time Lightair opens."),
                        )
                    }),
            )
    }

    /// AI co-host: what the computer allows it (not about any one co-host object).
    fn cohost_page(&self, cx: &mut Context<Self>) -> Div {
        let drives = self.piair.ai_drives();
        let allowed = self.piair.allowed();
        #[cfg(target_os = "macos")]
        let apps = running_apps();
        #[cfg(not(target_os = "macos"))]
        let apps: Vec<(String, String)> = Vec::new();
        let name_of = |id: &str| apps.iter().find(|a| a.0 == id).map_or_else(|| id.rsplit('.').next().unwrap_or(id).to_string(), |a| a.1.clone());
        let me = cx.entity().downgrade();
        let add: Vec<(String, String)> = apps.iter().filter(|a| !allowed.contains(&a.0) && !a.0.contains("lightair")).cloned().collect();
        let add_app = Button::new("cohost-add-app").label("Add app").xsmall().outline().dropdown_caret(true).dropdown_menu(move |mut menu, _, _| {
            for (id, name) in &add {
                let (me, id) = (me.clone(), id.clone());
                menu = menu.item(PopupMenuItem::new(name.clone()).on_click(move |_, _, cx| {
                    if let Some(me) = me.upgrade() {
                        me.update(cx, |this, cx| {
                            let mut a = this.piair.allowed();
                            a.push(id.clone());
                            this.piair.set_allowed(a);
                            cx.notify();
                        });
                    }
                }));
            }
            menu
        });
        let keys = self
            .prefs
            .global_shortcuts
            .iter()
            .find(|h| h.action == crate::shortcuts::GlobalAction::PiAirStop)
            .map_or(crate::shortcuts::PIAIR_STOP_KEYS.to_string(), |h| h.keys.clone());
        let mut computer = group_tip(
            "Computer",
            "When you ask, your co-host can move the pointer, click and type in the apps you allow, and zoom the stream's screen capture. It never acts in Lightair, never types into password fields, and asks before anything that quits, deletes, sends or buys. Pictures of the screen go to its AI provider only while AI drives is on, and show only the allowed apps' windows; everything else is black.",
        )
        .child(row(
            "AI drives",
            Some("Off again when Lightair restarts. Touching the mouse or keyboard pauses it at once."),
            switch("cohost-drives", drives).on_click(cx.listener(move |this, _, _, cx| {
                if let Err(e) = this.piair.set_ai_drives(!drives) {
                    this.studio.update(cx, |s, _| s.issue = Some(e.into()));
                }
                cx.notify();
            })),
        ))
        .child(row("Allowed apps", Some("The only apps it may act in."), add_app));
        for (i, id) in allowed.iter().enumerate() {
            let gone = id.clone();
            computer = computer.child(row(
                &name_of(id),
                None,
                Button::new(("cohost-remove-app", i)).icon(ui::icon("x")).xsmall().ghost().on_click(cx.listener(move |this, _, _, cx| {
                    let a: Vec<String> = this.piair.allowed().into_iter().filter(|x| *x != gone).collect();
                    this.piair.set_allowed(a);
                    cx.notify();
                })),
            ));
        }
        pages().child(computer).child(self.streamer_group(cx)).child(
            group("Kill switch").child(row(
                "Stop everything",
                Some("Turns AI drives off, cuts its speech and stops whatever it's doing, from any app. Change the keys in Shortcuts."),
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().text_size(px(12.)).text_color(tok::text_secondary()).child(crate::shortcuts::display(&keys)))
                    .child(Button::new("cohost-keys").label("Change").xsmall().outline().on_click(cx.listener(|this, _, _, cx| this.open_settings(Page::Shortcuts, cx)))),
            )),
        )
    }

    /// AI streamer mode: PiAir runs the stream on its own within a stream policy Lightair
    /// enforces (piair/streamer.rs).
    fn streamer_group(&self, cx: &mut Context<Self>) -> Div {
        let policy = self.piair.policy();
        let mode = if policy.mode.is_empty() { "off".to_string() } else { policy.mode.clone() };
        let set = |f: Box<dyn Fn(&mut crate::piair::streamer::Policy)>| {
            cx.listener(move |this: &mut Self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>| {
                let mut p = this.piair.policy();
                f(&mut p);
                this.piair.set_policy(p);
                cx.notify();
            })
        };
        let mut chips = div().flex().gap_0p5().p_0p5().rounded(px(7.)).bg(tok::bg_panel());
        for (i, (key, label)) in [("off", "Off"), ("producer", "Producer"), ("autonomous", "Autonomous")].into_iter().enumerate() {
            chips = chips.child(
                pref_chip(("streamer-mode", i), label.to_string(), mode == key)
                    .on_click(set(Box::new(move |p| p.mode = key.to_string()))),
            );
        }
        let mut g = group_tip(
            "AI streamer mode",
            "PiAir runs the stream as an AI VTuber: it decides what to do next and acts on chat's requests, only within the policy below, which Lightair enforces whatever it's told. Producer: someone is around, and risky actions are asked first. Autonomous: nobody is watching, so risky actions are refused. Switching it on turns AI drives on; the kill switch and Lightair Live's remote stop it at any time.",
        )
        .child(row("Mode", None, chips));
        if !policy.on() {
            return g;
        }
        g = g.child(
            div()
                .px_3()
                .py_2()
                .text_size(px(11.5))
                .text_color(tok::warn())
                .child("Best on its own user account or computer: one with no saved passwords or personal files, signed in only to the accounts it streams with. Anything it can see on screen, chat can try to talk it into."),
        );
        let given = self.piair.holds_permission("computer.autonomous");
        g = g.child(row(
            "Acting on its own",
            Some(if given { "Given. Take it back in the Packages panel." } else { "PiAir asks for it when the mode starts." }),
            div().text_size(px(12.)).text_color(if given { tok::ok() } else { tok::text_tertiary() }).child(if given { "Given" } else { "Not given yet" }),
        ));
        let browse = policy.chat_browse;
        g = g.child(row(
            "Chat may open sites",
            Some("Only the allowed sites."),
            switch("streamer-browse", browse).on_click(set(Box::new(move |p| p.chat_browse = !browse))),
        ));
        // allowed sites
        let mut sites = div().flex().flex_col().gap_1();
        for (i, site) in policy.sites.iter().enumerate() {
            let gone = site.clone();
            sites = sites.child(row(
                site,
                None,
                Button::new(("streamer-site-x", i))
                    .icon(ui::icon("x"))
                    .xsmall()
                    .ghost()
                    .on_click(set(Box::new(move |p| p.sites.retain(|s| *s != gone)))),
            ));
        }
        if let Some(input) = &self.streamer_site {
            let input2 = input.clone();
            sites = sites.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .child(div().flex_1().child(Input::new(input).small()))
                    .child(Button::new("streamer-site-add").label("Add site").xsmall().outline().on_click(cx.listener(
                        move |this, _, window, cx| {
                            let raw = input2.read(cx).value().trim().to_ascii_lowercase();
                            let host = raw
                                .trim_start_matches("https://")
                                .trim_start_matches("http://")
                                .split(['/', '?', '#'])
                                .next()
                                .unwrap_or("")
                                .to_string();
                            if host.contains('.') {
                                let mut p = this.piair.policy();
                                if !p.sites.contains(&host) {
                                    p.sites.push(host);
                                }
                                this.piair.set_policy(p);
                                input2.update(cx, |i, cx| i.set_value("", window, cx));
                            }
                            cx.notify();
                        },
                    ))),
            );
        }
        g = g.child(row("Allowed sites", Some("The only sites it opens, for itself or for chat."), div())).child(sites);
        // scenes chat may pick
        let scenes: Vec<String> = self.studio.read(cx).workspace().scenes.iter().map(|s| s.name.clone()).collect();
        let mut picks = div().flex().flex_wrap().gap_1().px_3();
        for (i, name) in scenes.iter().enumerate() {
            let on = policy.scenes.iter().any(|s| s.eq_ignore_ascii_case(name));
            let n = name.clone();
            picks = picks.child(pref_chip(("streamer-scene", i), name.clone(), on).on_click(set(Box::new(move |p| {
                if on {
                    p.scenes.retain(|s| !s.eq_ignore_ascii_case(&n));
                } else {
                    p.scenes.push(n.clone());
                }
            }))));
        }
        g = g.child(row("Scenes chat may pick", None, div())).child(picks);
        // games and apps: switch to, chat plays
        let allowed = self.piair.allowed();
        let name_of = |id: &str| id.rsplit('.').next().unwrap_or(id).to_string();
        let mut games = div().flex().flex_col().gap_1();
        for (i, app) in allowed.iter().enumerate() {
            let switch_on = policy.games.iter().any(|g| g.eq_ignore_ascii_case(app));
            let plays_on = policy.chat_plays.iter().any(|g| g.eq_ignore_ascii_case(app));
            let (a1, a2) = (app.clone(), app.clone());
            games = games.child(
                row(&name_of(app), None, div().flex().gap_1()
                    .child(pref_chip(("streamer-game", i), "Chat may switch to".into(), switch_on).on_click(set(Box::new(move |p| {
                        if switch_on { p.games.retain(|g| !g.eq_ignore_ascii_case(&a1)) } else { p.games.push(a1.clone()) }
                    }))))
                    .child(pref_chip(("streamer-plays", i), "Chat plays".into(), plays_on).on_click(set(Box::new(move |p| {
                        if plays_on { p.chat_plays.retain(|g| !g.eq_ignore_ascii_case(&a2)) } else { p.chat_plays.push(a2.clone()) }
                    }))))),
            );
        }
        g = g.child(row("Allowed apps for chat", Some("From the allowed apps above."), div())).child(games);
        // the action log
        let mut log = div().flex().flex_col().gap_0p5().px_3().pb_2().text_size(px(11.)).font_family(ui::MONO);
        let entries = crate::piair::streamer::recent(15);
        if entries.is_empty() {
            log = log.child(div().text_color(tok::text_tertiary()).child("Nothing yet."));
        }
        for e in entries.iter().rev() {
            let time = e.at.get(11..19).unwrap_or(&e.at).to_string();
            let line = format!("{time}  {}  {} {}{}", e.cause, e.method, e.what, if e.allowed { String::new() } else { format!("  refused: {}", e.reason) });
            log = log.child(div().truncate().text_color(if e.allowed { tok::text_secondary() } else { tok::warn() }).child(line));
        }
        g.child(row("Action log", Some("Everything it did or was refused, newest first."), div())).child(log)
    }

    fn camera_page(&self, cx: &mut Context<Self>) -> Div {
        let cam = self.prefs.camera;
        let mut sizes = div().flex().gap_0p5().p_0p5().rounded(px(7.)).bg(tok::bg_panel());
        for (i, (h, label)) in
            [(None, "Best"), (Some(720), "720p"), (Some(1080), "1080p"), (Some(2160), "4K")].into_iter().enumerate()
        {
            sizes = sizes.child(
                pref_chip(("camera-size", i), label.to_string(), cam.height == h)
                    .on_click(cx.listener(move |this, _, _, cx| this.set_pref(|p| p.camera.height = h, cx))),
            );
        }
        let studio_on = cam.studio_on;
        // Lightair's camera in other apps: its state, and what sets it up or takes it away
        use lightair_host::vcam::Setup;
        let setup = VCAM_SETUP.get();
        // (macOS: there while it can be removed; it's set up the first time it's turned on)
        let installed = if cfg!(windows) { VCAM_INSTALLED.get() } else { setup.contains(&Setup::Remove) };
        let state = if setup.contains(&Setup::Allow) {
            "Waiting for your approval"
        } else if installed {
            "Installed"
        } else {
            "Not installed yet"
        };
        let mut actions = div().flex().items_center().gap_2().child(div().text_size(px(12.)).text_color(tok::text_secondary()).child(state));
        for (i, s) in setup.into_iter().enumerate() {
            let label = match s {
                Setup::Remove => "Remove",
                Setup::Allow => "Allow…",
                Setup::Install => "Install…",
            };
            actions = actions.child(
                Button::new(("vcam-setup", i)).label(label).xsmall().outline().on_click(
                    cx.listener(move |this, _, _, cx| this.studio.update(cx, |st, cx| st.set_up_virtual_camera(s, cx))),
                ),
            );
        }
        let listed = self.studio.read(cx).virtual_camera_name;
        let about = if cfg!(windows) {
            "How other apps see Lightair. Windows asks for an administrator’s approval to install it."
        } else {
            "How other apps see Lightair. Remove takes it out of them until you turn the virtual camera on again."
        };
        pages()
            .child(
                group_tip("New cameras", "Cameras already added keep their settings; change them in their Inspector.")
                    .child(row("Resolution", Some("Best uses the most the camera offers."), sizes))
                    .child(row(
                        "Beauty on",
                        Some("Start with the Beauty effect (adjust it in the Inspector)."),
                        switch("effect-stack", studio_on).on_click(
                            cx.listener(move |this, _, _, cx| this.set_pref(|p| p.camera.studio_on = !studio_on, cx)),
                        ),
                    )),
            )
            .child(group("Virtual camera").child(row(listed, Some(about), actions)))
    }

    fn shortcuts_page(&self, cx: &mut Context<Self>) -> Div {
        use crate::shortcuts::{GlobalAction, display};
        let destinations = self.studio.read(cx).workspace().outputs.destinations.clone();
        let mut global = group_tip(
            if cfg!(windows) { "Anywhere on your PC" } else { "Anywhere on your Mac" },
            "These work whichever app is in front: start a recording or switch scenes from a game or a call.",
        );
        for (i, action) in GlobalAction::ALL.iter().copied().enumerate() {
            let keys = self.prefs.global_shortcuts.iter().find(|h| h.action == action).map(|h| h.keys.clone());
            let capturing = self.shortcut_capture == Some(action);
            let control = div()
                .flex()
                .items_center()
                .gap_1()
                .child(if capturing {
                    div().text_size(px(12.)).text_color(tok::warn()).child("Press keys… (Esc cancels)")
                } else {
                    value(&keys.as_deref().map(display).unwrap_or_else(|| "—".into()))
                })
                .child(
                    Button::new(("set-shortcut", i))
                        .label(if keys.is_some() { "Change" } else { "Set" })
                        .xsmall()
                        .outline()
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.shortcut_capture = Some(action);
                            this.shortcut_note = None;
                            // the keys pressed next come here
                            window.focus(&this.settings_focus, cx);
                            cx.notify();
                        })),
                )
                .when(keys.is_some(), |d| {
                    d.child(
                        Button::new(("clear-shortcut", i))
                            .icon(ui::icon("x"))
                            .xsmall()
                            .ghost()
                            .on_click(cx.listener(move |this, _, _, cx| this.clear_shortcut(action, cx))),
                    )
                });
            global = global.child(row(&action.label_in(&destinations), None, control));
        }
        if let Some(n) = &self.shortcut_note {
            global = global.child(div().px_1().text_size(px(11.)).text_color(tok::warn()).child(n.clone()));
        }
        // the Editor's commands: each one's keys, changed here (first while the Editor shows)
        let mut editor_groups: Vec<Div> = Vec::new();
        {
            use crate::editor::commands::{COMMANDS, Menu, default_keys, display};
            for menu in Menu::ALL {
                let mut g = group(&format!("Editor · {}", menu.title()));
                for (i, (cmd, _, name, _, _)) in COMMANDS.iter().enumerate().filter(|(_, c)| c.3 == menu) {
                    let cmd = *cmd;
                    let keys = cmd.keys();
                    let capturing = self.editor_key_capture == Some(cmd);
                    let changed = keys != default_keys(cmd);
                    let control = div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(if capturing { div().text_size(px(12.)).text_color(tok::warn()).child("Press keys… (Esc cancels)") } else { value(&display(&keys)) })
                        .child(Button::new(("set-editor-key", i)).label("Change").xsmall().outline().on_click(cx.listener(move |this, _, window, cx| {
                            this.editor_key_capture = Some(cmd);
                            this.shortcut_note = None;
                            window.focus(&this.settings_focus, cx);
                            cx.notify();
                        })))
                        .when(changed, |d| {
                            d.child(
                                Button::new(("reset-editor-key", i))
                                    .icon(ui::icon("rotate-ccw"))
                                    .xsmall()
                                    .ghost()
                                    .tooltip("Back to its own keys")
                                    .on_click(cx.listener(move |this, _, _, cx| this.set_editor_key(cmd, None, cx))),
                            )
                        });
                    g = g.child(row(name, None, control));
                }
                editor_groups.push(g);
            }
        }
        let editor_first = self.place == super::Place::Editor;
        let mut page = pages();
        if editor_first {
            page = page.children(std::mem::take(&mut editor_groups));
        }
        page = page.child(global);
        // mixer tracks' mute keys (a microphone's push to talk key is set in its Inspector)
        let tracks: Vec<lightair_model::Track> =
            self.studio.read(cx).workspace().tracks.iter().map(|t| (**t).clone()).collect();
        if !tracks.is_empty() {
            let mut g = group_tip(
                "Mute a track",
                "Mutes or unmutes the track from any app. A microphone's push to talk is set in its Inspector, under Mix.",
            );
            for t in &tracks {
                g = g.child(row(&t.name, None, self.track_key_control(t, false, true, cx)));
            }
            page = page.child(g);
        }
        // avatars' expressions (set in an avatar's Inspector)
        let workspace = self.studio.read(cx).workspace().clone();
        let bound = super::avatar_sheets::expression_keys(&workspace);
        if !bound.is_empty() {
            let mut g = group_tip("Avatar expressions", "Set in an avatar's Inspector (the keyboard button by Expression). Press one again to go back to none.");
            for (i, (source, expression, keys)) in bound.into_iter().enumerate() {
                let Some(src) = workspace.sources.get(&source) else { continue };
                let name = if expression.is_empty() { "None".to_string() } else { expression.clone() };
                let mut all = src.settings["expression_keys"].clone();
                if let Some(m) = all.as_object_mut() {
                    m.remove(&expression);
                }
                let mut settings = src.settings.clone();
                settings["expression_keys"] = all;
                let clear = Command::SetSourceSettings { source, settings };
                g = g.child(row(
                    &format!("{}: {name}", src.name),
                    None,
                    div().flex().items_center().gap_1().child(value(&display(&keys))).child(
                        Button::new(("clear-expression-key", i))
                            .icon(ui::icon("x"))
                            .xsmall()
                            .ghost()
                            .on_click(cx.listener(move |this, _, _, cx| this.exec(clear.clone(), cx))),
                    ),
                ));
            }
            page = page.child(g);
        }
        page = page.children(editor_groups);
        for (title, items) in SHORTCUTS {
            let mut g = group(title);
            for (what, keys) in *items {
                g = g.child(row(what, None, value(&crate::ui::keys_label(keys))));
            }
            page = page.child(g);
        }
        page
    }

    /// Settings › Editor: what a new project starts with, and where exports go.
    fn editor_page(&self, cx: &mut Context<Self>) -> Div {
        let d = self.prefs.editor.clone();
        let sizes: [(&str, (u32, u32)); 5] =
            [("Landscape", (1920, 1080)), ("Vertical", (1080, 1920)), ("Square", (1080, 1080)), ("Portrait", (1080, 1350)), ("4K", (3840, 2160))];
        let mut size_row = div().flex().flex_wrap().gap_0p5().p_0p5().rounded(px(7.)).bg(tok::bg_panel());
        for (i, (name, size)) in sizes.into_iter().enumerate() {
            size_row = size_row.child(
                pref_chip(("editor-size", i), name.to_string(), d.size == size)
                    .on_click(cx.listener(move |this, _, _, cx| this.set_pref(|p| p.editor.size = size, cx))),
            );
        }
        let mut fps_row = div().flex().flex_wrap().gap_0p5().p_0p5().rounded(px(7.)).bg(tok::bg_panel());
        // exact rates (29.97 is 30000/1001), as the canvas rates are
        let chosen = lightair_render::timecode::Rate::of_fps(d.fps);
        for (i, (num, den)) in CANVAS_RATES.into_iter().enumerate() {
            let rate = lightair_render::timecode::Rate::new(num, den);
            fps_row = fps_row.child(
                pref_chip(("editor-fps", i), format!("{} fps", canvas_fps_label(num, den)), chosen == rate)
                    .on_click(cx.listener(move |this, _, _, cx| this.set_pref(|p| p.editor.fps = rate.fps(), cx))),
            );
        }
        let presets = lightair_render::exporter::PRESETS;
        let current = presets.get(d.export_preset).map_or("Standard", |p| p.0);
        let me = cx.entity().downgrade();
        let preset = Button::new("editor-preset").label(current).small().outline().dropdown_caret(true).dropdown_menu(move |mut menu, _, _| {
            for (i, (name, _, _)) in presets.iter().enumerate() {
                let me = me.clone();
                menu = menu.item(PopupMenuItem::new(*name).checked(i == d.export_preset).on_click(move |_, _, cx| {
                    let _ = me.update(cx, |this, cx| this.set_pref(|p| p.editor.export_preset = i, cx));
                }));
            }
            menu
        });
        let folder = self.prefs.editor.export_folder.clone();
        let shown = folder.as_ref().map_or("The recordings folder".to_string(), |f| f.display().to_string());
        let folder_control = div()
            .flex()
            .items_center()
            .gap_1()
            .child(value(&shown).max_w(px(300.)).truncate())
            .child(Button::new("editor-folder").label("Change…").xsmall().outline().on_click(cx.listener(|this, _, window, cx| this.pick_editor_folder(window, cx))))
            .when(folder.is_some(), |d| {
                d.child(
                    Button::new("editor-folder-reset")
                        .icon(ui::icon("rotate-ccw"))
                        .xsmall()
                        .ghost()
                        .tooltip("The recordings folder")
                        .on_click(cx.listener(|this, _, _, cx| this.set_pref(|p| p.editor.export_folder = None, cx))),
                )
            });
        pages()
            .child(
                group("New projects")
                    .child(row("Canvas", None, size_row))
                    .child(row("Frame rate", None, fps_row))
                    .child(row(
                        "Proxies",
                        Some("Large videos edited through smaller copies"),
                        switch("editor-proxies", d.proxies).on_click(cx.listener(move |this, _, _, cx| this.set_pref(|p| p.editor.proxies = !d.proxies, cx))),
                    )),
            )
            .child(group("Timeline").child(row(
                "Always show patching and targeting",
                Some("The V, A and target boxes on the track headers, not only while the Source panel is open"),
                switch("editor-always-patching", d.always_patching).on_click(cx.listener(move |this, _, _, cx| {
                    let on = !d.always_patching;
                    this.set_pref(|p| p.editor.always_patching = on, cx);
                    this.editor.update(cx, |e, cx| e.set_always_patching(on, cx));
                })),
            )).child(row(
                "Camera layouts lane",
                Some("Arranges a recording's camera and screen over time; layouts already in a project still play"),
                switch("editor-layouts-lane", d.layouts_lane).on_click(cx.listener(move |this, _, _, cx| {
                    let on = !d.layouts_lane;
                    this.set_pref(|p| p.editor.layouts_lane = on, cx);
                    this.editor.update(cx, |e, cx| e.set_layouts_lane(on, cx));
                })),
            )))
            .child(group("Export").child(row("Preset", None, preset)).child(row("Folder", None, folder_control)))
    }

    /// Where the Editor's exports go, picked.
    fn pick_editor_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("Choose".into()) });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(mut paths))) = picked.await else { return };
            let Some(dir) = paths.pop() else { return };
            let _ = this.update(cx, |this, cx| this.set_pref(|p| p.editor.export_folder = Some(dir), cx));
        })
        .detach();
    }

    fn recording_page(&self, cx: &mut Context<Self>) -> Div {
        let studio = self.studio.read(cx);
        let workspace = studio.workspace().clone();
        let caps = studio.engine().capabilities.encoders.clone();
        let folder = studio.recording_folder();
        let rec = workspace.outputs.recording.clone();
        let targets = rec.targets(&workspace);

        let mut canvases = group_tip("Canvases", "Record records each canvas that's on, each to its own file.");
        for (i, f) in workspace.canvases.iter().enumerate() {
            let on = targets.contains(&f.id);
            let (fid, r2, p2) = (f.id, rec.clone(), workspace.clone());
            canvases = canvases.child(row(
                &format!("{} {}×{}", f.name, f.width, f.height),
                None,
                switch(("rec-canvas", i), on).on_click(cx.listener(move |this, _, _, cx| {
                    let settings = r2.with_canvas(&p2, fid, !on);
                    this.exec(Command::SetRecordingSettings { settings }, cx);
                })),
            ));
        }
        let prores = rec.encoder == VideoEncoder::ProRes;
        let av1 = rec.encoder == VideoEncoder::Av1;
        // only what this OS can ever make: AV1 is Windows' graphics cards', ProRes Apple's
        let offered = if cfg!(windows) {
            [VideoEncoder::H264, VideoEncoder::Hevc, VideoEncoder::Av1, VideoEncoder::X264]
        } else {
            [VideoEncoder::H264, VideoEncoder::Hevc, VideoEncoder::ProRes, VideoEncoder::X264]
        };
        let encoder_choices: Vec<(String, bool, bool, Command)> =
            offered
                .into_iter()
                .map(|e| {
                    // ProRes lives in MOV files; AV1 in MP4 or MKV
                    let container = match e {
                        VideoEncoder::ProRes => "mov".to_string(),
                        VideoEncoder::Av1 if rec.container == "mov" => "mp4".to_string(),
                        _ => rec.container.clone(),
                    };
                    let settings = RecordingSettings { encoder: e, container, ..rec.clone() };
                    (
                        e.label().to_string(),
                        rec.encoder == e,
                        crate::encoding::available(&caps, e),
                        Command::SetRecordingSettings { settings },
                    )
                })
                .collect();
        // the range recordings are made in, and the colour the first recorded canvas gets
        let ranges: Vec<(String, bool, bool, Command)> =
            [(None, "Canvas"), (Some(lightair_model::ColourRange::Limited), "Limited"), (Some(lightair_model::ColourRange::Full), "Full")]
                .into_iter()
                .map(|(r, label)| {
                    let settings = RecordingSettings { range: r, ..rec.clone() };
                    (label.to_string(), rec.range == r, true, Command::SetRecordingSettings { settings })
                })
                .collect();
        let colour_line = targets.first().map_or_else(String::new, |c| {
            lightair_host::own_outputs::colour_summary(
                &workspace,
                *c,
                lightair_host::own_outputs::Carry::File { range: rec.range },
                av1,
            )
        });
        // 10 bits: HEVC (Main 10) and AV1
        let ten_bit_offered = matches!(rec.encoder, VideoEncoder::Hevc | VideoEncoder::Av1);
        let ten_bit = RecordingSettings { ten_bit: !rec.ten_bit, ..rec.clone() };
        let containers: Vec<(String, bool, bool, Command)> = [("mp4", "MP4"), ("mov", "MOV"), ("mkv", "MKV")]
            .into_iter()
            .map(|(v, label)| {
                let settings = RecordingSettings { container: v.into(), ..rec.clone() };
                (
                    label.to_string(),
                    rec.container == v,
                    if v == "mov" { !av1 } else { !prores },
                    Command::SetRecordingSettings { settings },
                )
            })
            .collect();
        let heights = height_choices(rec.height, |height| Command::SetRecordingSettings {
            settings: RecordingSettings { height, ..rec.clone() },
        });
        let audio: Vec<(String, bool, bool, Command)> = [128, 192, 256, 320]
            .into_iter()
            .map(|k| {
                let settings = RecordingSettings { audio_kbps: k, ..rec.clone() };
                (format!("{k} kbps"), rec.audio_kbps == k, true, Command::SetRecordingSettings { settings })
            })
            .collect();
        let splits: Vec<(String, bool, bool, Command)> = [None, Some(15), Some(30), Some(60)]
            .into_iter()
            .map(|m| {
                let settings = RecordingSettings { split_minutes: m, ..rec.clone() };
                (
                    m.map_or("Never".to_string(), |m| format!("{m} min")),
                    rec.split_minutes == m,
                    true,
                    Command::SetRecordingSettings { settings },
                )
            })
            .collect();
        let size_splits: Vec<(String, bool, bool, Command)> = [None, Some(2.), Some(4.), Some(8.), Some(16.)]
            .into_iter()
            .map(|g: Option<f32>| {
                let settings = RecordingSettings { split_gb: g, ..rec.clone() };
                (
                    g.map_or("Never".to_string(), |g| format!("{g} GB")),
                    rec.split_gb == g,
                    true,
                    Command::SetRecordingSettings { settings },
                )
            })
            .collect();
        let while_live = RecordingSettings { record_while_live: !rec.record_while_live, ..rec.clone() };
        let warn_times: Vec<(String, bool, bool, Command)> = [5, 15, 30]
            .into_iter()
            .map(|m| {
                let settings = RecordingSettings { disk_warn_minutes: m, ..rec.clone() };
                (format!("{m} min"), rec.disk_warn_minutes == m, true, Command::SetRecordingSettings { settings })
            })
            .collect();
        let stop_when_full = RecordingSettings { stop_when_full: !rec.stop_when_full, ..rec.clone() };
        let bitrate = |kbps: u32| Command::SetRecordingSettings {
            settings: RecordingSettings { bitrate_kbps: kbps.clamp(2_000, 150_000), ..rec.clone() },
        };
        // Windows: which interface drives the graphics card's encoder
        let mf = self.prefs.media_foundation_encoders;
        let mut interfaces = div().flex().gap_0p5().p_0p5().rounded(px(7.)).bg(tok::bg_panel());
        for (i, (on, label)) in [(false, "Graphics card's own"), (true, "Media Foundation")].into_iter().enumerate() {
            interfaces = interfaces.child(
                pref_chip(("rec-gpu-interface", i), label.into(), mf == on)
                    .on_click(cx.listener(move |this, _, _, cx| this.set_media_foundation_encoders(on, cx))),
            );
        }
        pages()
            .child(canvases)
            .child(
                group("Files")
                    .child(row_line(
                        "Folder",
                        Some(folder.to_string_lossy().as_ref()),
                        Button::new("rec-folder")
                            .label("Choose…")
                            .xsmall()
                            .outline()
                            .on_click(cx.listener(|this, _, window, cx| this.choose_recording_folder(window, cx)))
                            .into_any_element(),
                    ))
                    .child(row(
                        "File type",
                        Some(match rec.container.as_str() {
                            "mkv" => "Survives a crash; no markers.",
                            "mov" => "For editors; ProRes needs it.",
                            _ => "Crash-safe while recording, a normal MP4 after.",
                        }),
                        chips("rec-container", containers, cx),
                    ))
                    .child(row(
                        "New file every",
                        Some("Long shows in parts, without a gap."),
                        chips("rec-split", splits, cx),
                    ))
                    .child(row(
                        "New file at",
                        Some("Starts a new file when it reaches this size, or when the time above runs out, whichever comes first. 4 GB suits FAT32 drives and some uploaders."),
                        chips("rec-split-size", size_splits, cx),
                    ))
                    .child(row(
                        "Record while live",
                        Some("Starts a recording with your first stream and stops it with the last one. A recording you started by hand keeps going."),
                        switch("rec-while-live", rec.record_while_live).on_click(cx.listener(move |this, _, _, cx| {
                            this.exec(Command::SetRecordingSettings { settings: while_live.clone() }, cx);
                        })),
                    )),
            )
            .child(
                group("Disk")
                    .child(row(
                        "Warn when time left is under",
                        Some("Shows a warning when the drive has less than this left at the recording's current bit rate."),
                        chips("rec-disk-warn", warn_times, cx),
                    ))
                    .child(row(
                        "Stop cleanly before the disk is full",
                        Some("Ends the recording and closes the file while about 1 GB is still free, so it plays. Off: the recording runs until the drive is full and the last file may be damaged."),
                        switch("rec-stop-when-full", rec.stop_when_full).on_click(cx.listener(move |this, _, _, cx| {
                            this.exec(Command::SetRecordingSettings { settings: stop_when_full.clone() }, cx);
                        })),
                    )),
            )
            .child(
                group("Video")
                    .child(row(
                        "Encoder",
                        Some(match rec.encoder {
                            VideoEncoder::H264 if cfg!(windows) => "Plays everywhere. Uses the graphics card's encoder.",
                            VideoEncoder::H264 => "Plays everywhere. Uses the Mac's media engine.",
                            VideoEncoder::Hevc => "Half the size at the same quality.",
                            VideoEncoder::ProRes => "For editing: big files, no quality loss.",
                            VideoEncoder::Av1 => "The smallest files; some editors can't open them.",
                            VideoEncoder::X264 => "Software: uses the CPU.",
                        }),
                        chips("rec-encoder", encoder_choices, cx),
                    ))
                    .child(ui::motion::reveal("rec-ten-bit", 6., ten_bit_offered, || {
                        row(
                            "10-bit",
                            Some("Smoother gradients, less banding."),
                            switch("rec-ten-bit", rec.ten_bit).on_click(cx.listener(move |this, _, _, cx| {
                                this.exec(Command::SetRecordingSettings { settings: ten_bit.clone() }, cx);
                            })),
                        )
                    }))
                    .child(ui::motion::reveal("rec-quality", 6., !prores, || {
                        row(
                            "Quality",
                            Some("Higher is sharper and bigger: about 90 MB a minute at 12 Mbps."),
                            stepper(
                                "rec-bitrate",
                                format!("{:.0} Mbps", rec.bitrate_kbps as f32 / 1000.0),
                                bitrate(rec.bitrate_kbps.saturating_sub(2_000)),
                                bitrate(rec.bitrate_kbps + 2_000),
                                cx,
                            ),
                        )
                    }))
                    .child(row(
                        "Resolution",
                        Some("Smaller than the canvas is scaled down."),
                        chips("rec-height", heights, cx),
                    ))
                    .child(row_status(
                        "Range",
                        &colour_line,
                        "Canvas uses each canvas's range (Settings › Canvases). Full (0–255) keeps every \
                         shade for editing; players that assume limited show it washed out.",
                        chips("rec-range", ranges, cx),
                    ))
                    .when(cfg!(windows), |g| {
                        g.child(row(
                            "Hardware encoder",
                            Some("How Lightair drives the graphics card's encoder, for recordings, streams and exports. Its own (NVIDIA NVENC, AMD AMF, Intel oneVPL) sets it up fully and adds AV1; Media Foundation, Windows' own way to the same chip, if recordings fail. From the next recording on."),
                            interfaces,
                        ))
                    }),
            )
            .child(group("Audio").child(row("Quality", None, chips("rec-audio", audio, cx))))
            .child(self.multitrack_group(&rec, cx))
    }

    /// Track files: how the sound files of strips whose REC is lit are made (REC, in the
    /// mixer, decides which), audio only, and mixes inside the video.
    fn multitrack_group(&self, rec: &RecordingSettings, cx: &mut Context<Self>) -> Div {
        use lightair_model::MultitrackFormat;
        let set = |r: RecordingSettings| Command::SetRecordingSettings { settings: r };
        let only = rec.audio_only;
        // (the file settings are always offered: REC in the mixer decides whether there are files)
        let multi = true;
        let o = set(RecordingSettings { audio_only: !only, ..rec.clone() });
        let formats: Vec<(String, bool, bool, Command)> = [(MultitrackFormat::Pcm24, "24-bit"), (MultitrackFormat::Float32, "32-bit float")]
            .into_iter()
            .map(|(f, l)| (l.to_string(), rec.multitrack_format == f, multi || only, set(RecordingSettings { multitrack_format: f, ..rec.clone() })))
            .collect();
        let workspace = self.studio.read(cx).workspace().clone();
        let mixes: Vec<(String, bool, bool, Command)> = workspace
            .audio
            .mixes
            .iter()
            .take(5)
            .map(|m| {
                let on = rec.file_mixes.contains(&m.id);
                let mut file_mixes = rec.file_mixes.clone();
                if on {
                    file_mixes.retain(|x| *x != m.id);
                } else {
                    file_mixes.push(m.id);
                }
                (m.name.clone(), on, true, set(RecordingSettings { file_mixes, ..rec.clone() }))
            })
            .collect();
        group("Track files")
            .child(ui::motion::reveal("rec-mixes", 6., !mixes.is_empty(), || {
                row(
                    "Mixes in the video file",
                    Some("Extra audio tracks after the program (MOV or MKV keep them all)."),
                    chips("rec-file-mixes", mixes, cx),
                )
            }))
            .child(row(
                "Which strips",
                Some("Light REC on a strip in the mixer: its sound goes to a WAV file of its own beside the video, lined up to the sample. None lit: just the video. With Raw on, REC chooses which sounds are kept with the parts. Each strip's Bake (in its Inspector) decides whether the file is as heard or its clean input."),
                div(),
            ))
            .child(row(
                "Audio only",
                Some("Podcasts and music: the files of the strips whose REC is lit, and the master, no video. With Raw on, every part is kept too."),
                switch("rec-audio-only", only).on_click(cx.listener(move |this, _, _, cx| this.exec(o.clone(), cx))),
            ))
            .child(row(
                "Format",
                Some(match rec.multitrack_format {
                    MultitrackFormat::Pcm24 => "Opens in every editor and DAW.",
                    MultitrackFormat::Float32 => "Can't clip: for music.",
                }),
                chips("rec-multitrack-format", formats, cx),
            ))
    }

    fn streaming_page(&self, cx: &mut Context<Self>) -> Div {
        let workspace = self.studio.read(cx).workspace().clone();
        let kbps = workspace.outputs.stream_bitrate_kbps;
        let rc = workspace.outputs.reconnect;
        let set = |r: Reconnect| Command::SetReconnect { reconnect: r };
        let retries: Vec<(String, bool, bool, Command)> =
            [(0, "Off"), (5, "5 tries"), (20, "20 tries"), (100, "Keep trying")]
                .into_iter()
                .map(|(n, label)| (label.to_string(), rc.retries == n, true, set(Reconnect { retries: n, ..rc })))
                .collect();
        let delays: Vec<(String, bool, bool, Command)> = [2, 5, 10]
            .into_iter()
            .map(|d| (format!("{d} s"), rc.delay_s == d, rc.retries > 0, set(Reconnect { delay_s: d, ..rc })))
            .collect();
        let custom = workspace.outputs.destinations.iter().filter(|d| d.encoding.is_some()).count();
        let quality_tip = format!(
            "1080p60 wants 6–9 Mbps, 720p 3–5. {}",
            if custom > 0 {
                format!("{custom} destination{} use{} their own settings.", plural(custom), if custom == 1 { "s" } else { "" })
            } else {
                "Click a destination in Outputs to give it its own encoder, bitrate and size.".to_string()
            }
        );
        pages()
            .child(
                group_tip("Quality", quality_tip)
                    .child(row(
                        "Bitrate",
                        Some("For destinations on Automatic, capped at what each platform takes."),
                        stepper(
                            "stream-bitrate",
                            format!("{:.1} Mbps", kbps as f32 / 1000.0),
                            Command::SetStreamBitrate { kbps: kbps.saturating_sub(500).max(1_000) },
                            Command::SetStreamBitrate { kbps: (kbps + 500).min(51_000) },
                            cx,
                        ),
                    )),
            )
            .child(
                group("When the connection drops")
                    .child(row(
                        "Reconnect",
                        None,
                        chips("reconnect", retries, cx),
                    ))
                    .child(row("Between tries", None, chips("reconnect-delay", delays, cx))),
            )
            .child({
                use lightair_model::Dns;
                let now = self.prefs.dns.clone();
                let typed = match &now {
                    Dns::Custom(url) => url.clone(),
                    _ => String::new(),
                };
                let mut kinds = div().flex().gap_0p5().p_0p5().rounded(px(7.)).bg(tok::bg_panel());
                let choices = [Dns::System, Dns::Cloudflare, Dns::Google, Dns::Quad9, Dns::Mullvad, Dns::Custom(typed)];
                for (i, pick) in choices.into_iter().enumerate() {
                    let on = std::mem::discriminant(&now) == std::mem::discriminant(&pick);
                    kinds = kinds.child(
                        pref_chip(("dns", i), pick.label().to_string(), on)
                            .on_click(cx.listener(move |this, _, window, cx| this.set_dns(pick.clone(), window, cx))),
                    );
                }
                let custom = matches!(now, Dns::Custom(_));
                let input = self.dns_custom.clone();
                group_tip(
                    "DNS",
                    format!(
                        "Encrypted DNS finds a platform's servers even where the network blocks or changes their address. Streams, sign-ins and chat use it; a destination can choose its own (its Network rows). System: as this {} is set up.",
                        ui::MACHINE
                    ),
                )
                .child(row("Look up servers with", None, kinds))
                .child(ui::motion::reveal("settings-dns-custom", 6., custom, move || {
                    div()
                        .flex()
                        .items_center()
                        .gap_4()
                        .min_h(px(44.))
                        .px_3()
                        .py_2()
                        .rounded(px(8.))
                        .bg(tok::bg_raised())
                        .child(div().flex_none().w(px(120.)).text_size(px(13.)).child("Address"))
                        .children(input.map(|i| div().flex_1().min_w_0().child(Input::new(&i).small())))
                }))
            })
            .child({
                let on = !self.prefs.ndi_output.is_empty();
                group_tip("NDI", format!("Other apps and computers on your network see the program as an NDI source, with its sound (NDI Tools from ndi.video brings NDI). {}", lightair_host::ndi::TRADEMARK))
                    .child(row(
                        "Send the program over NDI",
                        Some(if on { "As “Lightair”" } else { "Off" }),
                        switch("ndi-out", on).on_click(cx.listener(move |this, _, _, cx| this.set_ndi_output(!on, cx))),
                    ))
            })
            .child({
                let on = self.prefs.rtsp_output;
                let address = on.then(|| RTSP_ADDRESS.get()).flatten();
                group_tip("RTSP", "Players on your network (VLC, a hardware decoder, a video wall) open the program by its address.")
                    .child(row(
                        "Serve the program over RTSP",
                        Some(address.as_deref().unwrap_or("Off")),
                        switch("rtsp-out", on).on_click(cx.listener(move |this, _, _, cx| this.set_rtsp_output(!on, cx))),
                    ))
            })
    }

    /// How platforms' servers are looked up, now and from now on (a custom provider: its address
    /// typed below the choice).
    pub(super) fn set_dns(&mut self, dns: lightair_model::Dns, window: &mut Window, cx: &mut Context<Self>) {
        if let lightair_model::Dns::Custom(url) = &dns
            && self.dns_custom.is_none()
        {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder("https://dns.example.com/dns-query"));
            let url = url.clone();
            input.update(cx, |i, cx| i.set_value(url, window, cx));
            cx.subscribe(&input, |this, input, ev: &gpui_kit::component::input::InputEvent, cx| {
                if matches!(ev, gpui_kit::component::input::InputEvent::Change) {
                    let url = input.read(cx).value().trim().to_string();
                    let dns = lightair_model::Dns::Custom(url);
                    lightair_live::dns::set_default(dns.clone());
                    this.set_pref(|p| p.dns = dns, cx);
                }
            })
            .detach();
            self.dns_custom = Some(input);
        }
        lightair_live::dns::set_default(dns.clone());
        self.set_pref(|p| p.dns = dns, cx);
    }

    /// Serves the program over RTSP (or stops), and keeps the choice.
    pub(super) fn set_rtsp_output(&mut self, on: bool, cx: &mut Context<Self>) {
        let engine = self.studio.read(cx).engine().clone();
        let encoders = engine.capabilities.encoders.clone();
        match engine.call(move |_| lightair_host::rtsp::set(on, &encoders)) {
            Ok(()) => {
                self.prefs.rtsp_output = on;
                let _ = crate::prefs::save_to(&crate::prefs::path(), &self.prefs);
            }
            Err(e) => self.studio.update(cx, |s, cx| {
                s.issue = Some(e.into());
                cx.notify();
            }),
        }
        cx.notify();
    }

    /// Sends the program over NDI (or stops), and keeps the choice.
    pub(super) fn set_ndi_output(&mut self, on: bool, cx: &mut Context<Self>) {
        let name = if on { "Lightair".to_string() } else { String::new() };
        let n = name.clone();
        let result = self.studio.read(cx).engine().call(move |_| lightair_host::ndi::set_output(&n));
        match result {
            Ok(()) => {
                self.prefs.ndi_output = name;
                let _ = crate::prefs::save_to(&crate::prefs::path(), &self.prefs);
            }
            Err(e) => self.studio.update(cx, |s, cx| {
                s.issue = Some(e.into());
                cx.notify();
            }),
        }
        cx.notify();
    }

    /// MIDI: controls learned from a device, each driving a fader, a mute, a scene, a pad or an
    /// action (`crate::midi_map`).
    fn midi_page(&self, cx: &mut Context<Self>) -> Div {
        use crate::midi_map::MidiTarget;
        let workspace = self.studio.read(cx).workspace().clone();
        let learning = self.midi_learn;
        let mut list = group_tip(
            "Controls",
            "Move a fader or press a button on your controller after Learn. Faders and buttons that light up follow Lightair back.",
        );
        let name_of = |t: MidiTarget| -> String {
            match t {
                MidiTarget::None => "Choose what it does…".into(),
                MidiTarget::Volume { track } => format!("Volume · {}", workspace.track(track).map_or("(gone)", |t| t.name.as_str())),
                MidiTarget::Mute { track } => format!("Mute · {}", workspace.track(track).map_or("(gone)", |t| t.name.as_str())),
                MidiTarget::Scene { scene } => format!("Scene · {}", workspace.scene(scene).map_or("(gone)", |s| s.name.as_str())),
                MidiTarget::Pad { pad } => format!("Pad · {}", workspace.show.pads.iter().find(|p| p.id == pad).map_or("(gone)", |p| p.name.as_str())),
                MidiTarget::Action { action } => action.label(),
            }
        };
        for (i, map) in self.prefs.midi_maps.iter().enumerate() {
            let me = cx.entity().downgrade();
            let w = workspace.clone();
            let picker = Button::new(("midi-target", i)).label(name_of(map.target)).max_w(px(240.)).small().outline().dropdown_menu(move |mut menu, _, _| {
                let set = |t: MidiTarget| {
                    let me = me.clone();
                    move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                        if let Some(me) = me.upgrade() {
                            me.update(cx, |this, cx| {
                                if let Some(m) = this.prefs.midi_maps.get_mut(i) {
                                    m.target = t;
                                }
                                this.midi_sent.remove(&i);
                                let _ = crate::prefs::save_to(&crate::prefs::path(), &this.prefs);
                                cx.notify();
                            });
                        }
                    }
                };
                for t in w.tracks.iter() {
                    menu = menu.item(gpui_kit::component::menu::PopupMenuItem::new(format!("Volume · {}", t.name)).on_click(set(MidiTarget::Volume { track: t.id })));
                }
                menu = menu.separator();
                for t in w.tracks.iter() {
                    menu = menu.item(gpui_kit::component::menu::PopupMenuItem::new(format!("Mute · {}", t.name)).on_click(set(MidiTarget::Mute { track: t.id })));
                }
                menu = menu.separator();
                for sc in w.scenes.iter() {
                    menu = menu.item(gpui_kit::component::menu::PopupMenuItem::new(format!("Scene · {}", sc.name)).on_click(set(MidiTarget::Scene { scene: sc.id })));
                }
                if !w.show.pads.is_empty() {
                    menu = menu.separator();
                }
                for p in w.show.pads.iter() {
                    menu = menu.item(gpui_kit::component::menu::PopupMenuItem::new(format!("Pad · {}", p.name)).on_click(set(MidiTarget::Pad { pad: p.id })));
                }
                menu = menu.separator();
                for a in crate::shortcuts::GlobalAction::ALL.iter().copied() {
                    menu = menu.item(gpui_kit::component::menu::PopupMenuItem::new(a.label()).on_click(set(MidiTarget::Action { action: a })));
                }
                menu
            });
            let remove = Button::new(("midi-remove", i)).icon(ui::icon("trash")).xsmall().ghost().on_click(cx.listener(move |this, _, _, cx| {
                if i < this.prefs.midi_maps.len() {
                    this.prefs.midi_maps.remove(i);
                    this.midi_sent.clear();
                    let _ = crate::prefs::save_to(&crate::prefs::path(), &this.prefs);
                    cx.notify();
                }
            }));
            list = list.child(row(&map.control(), None, div().flex().items_center().gap_1().child(picker).child(remove)));
        }
        let learn = Button::new("midi-learn")
            .label(if learning { "Move a control on your device…" } else { "Learn a control" })
            .icon(ui::icon(if learning { "radio" } else { "plus" }))
            .small()
            .outline()
            .on_click(cx.listener(|this, _, _, cx| {
                this.midi_learn = !this.midi_learn;
                cx.notify();
            }));
        if self.prefs.midi_maps.is_empty() {
            list = list.child(row("No controls yet", Some("Learn one, then choose what it does."), div()));
        }
        pages().child(list.child(div().flex().justify_end().pt_2().child(learn)))
    }

    fn clips_page(&self, cx: &mut Context<Self>) -> Div {
        let workspace = self.studio.read(cx).workspace().clone();
        let clips = workspace.outputs.clips.clone();
        let on = clips.enabled;
        let seconds: Vec<(String, bool, bool, Command)> = [15, 30, 60, 120, 300]
            .into_iter()
            .map(|s| {
                let settings = ClipSettings { seconds: s, ..clips.clone() };
                let label = if s >= 60 { format!("{} min", s / 60) } else { format!("{s} s") };
                (label, clips.seconds == s, true, Command::SetClipSettings { settings })
            })
            .collect();
        // a buffer for each canvas chosen (the Clip button saves them together)
        let targets = clips.targets(&workspace);
        let mut buffers = group_tip("Canvases", "Each canvas keeps its own buffer; the Clip button saves them all, a file each.");
        for (i, f) in workspace.canvases.iter().enumerate() {
            let on = targets.contains(&f.id);
            let (fid, c2, w2) = (f.id, clips.clone(), workspace.clone());
            buffers = buffers.child(row(
                &format!("{} {}×{}", f.name, f.width, f.height),
                None,
                switch(("clips-canvas", i), on).on_click(cx.listener(move |this, _, _, cx| {
                    let settings = c2.with_canvas(&w2, fid, !on);
                    this.exec(Command::SetClipSettings { settings }, cx);
                })),
            ));
        }
        pages().child(
            group("Clips")
                .child(row(
                    "Keep the last moments",
                    Some("The Clip button saves them as a file."),
                    switch("clips-on", on)
                        .on_click(cx.listener(move |this, _, _, cx| this.set_clips(|c| c.enabled = !on, cx))),
                ))
                .child(row("Length", None, chips("clips-length", seconds, cx)))
        )
        .when(workspace.canvases.len() > 1, |p| {
            p.child(buffers)
        })
    }

    fn canvases_page(&self, cx: &mut Context<Self>) -> Div {
        let workspace = self.studio.read(cx).workspace().clone();
        let primary = workspace.primary_canvas().id;
        let busy = lightair_host::outputs::runtime().any_stream_running()
            || lightair_host::outputs::runtime().any_recording_running();
        let mut list = group_tip("Canvases", "Each canvas is another shape of every scene (vertical for TikTok, say), recorded and streamed on its own.");
        for (i, f) in workspace.canvases.iter().enumerate() {
            let id = f.id;
            if let Some(edit) = self.canvas_edit.as_ref().filter(|e| e.id == id) {
                list = list.child(self.canvas_editor(f, edit, busy, cx));
                continue;
            }
            let detail = format!(
                "{}×{} · {} fps · {}",
                f.width,
                f.height,
                canvas_fps_label(f.fps_num, f.fps_den),
                workspace.canvas_colour(id).label()
            );
            let actions = div()
                .flex()
                .gap_1()
                .child(
                    Button::new(("edit-canvas", i))
                        .label("Edit")
                        .xsmall()
                        .outline()
                        .on_click(cx.listener(move |this, _, window, cx| this.edit_canvas(id, window, cx))),
                )
                .child(if id == primary {
                    div().px_2().text_size(px(11.)).text_color(tok::text_tertiary()).child("Main").into_any_element()
                } else {
                    Button::new(("remove-canvas", i))
                        .label("Remove")
                        .xsmall()
                        .ghost()
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.exec(Command::RemoveCanvas { canvas: id }, cx)),
                        )
                        .into_any_element()
                });
            list = list.child(row_line(&f.name, Some(&detail), actions));
        }
        let has = |w: u32, h: u32| workspace.canvases.iter().any(|f| f.width == w && f.height == h);
        let mut add = div().flex().flex_wrap().gap_1();
        for (i, f) in [Canvas::vertical(), Canvas::square(), Canvas::portrait()].into_iter().enumerate() {
            if has(f.width, f.height) {
                continue;
            }
            add = add.child(
                Button::new(("settings-add-canvas", i))
                    .label(format!("{} {}×{}", f.name, f.width, f.height))
                    .xsmall()
                    .outline()
                    .on_click(cx.listener(move |this, _, _, cx| this.add_canvas(f.clone(), cx))),
            );
        }
        pages()
            .child(list)
            .child(group("Add a canvas").child(div().px_3().py_2().child(add)))
    }

    /// A canvas's Colour section in its editor: colour space, range and matrix (applied with the
    /// rest of the edit; held while anything records or streams).
    fn canvas_colour_rows(
        &self,
        colour: lightair_model::CanvasColour,
        nits: &(Entity<SliderState>, Entity<SliderState>),
        busy: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        use lightair_model::{ColourMatrix, ColourRange, ColourSpace, DynamicRange};
        let hdr = colour.is_hdr();
        let me = cx.entity().downgrade();
        let set = move |f: Box<dyn Fn(&mut lightair_model::CanvasColour)>| {
            let me = me.clone();
            move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                let _ = me.update(cx, |this, cx| {
                    if let Some(e) = &mut this.canvas_edit {
                        f(&mut e.colour);
                    }
                    cx.notify();
                });
            }
        };
        let label = |t: &'static str| div().w(px(90.)).text_size(px(12.)).text_color(tok::text_secondary()).child(t);
        let line = |name: &'static str, control: AnyElement, tip: &'static str| {
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(label(name))
                .child(control)
                .child(ui::info(name, tip))
        };
        // the dynamic range: SDR, or HDR with PQ or HLG (which sets the space and the matrix)
        let mut dynamic = div().flex().gap_0p5().p_0p5().w(px(220.)).rounded(px(7.)).bg(tok::bg_panel());
        for (i, d) in DynamicRange::ALL.into_iter().enumerate() {
            let on = colour.dynamic_range == d;
            let eid = ElementId::from(("canvas-colour-dynamic", i));
            let (lit, moving) = chip_lit(&eid, on);
            dynamic = dynamic.child(
                div()
                    .id(eid)
                    .flex_1()
                    .h(px(24.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(5.))
                    .text_size(px(11.))
                    .bg(tok::bg_selected().opacity(lit))
                    .text_color(ui::motion::mix_color(tok::text_secondary(), tok::text(), lit))
                    .when(!on && !busy, |d| d.cursor_pointer().hover(|d| d.bg(tok::bg_raised())))
                    .when(busy, |d| d.opacity(0.5))
                    .child(d.label())
                    .child(ui::motion::ticking(moving))
                    .when(!busy && !on, |el| el.on_click(set(Box::new(move |c| c.dynamic_range = d)))),
            );
        }
        // HDR's SDR white and peak: a slider and the number in nits
        let nits_control = |state: &Entity<SliderState>, value: u16| {
            div()
                .flex()
                .items_center()
                .gap_2()
                .w(px(220.))
                .when(busy, |d| d.opacity(0.5))
                .child(div().flex_1().child(Slider::new(state).disabled(busy)))
                .child(
                    div()
                        .w(px(64.))
                        .text_right()
                        .text_size(px(11.))
                        .font_family(crate::ui::MONO)
                        .text_color(tok::text_secondary())
                        .child(format!("{value} nits")),
                )
                .into_any_element()
        };
        let white = nits_control(&nits.0, colour.sdr_white_nits);
        let peak = nits_control(&nits.1, colour.peak_nits);
        let s = set.clone();
        let space = Button::new("canvas-colour-space")
            .label(colour.space_label())
            .w(px(220.))
            .small()
            .outline()
            .dropdown_caret(true)
            .disabled(busy || hdr)
            .dropdown_menu(move |mut menu, _, _| {
                for sp in ColourSpace::ALL {
                    menu = menu.item(
                        PopupMenuItem::new(sp.label())
                            .checked(sp == colour.space)
                            .on_click(s(Box::new(move |c| c.space = sp))),
                    );
                }
                menu
            });
        let mut range = div().flex().gap_0p5().p_0p5().w(px(180.)).rounded(px(7.)).bg(tok::bg_panel());
        for (i, r) in [ColourRange::Limited, ColourRange::Full].into_iter().enumerate() {
            let on = colour.range == r;
            let eid = ElementId::from(("canvas-colour-range", i));
            let (lit, moving) = chip_lit(&eid, on);
            range = range.child(
                div()
                    .id(eid)
                    .flex_1()
                    .h(px(24.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(5.))
                    .text_size(px(11.))
                    .bg(tok::bg_selected().opacity(lit))
                    .text_color(ui::motion::mix_color(tok::text_secondary(), tok::text(), lit))
                    .when(!on && !busy, |d| d.cursor_pointer().hover(|d| d.bg(tok::bg_raised())))
                    .when(busy, |d| d.opacity(0.5))
                    .child(r.label())
                    .child(ui::motion::ticking(moving))
                    .when(!busy && !on, |d| d.on_click(set(Box::new(move |c| c.range = r)))),
            );
        }
        let auto = lightair_model::CanvasColour { matrix: None, ..colour }.matrix().label();
        let s = set.clone();
        let matrix = Button::new("canvas-colour-matrix")
            .label(match colour.matrix {
                Some(m) => SharedString::from(m.label()),
                None => SharedString::from(format!("Auto · {auto}")),
            })
            .w(px(220.))
            .small()
            .outline()
            .dropdown_caret(true)
            .disabled(busy)
            .dropdown_menu(move |mut menu, _, _| {
                menu = menu.item(
                    PopupMenuItem::new(format!("Auto · {auto}"))
                        .checked(colour.matrix.is_none())
                        .on_click(s(Box::new(|c| c.matrix = None))),
                );
                for m in ColourMatrix::ALL {
                    menu = menu.item(
                        PopupMenuItem::new(m.label())
                            .checked(colour.matrix == Some(m))
                            .on_click(s(Box::new(move |c| c.matrix = Some(m)))),
                    );
                }
                menu
            });
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .pt_1()
                    .text_size(px(11.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(tok::text_tertiary())
                    .child("COLOUR"),
            )
            .child(line(
                "Dynamic range",
                dynamic.into_any_element(),
                "SDR is what screens and platforms expect today. HDR10 (PQ) and HLG carry brighter \
                 highlights and more colour for HDR displays and platforms that take HDR; everything \
                 else gets a tone-mapped SDR copy.",
            ))
            .child(ui::motion::reveal("canvas-sdr-white", 8., hdr, || {
                line(
                    "SDR white",
                    white,
                    "How bright an SDR source (a webcam, a window, an image) shows inside this HDR \
                     canvas. 203 nits is the broadcast standard; raise it if SDR sources look dim \
                     next to HDR ones.",
                )
            }))
            .child(ui::motion::reveal("canvas-peak", 8., hdr, || {
                line(
                    "Peak",
                    peak,
                    "The brightest highlight this canvas is mastered for, written to recordings and \
                     streams as HDR metadata. HDR sources brighter than this are tone-mapped down to \
                     it; 1,000 nits suits most displays and platforms.",
                )
            }))
            .child(line(
                "Colour space",
                space.into_any_element(),
                if hdr {
                    "HDR canvases are mixed in Rec.2020 with the curve of their mode. Change the mode \
                     to change it."
                } else {
                    "The colours this canvas's outputs carry. sRGB (the default) is how Lightair draws: \
                     players show recordings as you see them here. Rec.709 is the broadcast standard \
                     editing apps expect. Display P3 tags recordings for Apple's wide-colour displays. \
                     Streams and the virtual camera always go out as Rec.709."
                },
            ))
            .child(line(
                "Range",
                range.into_any_element(),
                "Limited (16–235) is what video uses and what every platform expects. Full (0–255) \
                 is for recordings you will edit and for screens that show it.",
            ))
            .child(line(
                "Matrix",
                matrix.into_any_element(),
                "How colour is packed into recordings. Auto follows the colour space.",
            ))
    }

    /// Editing one canvas: name, size (presets for its shape, or typed), frame rate.
    fn canvas_editor(&self, f: &Canvas, edit: &CanvasEdit, busy: bool, cx: &mut Context<Self>) -> Div {
        let vertical = f.height > f.width;
        let square = f.height == f.width;
        let presets: &[(u32, u32)] = if square {
            &[(1080, 1080), (720, 720), (1440, 1440)]
        } else if vertical {
            &[(1080, 1920), (720, 1280), (1440, 2560), (2160, 3840)]
        } else {
            &[(1920, 1080), (1280, 720), (2560, 1440), (3840, 2160)]
        };
        let (fw, fh) = (edit.width.clone(), edit.height.clone());
        let mut sizes = div().flex().flex_wrap().gap_1();
        for (i, (w, h)) in presets.iter().copied().enumerate() {
            let (fw, fh) = (fw.clone(), fh.clone());
            sizes =
                sizes.child(Button::new(("canvas-preset", i)).label(format!("{w}×{h}")).xsmall().outline().on_click(
                    cx.listener(move |_, _, window, cx| {
                        fw.update(cx, |i, cx| i.set_value(w.to_string(), window, cx));
                        fh.update(cx, |i, cx| i.set_value(h.to_string(), window, cx));
                    }),
                ));
        }
        // a rate the list doesn't hold (set by a script or an older project) shows first, as it is
        let mut offered = CANVAS_RATES.to_vec();
        if !offered.contains(&edit.fps) {
            offered.insert(0, edit.fps);
        }
        // five to a row, so the rates fall in even rows whatever the width
        let mut rates = div().flex().flex_col().flex_1().gap_0p5().p_0p5().rounded(px(7.)).bg(tok::bg_panel());
        for (n, chunk) in offered.chunks(5).enumerate() {
            let mut line = div().flex().gap_0p5();
            for (j, r) in chunk.iter().copied().enumerate() {
                let on = edit.fps == r;
                line = line.child(
                    div()
                        .id(("canvas-fps", n * 5 + j))
                        .flex_1()
                        .min_w_0()
                        .h(px(24.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(5.))
                        .text_size(px(11.))
                        .cursor_pointer()
                        .when(on, |d| d.bg(tok::bg_selected()).text_color(tok::text()))
                        .when(!on, |d| d.text_color(tok::text_secondary()).hover(|d| d.bg(tok::bg_raised())))
                        .child(canvas_fps_label(r.0, r.1))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(e) = &mut this.canvas_edit {
                                e.fps = r;
                            }
                            cx.notify();
                        })),
                );
            }
            // (a short last row keeps its chips the width of the others')
            for _ in chunk.len()..5 {
                line = line.child(div().flex_1().min_w_0());
            }
            rates = rates.child(line);
        }
        let label = |t: &'static str| div().w(px(90.)).text_size(px(12.)).text_color(tok::text_secondary()).child(t);
        div()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .rounded(px(8.))
            .bg(tok::bg_raised())
            .border_1()
            .border_color(tok::border_strong())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(label("Name"))
                    .child(div().flex_1().child(Input::new(&edit.name).small())),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(label("Size"))
                    .child(div().w(px(80.)).child(Input::new(&edit.width).small()))
                    .child("×")
                    .child(div().w(px(80.)).child(Input::new(&edit.height).small()))
                    .child(div().text_size(px(11.)).text_color(tok::text_tertiary()).child("pixels")),
            )
            .child(div().flex().items_center().gap_2().child(div().w(px(90.))).child(sizes))
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap_2()
                    .child(
                        div().w(px(90.)).h(px(24.)).flex().items_center().gap_1().child(
                            div().text_size(px(12.)).text_color(tok::text_secondary()).child("Frame rate"),
                        ).child(ui::info(
                            "canvas-fps-info",
                            "23.976, 29.97 and 59.94 are the broadcast rates: 24, 30 and 60 slowed by 0.1 %. Use them to match cameras and TV delivery.",
                        )),
                    )
                    .child(rates),
            )
            .child(self.canvas_colour_rows(edit.colour, &edit.nits, busy, cx))
            .when(busy, |d| {
                d.child(
                    div()
                        .text_size(px(11.))
                        .text_color(tok::warn())
                        .child("Stop recording and streaming to change a canvas."),
                )
            })
            .when_some(edit.error.clone(), |d, e| d.child(div().text_size(px(11.)).text_color(tok::error()).child(e)))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        Button::new("canvas-apply")
                            .label("Apply")
                            .small()
                            .primary()
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, _, cx| this.apply_canvas_edit(cx))),
                    )
                    .child(Button::new("canvas-cancel").label("Cancel").small().ghost().on_click(cx.listener(
                        |this, _, _, cx| {
                            this.canvas_edit = None;
                            cx.notify();
                        },
                    ))),
            )
    }

    fn set_remote(&mut self, f: impl FnOnce(&mut crate::prefs::RemoteApi), cx: &mut Context<Self>) {
        self.set_pref(|p| f(&mut p.remote), cx);
        self.sync_remote(cx);
    }

    fn permissions_page(&self, cx: &mut Context<Self>) -> Div {
        use crate::permissions::State;
        // looked at again every second while this page is open (an answer in System Settings
        // shows without coming back), drawn again only when one changed
        if !search::listing() && !self.permissions_watch.get() {
            self.permissions_watch.set(true);
            cx.spawn(async move |this, cx| {
                let states = || crate::permissions::all().into_iter().map(|p| p.state).collect::<Vec<_>>();
                let mut shown = states();
                loop {
                    cx.background_executor().timer(std::time::Duration::from_secs(1)).await;
                    let open = this
                        .update(cx, |this, cx| {
                            let open = this.settings_open && this.settings_page == Page::Permissions;
                            if open {
                                let now = states();
                                if now != shown {
                                    shown = now;
                                    cx.notify();
                                }
                            } else {
                                this.permissions_watch.set(false);
                            }
                            open
                        })
                        .unwrap_or(false);
                    if !open {
                        break;
                    }
                }
            })
            .detach();
        }
        let mut list = group_tip(
            "What Lightair needs",
            if cfg!(windows) {
                "Windows has a switch for desktop apps under each of these in Settings › Privacy & security: with it off, a camera shows black and a microphone stays silent."
            } else {
                "After allowing screen recording or input monitoring in System Settings, macOS may ask to quit and reopen Lightair before it takes effect."
            },
        );
        for p in crate::permissions::all() {
            let (text, colour) = match p.state {
                State::Allowed => ("Allowed", tok::ok()),
                State::NotAsked => ("Not asked yet", tok::warn()),
                State::Denied => ("Not allowed", tok::error()),
                State::AskedOnUse => ("Asked on first use", tok::text_tertiary()),
                State::NotNow => ("Checked while the app is open", tok::text_tertiary()),
            };
            let key = p.key;
            let control = div()
                .flex()
                .items_center()
                .gap_2()
                .child(div().flex().items_center().gap_1().child(div().size(px(7.)).rounded_full().bg(colour)).child(div().text_size(px(12.)).text_color(colour).child(text)))
                .when(p.state != State::Allowed, |d| {
                    let label = if p.state == State::NotAsked { "Allow…" } else { "Open Settings" };
                    d.child(Button::new(SharedString::from(format!("perm-{key}"))).label(label).xsmall().outline().on_click(move |_, _, _| {
                        if label == "Allow…" {
                            crate::permissions::ask(key)
                        } else {
                            crate::permissions::open_settings(key)
                        }
                    }))
                });
            list = list.child(row(p.name, Some(p.why), control));
        }
        pages().child(list)
    }

    fn connections_page(&self, cx: &mut Context<Self>) -> Div {
        let status = self.studio.read(cx).chat.status();
        let mut tips = group_tip(
            "Tips and donations",
            "Copy the token from the service's own dashboard, then choose Paste token: Lightair keeps it in the system's credential store and never shows it. Tips arrive like any other event, in Activity, alert boxes, goals and automations.",
        );
        for (service, name, hint) in super::connections::SERVICES {
            let channel = lightair_live::Channel { platform: (*service).into(), channel: "tips".into() };
            let connected = self.studio.read(cx).services.iter().any(|c| c.platform == *service);
            let (text, colour) = match (connected, status.get(&channel)) {
                (false, _) => ("Not connected".to_string(), tok::text_tertiary()),
                (true, Some(lightair_live::Status::Connected)) => ("Connected".into(), tok::ok()),
                (true, Some(lightair_live::Status::Error { message })) => (message.clone(), tok::error()),
                (true, _) => ("Connecting…".into(), tok::warn()),
            };
            let s = *service;
            let control = div()
                .flex()
                .items_center()
                .gap_1()
                .child(Button::new(SharedString::from(format!("connect-{s}"))).label(if connected { "Paste new token" } else { "Paste token" }).xsmall().outline().on_click(
                    cx.listener(move |this, _, _, cx| this.paste_connection(s, cx)),
                ))
                .when(connected, |d| {
                    d.child(Button::new(SharedString::from(format!("disconnect-{s}"))).label("Disconnect").xsmall().ghost().on_click(cx.listener(
                        move |this, _, _, cx| this.disconnect(s, cx),
                    )))
                });
            tips = tips.child(row_status(name, &text, hint, control).text_color(colour));
        }
        // Ko-fi: its own stream alerts page, read on this computer
        let kofi_set = lightair_live::donations::has_token("kofi");
        let kofi_channel = lightair_live::Channel { platform: "kofi".into(), channel: "tips".into() };
        let kofi_status = match status.get(&kofi_channel) {
            Some(lightair_live::Status::Connected) => "Connected".to_string(),
            Some(lightair_live::Status::Error { message }) => message.clone(),
            _ if !kofi_set => "Not connected".into(),
            _ => "Connecting…".into(),
        };
        tips = tips.child(row_status(
            "Ko-fi",
            &kofi_status,
            "Its link: ko-fi.com › Stream Alerts › Copy the link (the one for OBS); no server or webhook needed. Ko-fi tips, memberships and shop orders show in Activity and alerts.",
            div()
                .flex()
                .items_center()
                .gap_1()
                .child(Button::new("kofi-link").label(if kofi_set { "Paste new link" } else { "Paste stream alerts link" }).xsmall().outline().on_click(cx.listener(|this, _, _, cx| this.paste_kofi_link(cx))))
                .when(kofi_set, |d| d.child(Button::new("kofi-forget").label("Disconnect").xsmall().ghost().on_click(cx.listener(|this, _, _, cx| this.disconnect("kofi", cx))))),
        ));
        let heart = self.heart_rate.is_some();
        let bpm = self.studio.read(cx).widgets.as_ref().map(|w| w.data("heart_rate")).filter(|v| !v.is_null());
        let devices = group("Devices").child(row_status(
            "Heart rate (Pulsoid)",
            &match (heart, bpm) {
                (true, Some(b)) => format!("Connected: {b} BPM"),
                (true, None) => "Connected, waiting for a reading (is the sensor on?)".to_string(),
                _ => "Not connected".to_string(),
            },
            "Its token: pulsoid.net › Keys › Create new key (heart rate, read). Then add Widgets › Heart rate; automations read {{ vars.heart_rate }}.",
            div()
                .flex()
                .items_center()
                .gap_1()
                .child(Button::new("pulsoid-paste").label(if heart { "Paste new token" } else { "Paste token" }).xsmall().outline().on_click(cx.listener(|this, _, _, cx| this.paste_pulsoid(cx))))
                .when(heart, |d| d.child(Button::new("pulsoid-forget").label("Disconnect").xsmall().ghost().on_click(cx.listener(|this, _, _, cx| this.forget_pulsoid(cx))))),
        ));
        let hue = HUE_BRIDGE.get();
        let pairing = self.hue_note.as_deref().is_some_and(|n| n.ends_with('…'));
        let devices = devices.child(row_status(
            "Philips Hue",
            &match (&self.hue_note, &hue) {
                (Some(n), _) => n.clone(),
                (None, Some((a, _))) => format!("Paired with the bridge at {a}"),
                _ => "Not paired".to_string(),
            },
            "Pair finds the bridge on this network, then asks you to press its button. Automations: Add step › Philips Hue light.",
            div()
                .flex()
                .items_center()
                .gap_1()
                .child(Button::new("hue-pair").label(if hue.is_some() { "Pair again" } else { "Pair" }).xsmall().outline().disabled(pairing).on_click(cx.listener(|this, _, _, cx| this.pair_hue(None, cx))))
                .child(Button::new("hue-paste").label("Paste address").xsmall().ghost().disabled(pairing).on_click(cx.listener(|this, _, _, cx| this.paste_hue_address(cx))))
                .when(hue.is_some(), |d| d.child(Button::new("hue-forget").label("Forget").xsmall().ghost().on_click(cx.listener(|this, _, _, cx| this.forget_hue(cx))))),
        ));
        let mut official = group("Official sign-in");
        for (provider, name, does) in [
            ("youtube", "YouTube", "title, description and category; chat; bans and timeouts; your Private and Unlisted streams"),
            ("twitch", "Twitch", "title and category; chat; delete, timeouts and bans"),
            ("kick", "Kick", "title and category; chat; timeouts and bans"),
            ("x", "X", "going live with your title when you stream, ending it after; chat (X's approval needed)"),
        ] {
            let account = crate::sign_in::account_name(provider);
            let available = lightair_live::oauth::available(provider);
            let note = self.sign_ins.read(cx).note(provider).cloned();
            let busy = matches!(note, Some(crate::sign_in::Note::Waiting(_)));
            let status = match (note, &account, available) {
                (Some(crate::sign_in::Note::Waiting(n)), _, _) => n,
                (Some(crate::sign_in::Note::Failed(e)), None, _) => crate::sign_in::reason(&e),
                (_, Some(who), _) => format!("Signed in as {who}"),
                (_, None, true) => "Not signed in".to_string(),
                (_, None, false) => "Not in this copy of Lightair".to_string(),
            };
            let tip = if available {
                format!("Signed in, as with OBS, Lightair uses {name}'s own API for {does}.")
            } else {
                format!("This copy of Lightair was built without its {name} app (docs/official-apis.md); the signed-in pages are used instead.")
            };
            official = official.child(row_status(
                name,
                &status,
                &tip,
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .when(account.is_none(), |d| {
                        d.child(Button::new(SharedString::from(format!("oauth-in-{provider}"))).label("Sign in").xsmall().outline().disabled(!available || busy).on_click(cx.listener(
                            move |this, _, _, cx| this.sign_ins.update(cx, |s, cx| s.start(provider, cx)),
                        )))
                    })
                    .when(account.is_some(), |d| {
                        d.child(Button::new(SharedString::from(format!("oauth-out-{provider}"))).label("Sign out").xsmall().ghost().on_click(cx.listener(
                            move |this, _, _, cx| this.sign_ins.update(cx, |s, cx| s.sign_out(provider, cx)),
                        )))
                    }),
            ));
        }
        pages().child(official).child(tips).child(devices).child(self.ai_subscriptions_group(cx)).child(self.ai_keys_group(cx))
    }

    fn remote_page(&self, cx: &mut Context<Self>) -> Div {
        let r = self.prefs.remote;
        let server = self.remote.running();
        let port = server.map_or(r.port, |s| s.addr().port());
        let host = if r.lan { crate::slow::LOCAL_IP.get().unwrap_or_else(|| "this-mac".into()) } else { "127.0.0.1".into() };
        let asks = r.require_password || r.lan;
        let status = match (&self.remote.error, server) {
            (Some(e), _) => e.clone(),
            (None, Some(s)) => {
                let n = s.clients().len();
                let who = match (r.lan, cfg!(windows)) {
                    (true, true) => "this PC and your network",
                    (false, true) => "this PC only",
                    (true, false) => "this Mac and your network",
                    (false, false) => "this Mac only",
                };
                format!("On, for {who} · {n} client{} connected", plural(n))
            }
            (None, None) => "Off".into(),
        };
        let copy = |id: &'static str, text: String| {
            ui::icon_button(id, "copy", tok::text_secondary())
                .on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(text.clone())))
                .into_any_element()
        };
        let mut page = pages().child(
            group("Remote API")
                .child(row_line(
                    "Let other apps control Lightair",
                    Some(status.as_str()),
                    switch("remote-on", r.enabled)
                        .on_click(cx.listener(move |this, _, _, cx| this.set_remote(|p| p.enabled = !r.enabled, cx))),
                ))
                .child(row(
                    "Port",
                    Some("4455 is where OBS tools look."),
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(Button::new("remote-port-down").icon(ui::icon("minus")).xsmall().ghost().on_click(cx.listener(
                            move |this, _, _, cx| this.set_remote(|p| p.port = p.port.saturating_sub(1).max(1024), cx),
                        )))
                        .child(div().w(px(56.)).text_center().text_size(px(12.)).font_family(crate::ui::MONO).child(r.port.to_string()))
                        .child(Button::new("remote-port-up").icon(ui::icon("plus")).xsmall().ghost().on_click(cx.listener(
                            move |this, _, _, cx| this.set_remote(|p| p.port = p.port.saturating_add(1), cx),
                        ))),
                ))
                .child(row(
                    "Other devices on your network",
                    Some("Phones, tablets, Stream Decks on other computers. Always asks for the password."),
                    switch("remote-lan", r.lan)
                        .on_click(cx.listener(move |this, _, _, cx| this.set_remote(|p| p.lan = !r.lan, cx))),
                ))
                .child(row(
                    "Ask for the password",
                    Some(if r.lan { "Always, while other devices may connect." } else if cfg!(windows) { "Apps on this PC must send it too." } else { "Apps on this Mac must send it too." }),
                    switch("remote-password-on", asks).on_click(cx.listener(move |this, _, _, cx| {
                        if !r.lan {
                            this.set_remote(|p| p.require_password = !r.require_password, cx)
                        }
                    })),
                ))
                .child(row(
                    "AI agents may go live without asking",
                    Some(if r.agents_on_air {
                        "Agents connected over MCP (Claude Code, Codex, …) can go live, end the stream, start and stop destinations, switch scenes while live and remove scenes on their own."
                    } else {
                        "Lightair asks you first when an agent connected over MCP wants to go live, end the stream, start or stop a destination, switch scenes while live or remove a scene."
                    }),
                    switch("remote-agents-on-air", r.agents_on_air)
                        .on_click(cx.listener(move |this, _, _, cx| this.set_remote(|p| p.agents_on_air = !r.agents_on_air, cx))),
                )),
        );
        if asks {
            if self.remote.password.is_none() {
                let this = cx.entity().downgrade();
                cx.defer(move |cx| {
                    let _ = this.update(cx, |this, cx| this.read_remote_password(false, cx));
                });
            }
            let password = self.remote.password.clone().flatten().unwrap_or_default();
            let shown = if self.remote.show_password { password.clone() } else { "•".repeat(12) };
            let show = self.remote.show_password;
            page = page.child(
                group("Password").child(row(
                    &shown,
                    Some(if cfg!(windows) { "Kept in Windows Credential Manager." } else { "Kept in the Keychain." }),
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(ui::icon_button("remote-show", if show { "eye-off" } else { "eye" }, tok::text_secondary()).on_click(
                            cx.listener(move |this, _, _, cx| {
                                this.remote.show_password = !show;
                                cx.notify();
                            }),
                        ))
                        .child(copy("remote-copy-password", password))
                        .child(Button::new("remote-new-password").label("New").xsmall().ghost().on_click(cx.listener(
                            |this, _, _, cx| this.read_remote_password(true, cx),
                        ))),
                )),
            );
        }
        let exe = this_exe();
        let agent = format!("claude mcp add lightair -- \"{exe}\" mcp");
        let obs = format!("ws://{host}:{port}");
        let mcp_url = format!("http://{host}:{port}/mcp");
        let rpc = format!("ws://{host}:{port}/rpc");
        // Elgato's app, and the plugin packed into Lightair (macOS: in its Resources; Windows:
        // beside lightair.exe)
        let (deck_app, deck_plugin) = STREAM_DECK.get();
        let deck_note = match (deck_app, &deck_plugin) {
            (false, _) => "Lightair's plugin: keys for scenes, going live, recording, clips, automations and mute, lit with what's on. Install Elgato's Stream Deck app first.".to_string(),
            (true, None) => "This copy of Lightair has no plugin to install (it's packed into the app when built).".to_string(),
            (true, Some(_)) => format!("Keys for scenes, going live, recording, clips, automations and mute, lit with what's on. Its key settings take this port ({port}){}.", if asks { " and the password" } else { "" }),
        };
        page.child(self.phones_group(cx)).child(
            group_tip("Connect", "Agents and tools change the workspace like you do: every change can be undone, named after who made it.")
                .child(row(
                    "Stream Deck",
                    Some(&deck_note),
                    Button::new("remote-stream-deck").label("Install plugin").xsmall().outline().disabled(!deck_app || deck_plugin.is_none()).on_click(move |_, _, _| {
                        if let Some(p) = &deck_plugin {
                            // Stream Deck installs a .streamDeckPlugin it's given (Explorer
                            // opens a file with the app it belongs to)
                            let opener = if cfg!(windows) { "explorer.exe" } else { "/usr/bin/open" };
                            let _ = std::process::Command::new(opener).arg(p).spawn();
                        }
                    }),
                ))
                .child(row_line("AI agents (MCP)", Some(&agent), copy("remote-copy-agent", agent.clone())))
                .child(row_line("MCP over HTTP", Some(&format!("{mcp_url} · Authorization: Bearer <password>")), copy("remote-copy-mcp", mcp_url.clone())))
                .child(row_line("OBS tools (obs-websocket 5)", Some(&obs), copy("remote-copy-obs", obs.clone())))
                .child(row_line("Lightair JSON-RPC", Some(&rpc), copy("remote-copy-rpc", rpc.clone()))),
        )
        .child(self.control_groups(cx))
    }

    fn about_page(&self, cx: &mut Context<Self>) -> Div {
        let studio = self.studio.read(cx);
        let folders = [
            ("Workspace", studio.workspace_dir()),
            ("Recordings", Some(studio.recording_folder())),
            ("Preferences", crate::prefs::path().parent().map(|p| p.to_path_buf())),
        ];
        let mut where_ = group("Where things are");
        for (i, (label, dir)) in folders.into_iter().enumerate() {
            let shown = dir.as_ref().map(|d| d.to_string_lossy().into_owned());
            where_ = where_.child(row(label, shown.as_deref(), reveal_button(("reveal", i), dir)));
        }
        pages()
            .child(group("Lightair").child(row("Version", None, value(env!("CARGO_PKG_VERSION")))))
            .child(where_)
            .child(self.updates_group(cx))
            .child(licences_group())
    }

    /// Whether Lightair is live or recording (a stream, a recording, a recording's parts, the virtual
    /// camera on): an update never installs then, only once Lightair quits.
    fn live_or_recording(&self, cx: &App) -> bool {
        use lightair_host::outputs::{OutputKey, runtime};
        let studio = self.studio.read(cx);
        studio.is_recording()
            || studio.is_taking()
            || runtime().any_stream_running()
            || runtime().get(OutputKey::VirtualCamera).state.is_running()
    }

    /// Settings › About › Updates: the newest release, checked and installed from here. While
    /// Lightair is live or recording, it's staged and installs when Lightair quits.
    fn updates_group(&self, cx: &mut Context<Self>) -> Div {
        use crate::updater::{self, State};
        #[derive(Clone, Copy)]
        enum Do {
            Check,
            /// download and stage it; then restart into it, unless Lightair was live or recording
            Install {
                restart: bool,
            },
            Restart,
        }
        if !updater::enabled() {
            return group("Updates").child(row(
                "This build doesn't update itself",
                Some("Development builds don't; releases from GitHub do."),
                div(),
            ));
        }
        let auto = self.prefs.check_updates;
        let state = updater::state();
        let busy = self.live_or_recording(cx);
        let (text, action): (String, Option<(&'static str, Do)>) = match &state {
            State::Idle => ("Not checked yet".into(), Some(("Check now", Do::Check))),
            State::Checking => ("Looking…".into(), None),
            State::UpToDate => {
                (format!("Lightair {} is the newest", env!("CARGO_PKG_VERSION")), Some(("Check now", Do::Check)))
            }
            State::Available(r) => (
                format!(
                    "Lightair {} is out{}",
                    r.version,
                    if r.notes.is_empty() {
                        String::new()
                    } else {
                        format!(": {}", r.notes.lines().next().unwrap_or(""))
                    }
                ),
                Some(if busy {
                    ("Install on quit", Do::Install { restart: false })
                } else {
                    ("Install and restart", Do::Install { restart: true })
                }),
            ),
            State::Downloading(v) => (format!("Downloading Lightair {v}…"), None),
            State::Ready(v) => {
                (format!("Lightair {v} installs when Lightair quits"), (!busy).then_some(("Restart now", Do::Restart)))
            }
            State::Installing => ("Restarting into the new version…".into(), None),
            State::Failed(e) => (format!("Couldn't update: {e}"), Some(("Check now", Do::Check))),
        };
        // while it works, look again shortly (one look at a time: this runs on every draw)
        static LOOKING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if matches!(state, State::Checking | State::Downloading(_)) && !search::listing() && !LOOKING.swap(true, std::sync::atomic::Ordering::Relaxed) {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(std::time::Duration::from_millis(500)).await;
                LOOKING.store(false, std::sync::atomic::Ordering::Relaxed);
                let _ = this.update(cx, |_, cx| cx.notify());
            })
            .detach();
        }
        let page = match &state {
            State::Available(r) if !r.page.is_empty() => Some(r.page.clone()),
            _ => None,
        };
        group("Updates")
            .child(row(
                "Lightair",
                Some(&text),
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .when_some(page, |d, url| {
                        d.child(
                            Button::new("update-notes")
                                .label("What's new")
                                .xsmall()
                                .ghost()
                                .on_click(move |_, _, cx| cx.open_url(&url)),
                        )
                    })
                    .when_some(action, |d, (label, what)| {
                        d.child(Button::new("update-action").label(label).xsmall().outline().on_click(cx.listener(
                            move |this, _, _, cx| {
                                match what {
                                    Do::Check => updater::check(),
                                    // never while live or recording: it stays staged until Lightair quits
                                    Do::Restart if !this.live_or_recording(cx) => {
                                        updater::restart_after();
                                        cx.quit();
                                    }
                                    Do::Restart => {}
                                    // download and check in the background; restart into it once it's
                                    // staged, if Lightair still isn't live or recording
                                    Do::Install { restart } => {
                                        cx.spawn(async move |this, cx| {
                                            let r = cx.background_executor().spawn(async { updater::install() }).await;
                                            let _ = this.update(cx, |this, cx| {
                                                if r.is_ok() && restart && !this.live_or_recording(cx) {
                                                    updater::restart_after();
                                                    cx.quit();
                                                } else {
                                                    cx.notify();
                                                }
                                            });
                                        })
                                        .detach();
                                    }
                                }
                                cx.notify();
                            },
                        )))
                    }),
            ))
            .child(row(
                "Check for updates automatically",
                Some("At launch and every few hours, from Lightair's releases on GitHub."),
                switch("update-auto", auto).on_click(cx.listener(move |this, _, _, cx| this.set_pref(|p| p.check_updates = !auto, cx))),
            ))
            .child(row("Updates from", Some("Beta gets each new version first; Stable only finished ones."), {
                let beta = updater::beta();
                let mut channels = div().flex().gap_0p5().p_0p5().rounded(px(7.)).bg(tok::bg_panel());
                for (i, (on, label)) in [(false, "Stable"), (true, "Beta")].into_iter().enumerate() {
                    channels = channels.child(pref_chip(("update-channel", i), label.into(), beta == on).on_click(
                        cx.listener(move |this, _, _, cx| {
                            if updater::beta() != on {
                                updater::set_beta(on);
                                this.set_pref(|p| p.beta_updates = Some(on), cx);
                                updater::check();
                            }
                        }),
                    ));
                }
                channels
            }))
    }
}

// ---------------------------------------------------------------- building blocks

fn pages() -> Div {
    div().flex().flex_col().gap_5().pt_1()
}

/// A titled card of rows whose help is behind an ⓘ on its title (docs/ui-sweep.md: a control
/// shows its label and value; explanations go in a tooltip).
pub(super) fn group_tip(title: &str, tip: impl Into<SharedString>) -> Div {
    if let Some(found) = search::group(title) {
        return found;
    }
    div().flex().flex_col().gap_1p5().child(
        div()
            .flex()
            .items_center()
            .gap_1()
            .child(div().text_size(px(11.)).font_weight(FontWeight::SEMIBOLD).text_color(tok::text_tertiary()).child(title.to_uppercase()))
            .child(ui::info(SharedString::from(format!("group-tip-{title}")), tip)),
    )
}

/// A titled card of rows.
pub(super) fn group(title: &str) -> Div {
    if let Some(found) = search::group(title) {
        return found;
    }
    div().flex().flex_col().gap_1p5().child(
        div()
            .text_size(px(11.))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(tok::text_tertiary())
            .child(title.to_uppercase()),
    )
}

/// A setting's box: marked while a search matches it, left out of search results it doesn't
/// match. (The 1 px border is always there, so the mark moves nothing.)
fn row_box(hit: &search::RowHit) -> Div {
    div()
        .flex()
        .items_center()
        .gap_4()
        .min_h(px(44.))
        .px(px(11.))
        .py(px(7.))
        .rounded(px(8.))
        .border_1()
        .border_color(if hit.marked { tok::border_strong() } else { gpui_kit::transparent_black() })
        .bg(if hit.marked { tok::bg_selected() } else { tok::bg_raised() })
        .when(hit.hidden, |d| d.hidden())
        .relative()
        .children(search::scroll_here(hit))
}

/// A setting: its name on the left (what it does behind an ⓘ), its control on the right.
pub(super) fn row(label: &str, detail: Option<&str>, control: impl IntoElement) -> Div {
    let hit = search::row(label, detail);
    row_box(&hit)
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .min_w_0()
                        .child(div().min_w_0().truncate().text_size(px(13.)).child(search::name(label, &hit)))
                        .children(detail.map(|d| ui::info(SharedString::from(format!("row-tip-{label}")), d.to_string()))),
                )
                .children(search::line(&hit)),
        )
        .child(div().flex_none().child(control))
}

/// A setting with a short state under its name ("Connected", "Not connected") and how to set it
/// up behind an ⓘ.
pub(super) fn row_status(label: &str, status: &str, tip: &str, control: impl IntoElement) -> Div {
    let hit = search::row(label, Some(tip));
    row_box(&hit)
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(div().min_w_0().truncate().text_size(px(13.)).child(search::name(label, &hit)))
                        .child(ui::info(SharedString::from(format!("row-tip-{label}")), tip.to_string())),
                )
                .child(div().text_size(px(11.)).text_color(tok::text_tertiary()).child(status.to_string()))
                .children(search::line(&hit)),
        )
        .child(div().flex_none().child(control))
}

/// A setting whose line under its name is a value or a state to act on (a folder, an address,
/// "Not connected"), not an explanation: shown, one line.
pub(super) fn row_line(label: &str, line: Option<&str>, control: impl IntoElement) -> Div {
    let hit = search::row(label, None);
    row_box(&hit)
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .child(div().text_size(px(13.)).child(search::name(label, &hit)))
                .children(line.map(|d| {
                    div()
                        .text_size(px(11.))
                        .text_color(tok::text_tertiary())
                        .overflow_hidden()
                        .text_ellipsis()
                        .child(d.to_string())
                })),
        )
        .child(div().flex_none().child(control))
}

fn value(text: &str) -> Div {
    div().text_size(px(12.)).font_family(crate::ui::MONO).text_color(tok::text_secondary()).child(text.to_string())
}

/// A search's query, when it ran, and what it found on each page.
type LastSearch = Option<(String, std::time::Instant, Vec<(Page, search::Found)>)>;

thread_local! {
    /// What the search last found, for which query and when (`settings_overlay`); forgotten when
    /// the query changes or Settings opens, and found again after a second.
    static FOUND: std::cell::RefCell<LastSearch> = const { std::cell::RefCell::new(None) };
    /// The Settings nav's selection pill; forgotten when Settings opens so it starts in place.
    static NAV_PILL: std::cell::Cell<Option<ui::motion::Eased>> = const { std::cell::Cell::new(None) };
}

/// A chip's look as it's chosen or let go: 1 chosen, 0 not, easing between (and whether it's still
/// moving, so the chip asks for frames meanwhile).
fn chip_lit(id: &ElementId, on: bool) -> (f32, bool) {
    let now = std::time::Instant::now();
    let e = ui::motion::remembered(id, if on { 1.0 } else { 0.0 }, now);
    (e.value(now), e.moving(now))
}

fn pref_chip(id: impl Into<ElementId>, label: String, on: bool) -> Stateful<Div> {
    let id = id.into();
    let (lit, moving) = chip_lit(&id, on);
    div()
        .id(id)
        .px_2()
        .h(px(24.))
        .flex()
        .items_center()
        .rounded(px(5.))
        .text_size(px(11.))
        .cursor_pointer()
        .bg(tok::bg_selected().opacity(lit))
        .text_color(ui::motion::mix_color(tok::text_secondary(), tok::text(), lit))
        .when(!on, |d| d.hover(|d| d.bg(tok::bg_raised())))
        .child(label)
        .child(ui::motion::ticking(moving))
}

fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

/// The house switch (`ui::switch`).
pub(crate) fn switch(id: impl Into<ElementId>, on: bool) -> Stateful<Div> {
    crate::ui::switch(id, on)
}

/// A row of choices: (label, chosen, available, what choosing runs).
fn chips(id: &'static str, options: Vec<(String, bool, bool, Command)>, cx: &mut Context<StudioWindow>) -> AnyElement {
    let mut row = div().flex().flex_wrap().justify_end().gap_0p5().p_0p5().rounded(px(7.)).bg(tok::bg_panel());
    for (i, (label, on, enabled, cmd)) in options.into_iter().enumerate() {
        let eid = ElementId::from((id, i));
        let (lit, moving) = chip_lit(&eid, on);
        row = row.child(
            div()
                .id(eid)
                .px_2()
                .h(px(24.))
                .flex()
                .items_center()
                .rounded(px(5.))
                .text_size(px(11.))
                .bg(tok::bg_selected().opacity(lit))
                .text_color(ui::motion::mix_color(tok::text_secondary(), tok::text(), lit))
                .when(!on && enabled, |d| d.cursor_pointer().hover(|d| d.bg(tok::bg_raised())))
                .when(!enabled, |d| d.text_color(tok::text_tertiary()).opacity(0.5))
                .child(label)
                .child(ui::motion::ticking(moving))
                .when(enabled && !on, |d| d.on_click(cx.listener(move |this, _, _, cx| this.exec(cmd.clone(), cx)))),
        );
    }
    row.into_any_element()
}

fn stepper(
    id: &'static str,
    value: String,
    minus: Command,
    plus: Command,
    cx: &mut Context<StudioWindow>,
) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap_1()
        .child(
            Button::new((id, 0usize))
                .icon(ui::icon("minus"))
                .xsmall()
                .ghost()
                .on_click(cx.listener(move |this, _, _, cx| this.exec(minus.clone(), cx))),
        )
        .child(div().w(px(80.)).text_center().text_size(px(12.)).font_family(crate::ui::MONO).child(value))
        .child(
            Button::new((id, 1usize))
                .icon(ui::icon("plus"))
                .xsmall()
                .ghost()
                .on_click(cx.listener(move |this, _, _, cx| this.exec(plus.clone(), cx))),
        )
        .into_any_element()
}

/// Canvas size, 1080p, 720p, 480p.
pub(crate) fn height_choices(
    current: Option<u32>,
    make: impl Fn(Option<u32>) -> Command,
) -> Vec<(String, bool, bool, Command)> {
    [None, Some(1080), Some(720), Some(480)]
        .into_iter()
        .map(|h| (h.map_or("Canvas".to_string(), |h| format!("{h}p")), current == h, true, make(h)))
        .collect()
}

fn reveal_button(id: impl Into<ElementId>, dir: Option<std::path::PathBuf>) -> AnyElement {
    match dir {
        Some(dir) => ui::icon_button(id, "folder-open", tok::text_secondary())
            .on_click(move |_, _, cx| {
                let _ = std::fs::create_dir_all(&dir);
                cx.reveal_path(&dir)
            })
            .into_any_element(),
        None => div().into_any_element(),
    }
}

/// The keys pressed, as shortcuts are stored ("cmd-shift-r"); `None` while only modifiers are down.
pub(super) fn keystroke_keys(k: &Keystroke) -> Option<String> {
    if matches!(k.key.as_str(), "shift" | "control" | "alt" | "cmd" | "platform" | "function" | "") {
        return None;
    }
    let mut parts = Vec::new();
    for (on, name) in [(k.modifiers.control, "ctrl"), (k.modifiers.alt, "alt"), (k.modifiers.shift, "shift"), (k.modifiers.platform, "cmd")] {
        if on {
            parts.push(name.to_string());
        }
    }
    parts.push(k.key.to_lowercase());
    Some(parts.join("-"))
}

/// Settings › About › Licences: Lightair's licence, where its source is, and every third-party
/// part it ships with that part's notice and licence. The texts are files the app carries
/// (written by `cargo xtask bundle` and `dist`): in Lightair.app's Resources/Licences on macOS,
/// in Licences beside lightair.exe on Windows. Show opens one.
fn licences_group() -> Div {
    // the files don't change while Lightair runs: listed once
    static FILES: std::sync::OnceLock<Vec<std::path::PathBuf>> = std::sync::OnceLock::new();
    let files = FILES.get_or_init(|| {
        let place = if cfg!(windows) { "Licences" } else { "../Resources/Licences" };
        let dir = std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(|m| m.join(place)))
            .and_then(|d| d.canonicalize().ok());
        let mut files: Vec<std::path::PathBuf> = dir
            .iter()
            .flat_map(|d| std::fs::read_dir(d).into_iter().flatten().flatten())
            .map(|e| e.path())
            .filter(|p| p.is_file())
            .collect();
        // Lightair's own licence and its source first, then the rest by name
        let rank = |p: &std::path::PathBuf| match p.file_stem().and_then(|s| s.to_str()) {
            Some("Lightair") => 0,
            Some("Source code") => 1,
            _ => 2,
        };
        files.sort_by(|a, b| rank(a).cmp(&rank(b)).then_with(|| a.cmp(b)));
        files
    });
    let mut g = group_tip(
        "Licences",
        "Lightair is free software under the GNU GPL, version 3 or later, with no warranty; its copyright holder also offers it under commercial terms. These are the licences of Lightair and of everything it includes, and where the source is.",
    );
    if files.is_empty() {
        let shipped = if cfg!(windows) {
            "They ship beside lightair.exe (cargo xtask dist writes them)."
        } else {
            "They ship inside Lightair.app (cargo xtask bundle builds one)."
        };
        return g.child(row("Licences", Some(shipped), div()));
    }
    for (i, path) in files.iter().enumerate() {
        let name = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        // (Windows opens a path as it is; canonicalize gave it a \\?\ prefix, which it doesn't take)
        let url = if cfg!(windows) {
            path.to_string_lossy().trim_start_matches(r"\\?\").to_string()
        } else {
            format!("file://{}", path.to_string_lossy().replace(' ', "%20"))
        };
        g = g.child(row(
            &name,
            None,
            Button::new(("licence", i)).label("Show").xsmall().outline().on_click(move |_, _, cx| cx.open_url(&url)),
        ));
    }
    g
}
