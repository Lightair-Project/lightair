//! App preferences (docs/14-data-persistence-settings.md, "Settings"): how Lightair behaves on
//! this Mac, as opposed to workspace settings, which travel with the workspace.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// What the privacy cut sends and whether it mutes (the title bar's Privacy button, its key).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PrivacyCut {
    /// A slate scene instead of black.
    pub slate: bool,
    /// The slate: a scene; none chosen is the first scene named "Be right back", else black.
    pub slate_scene: Option<lightair_model::Id>,
    /// Mute the sent sound while it's on.
    pub mute: bool,
}

impl Default for PrivacyCut {
    fn default() -> Self {
        Self { slate: true, slate_scene: None, mute: true }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    /// Show the Go Live review sheet before going live.
    pub review_before_live: bool,
    /// Ending a stream takes a second click.
    pub confirm_end_stream: bool,
    /// Going live starts every destination at once, instead of one at a time in order with a
    /// check that each came up.
    pub start_together: bool,
    /// Audio sample rate (Hz); used when Lightair starts.
    pub sample_rate: u32,
    /// "Listen in headphones" device: (name, id); `None`: the system default.
    #[serde(alias = "monitor_device")]
    pub headphones_device: Option<(String, String)>,
    /// Monitor on the headphones device chosen, straight from the audio engine (a few ms).
    #[serde(alias = "direct_monitor")]
    pub low_latency_headphones: bool,
    /// The monitor plays the stream mix rather than the cued tracks.
    #[serde(alias = "monitor_program")]
    pub headphones_hear_program: bool,
    /// The loudness the LUFS readout aims for.
    pub loudness_target: i32,
    /// Frames the audio engine processes at a time (128: low latency for music; 512: lighter).
    pub audio_block: usize,
    /// The buffer audio interfaces are opened with (frames; 0: each device's own).
    pub input_buffer: u32,
    /// Defaults for newly added cameras.
    pub camera: CameraDefaults,
    /// Shortcuts that work while Lightair isn't in front.
    #[serde(alias = "global_hotkeys")]
    pub global_shortcuts: Vec<GlobalShortcut>,
    /// Quick Record has been given its own keys: once, so taking them away lasts. (Missing in
    /// preferences from before it: not yet.)
    #[serde(default)]
    pub quick_keys_given: bool,
    /// The privacy cut's options (the cut itself is never saved).
    pub privacy: PrivacyCut,
    /// The workspace open last: the one Lightair opens next.
    #[serde(alias = "last_project")]
    pub last_workspace: Option<PathBuf>,
    /// macOS's Backgrounds picture for Lightair before Background removal set it to green (put
    /// back when nothing keys the green any more; `system_effects`).
    pub macos_background_before: Option<String>,
    /// The remote API: obs-websocket, JSON-RPC and MCP (Settings › Remote API).
    pub remote: RemoteApi,
    /// OSC and tally (Settings › Remote control).
    pub control: ControlSurfaces,
    /// Look for a new Lightair at launch and every few hours (Settings › About).
    pub check_updates: bool,
    /// Which releases updates come from: betas too (`true`) or finished ones only; `None`: as
    /// this copy is (a beta follows betas) (Settings › About).
    pub beta_updates: Option<bool>,
    /// MIDI controls and what they drive (Settings › MIDI).
    pub midi_maps: Vec<crate::midi_map::MidiMap>,
    /// The program sent over NDI under this name; empty: not sent (Settings › Streaming).
    pub ndi_output: String,
    /// The program served over RTSP (Settings › Streaming).
    pub rtsp_output: bool,
    /// The most frames a second the canvases' previews show (Settings › General); `None`: the
    /// canvas's rate. Fewer cost less GPU work; the program and outputs keep the canvas's rate.
    pub preview_fps: Option<u32>,
    /// The Editor's keys changed from its own (command id, keys; "" for none).
    pub editor_keys: Vec<(String, String)>,
    /// The Editor's defaults (Settings › Editor).
    pub editor: EditorDefaults,
    /// First-run setup: the version last finished or put off, its answers and the upload
    /// measured (docs/plans/onboarding.md). An older version shows it again at launch.
    pub setup: crate::setup::Remembered,
    /// Dark, light, or as the system is (Settings › General).
    pub appearance: Appearance,
    /// Windows: the menus in a row under the title bar, instead of behind the menu button at its
    /// left (Settings › General).
    pub menu_row: bool,
    /// Windows: the graphics card's encoder driven through Media Foundation instead of its
    /// maker's own interface (NVENC, AMF, oneVPL), for recordings, streams and exports
    /// (Settings › Recording). For a driver whose own interface misbehaves.
    pub media_foundation_encoders: bool,
    /// How streams, sign-ins and chat look a platform's servers up: the system's DNS, or
    /// encrypted DNS at a provider (Settings › Streaming). A destination may choose its own.
    pub dns: lightair_model::Dns,
    /// The app's language: "system" (the system's preferred languages, in order) or a language
    /// tag ("id", "pt-BR"); the closest one built in, else English (`l10n`).
    pub language: String,
}

/// What a new Editor project starts with, and where exports go.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EditorDefaults {
    /// Large videos edited through smaller copies.
    pub proxies: bool,
    /// A new project's first canvas.
    pub size: (u32, u32),
    /// Its frame rate (29.97 and the other broadcast rates read exactly by
    /// `lightair_render::timecode::Rate::of_fps`; settings from before wrote a whole number).
    pub fps: f64,
    /// The export preset a canvas starts with (its place in the presets).
    pub export_preset: usize,
    /// Where exports go; `None`: the recordings folder.
    pub export_folder: Option<PathBuf>,
    /// Put each finished export on the clipboard as a file.
    pub copy_export: bool,
    /// The last LUTs picked for a clip, newest first.
    pub recent_luts: Vec<PathBuf>,
    /// The folder the LUT picker lists `.cube` files from.
    pub lut_folder: Option<PathBuf>,
    /// The Scopes panel's last choices.
    pub scopes: ScopesPrefs,
    /// The timeline's magnet (the main track keeps its clips end to end), as it was left.
    pub magnet: bool,
    /// The track headers' patching and targeting shown always, not only while the Source panel
    /// is (editor/source).
    pub always_patching: bool,
    /// The timeline's camera layouts lane shown (off: hidden while multi-camera layouts are
    /// designed; layouts already in a project still play).
    pub layouts_lane: bool,
    /// Who transcribes: "local" (whisper on this computer) or a cloud engine's id
    /// (`lightair_voice::transcribe::ENGINES`).
    pub transcribe_with: String,
    /// The projects whose sound may go to a service, and which: (project id, service), each
    /// asked once (editor/connections).
    pub sends: Vec<(String, String)>,
    /// The transitions starred in the Transitions tab (their saved names).
    pub transition_favourites: Vec<String>,
    /// The projects whose timeline has its lanes tray folded (editor/lanes_tray).
    pub lanes_folded: Vec<String>,
}

/// The Scopes panel's choices, kept for next time (editor/scopes).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ScopesPrefs {
    /// "waveform", "parade", "vectorscope" or "histogram".
    pub kind: String,
    pub all: bool,
    /// Waveform channels overlaid (not luma); histogram of R, G and B (not luma), in bands of
    /// their own (not overlaid).
    pub wave_rgb: bool,
    pub hist_rgb: bool,
    pub separate: bool,
    pub brightness: f32,
    /// The scale in percent (0 to 100), not codes (0 to 255).
    pub percent: bool,
    /// The vectorscope's targets at 100 % (not 75 %), and its skin line.
    pub targets_full: bool,
    pub skin_line: bool,
    /// The waveform's Rec.709 legal limits marked.
    pub legal: bool,
}

impl Default for ScopesPrefs {
    fn default() -> Self {
        ScopesPrefs {
            kind: "waveform".into(),
            all: false,
            wave_rgb: false,
            hist_rgb: true,
            separate: false,
            brightness: 1.0,
            percent: true,
            targets_full: false,
            skin_line: true,
            legal: true,
        }
    }
}

impl Default for EditorDefaults {
    fn default() -> Self {
        EditorDefaults { proxies: true, size: (1920, 1080), fps: 30.0, export_preset: 0, export_folder: None, copy_export: false, recent_luts: Vec::new(), lut_folder: None, scopes: ScopesPrefs::default(), magnet: true, always_patching: false, layouts_lane: false, transcribe_with: "local".into(), sends: Vec::new(), transition_favourites: Vec::new(), lanes_folded: Vec::new() }
    }
}

/// The preview rates Settings offers, after the canvas's own.
pub const PREVIEW_RATES: [u32; 2] = [30, 15];

/// The remote API's server (its password is in the Keychain: `secrets`).
/// OSC and tally (docs/plans/control-surfaces.md): all off until switched on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ControlSurfaces {
    pub osc: bool,
    pub osc_port: u16,
    /// The network OSC listens on, by the system's name ("en0"); none: this Mac only.
    pub osc_interface: Option<String>,
    /// Who may send OSC, addresses as the person typed them; empty: anyone who can reach it.
    pub osc_allow: String,
    /// Tell displays which scenes and sources are on air and cued (TSL UMD 5.0).
    pub tsl: bool,
    pub tsl_tcp: bool,
    pub tsl_host: String,
    pub tsl_port: u16,
    /// The TSL screen index.
    pub tsl_screen: u16,
    /// The display index of the first scene or source.
    pub tsl_from: u16,
    /// NDI cameras learn when they are on air.
    pub ndi_tally: bool,
}

impl Default for ControlSurfaces {
    fn default() -> Self {
        Self {
            osc: false,
            osc_port: lightair_remote::osc::DEFAULT_PORT,
            osc_interface: None,
            osc_allow: String::new(),
            tsl: false,
            tsl_tcp: false,
            tsl_host: String::new(),
            tsl_port: lightair_remote::tsl::DEFAULT_PORT,
            tsl_screen: 0,
            tsl_from: 1,
            ndi_tally: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RemoteApi {
    pub enabled: bool,
    pub port: u16,
    /// Other devices on the network may connect (otherwise this Mac only).
    pub lan: bool,
    /// Clients must send the password (always, with LAN access on).
    pub require_password: bool,
    /// AI agents (MCP clients) may go live, end the stream, start and stop destinations, switch
    /// the program while live and remove scenes without asking (docs/mcp.md §5).
    pub agents_on_air: bool,
}

impl Default for RemoteApi {
    fn default() -> Self {
        Self { enabled: true, port: lightair_remote::DEFAULT_PORT, lan: false, require_password: true, agents_on_air: false }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CameraDefaults {
    /// Short side in pixels (720, 1080, 2160); `None`: the camera's own best.
    pub height: Option<u32>,
    /// New cameras start with Lightair Effect Stack on (its first look).
    pub studio_on: bool,
}

impl Default for CameraDefaults {
    fn default() -> Self {
        Self { height: Some(1080), studio_on: false }
    }
}

impl CameraDefaults {
    /// A new camera's settings (`lightair_model::kinds::CAMERA`): its device, at `height`.
    pub fn settings(&self, device: &str) -> serde_json::Value {
        let mut s = serde_json::json!({ "device": device });
        if let Some(h) = self.height {
            s["height"] = h.into();
        }
        s
    }
}

/// How Lightair looks: as the system does, or always dark or light.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Appearance {
    #[default]
    System,
    Dark,
    Light,
}

/// A shortcut that works in any app: what it does and its keys ("cmd-shift-r").
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GlobalShortcut {
    pub action: crate::shortcuts::GlobalAction,
    pub keys: String,
}

fn quick_shortcut() -> GlobalShortcut {
    GlobalShortcut {
        action: crate::shortcuts::GlobalAction::QuickRecord,
        keys: crate::shortcuts::QUICK_KEYS.into(),
    }
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            review_before_live: true,
            confirm_end_stream: true,
            start_together: false,
            sample_rate: 48_000,
            headphones_device: None,
            low_latency_headphones: true,
            headphones_hear_program: false,
            loudness_target: -14,
            audio_block: 256,
            input_buffer: 0,
            camera: CameraDefaults::default(),
            global_shortcuts: vec![quick_shortcut()],
            quick_keys_given: true,
            last_workspace: None,
            privacy: PrivacyCut::default(),
            macos_background_before: None,
            remote: RemoteApi::default(),
            control: ControlSurfaces::default(),
            check_updates: true,
            beta_updates: None,
            midi_maps: Vec::new(),
            ndi_output: String::new(),
            rtsp_output: false,
            preview_fps: None,
            editor_keys: Vec::new(),
            editor: EditorDefaults::default(),
            setup: crate::setup::Remembered::default(),
            appearance: Appearance::System,
            menu_row: false,
            media_foundation_encoders: false,
            dns: lightair_model::Dns::System,
            language: "system".into(),
        }
    }
}

/// The sample rate the engine started with (a change applies next launch).
pub static RUNNING_SAMPLE_RATE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(48_000);

/// The loudness target, for the mixer's readout.
pub static LOUDNESS_TARGET: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(-14);

pub fn path() -> PathBuf {
    lightair_platform::paths::data_dir().join("preferences.json")
}

/// Reads preferences, falling back to defaults for a missing or unreadable file.
pub fn load_from(path: &Path) -> Preferences {
    let mut prefs: Preferences =
        std::fs::read(path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    if !std::mem::replace(&mut prefs.quick_keys_given, true) {
        let quick = quick_shortcut();
        if !prefs.global_shortcuts.iter().any(|s| s.action == quick.action || s.keys == quick.keys) {
            prefs.global_shortcuts.push(quick);
        }
    }
    prefs
}

/// Writes preferences atomically.
pub fn save_to(path: &Path, prefs: &Preferences) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(prefs)?)?;
    std::fs::rename(tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_defaults() {
        let dir = std::env::temp_dir().join(format!("lightair-prefs-{}", std::process::id()));
        let file = dir.join("preferences.json");
        assert_eq!(load_from(&file), Preferences::default(), "missing file → defaults");
        let p = Preferences { review_before_live: false, confirm_end_stream: false, ..Preferences::default() };
        save_to(&file, &p).unwrap();
        assert_eq!(load_from(&file), p);
        std::fs::write(&file, b"{}").unwrap();
        assert!(load_from(&file).review_before_live, "missing keys take their defaults");
        let _ = std::fs::remove_dir_all(dir);
    }
}
