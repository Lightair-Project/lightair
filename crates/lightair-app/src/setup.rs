//! First-run setup (docs/plans/onboarding.md): what this computer has, and the settings that
//! suit it. Detection is here; the sheet that shows it is `shell/onboarding.rs`.

use std::time::{Duration, Instant};

use lightair_live::enhanced_broadcasting::Machine;
use lightair_model::{Canvas, Command, Id, RecordingSettings, VideoEncoder, Workspace};
use serde::{Deserialize, Serialize};

/// The setup's version: a preferences file that recorded an older one shows it again at launch.
pub const VERSION: u32 = 1;

/// What the person will do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Purpose {
    Stream,
    Record,
    #[default]
    Both,
}

impl Purpose {
    pub fn streams(self) -> bool {
        self != Purpose::Record
    }
    pub fn records(self) -> bool {
        self != Purpose::Stream
    }
}

/// What's on screen most of the time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Motion {
    /// Games and fast motion: 60 frames a second where it fits.
    #[default]
    Fast,
    /// Talking, a camera, slides: 30, every bit on detail.
    Talking,
}

/// What the setup remembers on this computer (`Preferences::setup`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Remembered {
    /// The setup last finished or put off; 0: never.
    pub version: u32,
    pub purpose: Purpose,
    pub motion: Motion,
    /// The upload measured last, kbps.
    pub upload_kbps: Option<u32>,
}

/// A display, as the setup shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct DisplayFact {
    pub name: String,
    pub pixels: (u32, u32),
    /// Frames a second it shows; `None`: not known.
    pub hz: Option<f64>,
    pub main: bool,
}

/// A camera and the largest picture it sends at its fastest rate.
#[derive(Debug, Clone, PartialEq)]
pub struct CameraFact {
    pub name: String,
    pub best: Option<(u32, u32, f64)>,
    /// A virtual camera (another app's picture): listed, not recommended from.
    pub virtual_camera: bool,
    /// An iPhone's or Mac's Desk View: listed, not recommended from.
    pub desk_view: bool,
}

/// The video encoders this computer has.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Encoders {
    /// The hardware H.264 encoder's maker ("Apple media engine"); `None`: none.
    pub h264: Option<&'static str>,
    pub hevc: bool,
    pub prores: bool,
    /// H.264 in software, on the processor (Apple's or Microsoft's encoder).
    pub x264: bool,
}

impl Encoders {
    pub fn of(caps: &[String]) -> Encoders {
        use lightair_host::outputs::{H264_ENCODERS, HEVC_ENCODERS, PRORES_ENCODERS, SOFTWARE_H264, is_software};
        let has = |id: &str| caps.iter().any(|c| c == id);
        Encoders {
            h264: H264_ENCODERS.iter().copied().filter(|id| !is_software(id)).find(|id| has(id)).map(maker),
            hevc: HEVC_ENCODERS.iter().any(|id| has(id)),
            prores: PRORES_ENCODERS.iter().any(|id| has(id)),
            x264: caps.iter().any(|c| c == SOFTWARE_H264),
        }
    }
}

fn maker(id: &str) -> &'static str {
    if id.starts_with("com.apple.") {
        "Apple media engine"
    } else if id.contains("nvenc") {
        "NVIDIA NVENC"
    } else if id.contains("amf") {
        "AMD AMF"
    } else if id.contains("qsv") {
        "Intel Quick Sync"
    } else {
        "hardware"
    }
}

/// Everything the setup found.
#[derive(Debug, Clone, Default)]
pub struct Facts {
    pub machine: Machine,
    pub encoders: Encoders,
    pub displays: Vec<DisplayFact>,
    pub cameras: Vec<CameraFact>,
    /// The microphones: name and sample rate (Hz).
    pub microphones: Vec<(String, u32)>,
}

impl Facts {
    pub fn memory_gb(&self) -> f64 {
        self.machine.memory_total as f64 / (1u64 << 30) as f64
    }
}

/// What takes a while (cameras' formats, the system's details): off the main thread. Asks for
/// no permission.
pub fn detect(caps: &[String]) -> Facts {
    use lightair_capture::camera::CameraKind;
    let cameras = lightair_capture::camera::cameras()
        .into_iter()
        // (Lightair's own virtual camera is its program, not a camera)
        .filter(|c| !c.name.starts_with("Lightair"))
        .map(|c| {
            // the largest landscape picture (square ones are Center Stage's), then the fastest
            // rate it runs that at
            let best = lightair_capture::camera::formats(&c.id).ok().and_then(|formats| {
                formats.iter().map(|f| (f.size.0, f.size.1, f.max_fps())).max_by(|a, b| {
                    (a.0 > a.1).cmp(&(b.0 > b.1)).then((a.0 * a.1).cmp(&(b.0 * b.1))).then(a.2.total_cmp(&b.2))
                })
            });
            let named_virtual = [&c.name, &c.model].iter().any(|n| n.to_lowercase().contains("virtual"));
            let virtual_camera = named_virtual || c.kind == CameraKind::Other;
            CameraFact { name: c.name, best, virtual_camera, desk_view: c.kind == CameraKind::DeskView }
        })
        .collect();
    Facts {
        machine: crate::machine::now(),
        encoders: Encoders::of(caps),
        displays: Vec::new(),
        cameras,
        microphones: lightair_host::devices::input_devices().into_iter().map(|d| (d.name, d.sample_rate)).collect(),
    }
}

/// The displays and how fast each refreshes. On the main thread (macOS names displays and knows
/// ProMotion's rate from AppKit there); asks for nothing.
pub fn displays() -> Vec<DisplayFact> {
    let rates = refresh_rates();
    lightair_capture::screen::displays()
        .into_iter()
        .map(|d| DisplayFact {
            hz: rates
                .iter()
                .find(|(id, _)| *id == d.id)
                .map(|(_, hz)| *hz)
                .or_else(|| d.main.then(main_rate).flatten()),
            name: d.name,
            pixels: d.pixel_size,
            main: d.main,
        })
        .collect()
}

/// (display id, Hz) for each display macOS knows the rate of.
#[cfg(target_os = "macos")]
fn refresh_rates() -> Vec<(u32, f64)> {
    use objc2::msg_send;
    use objc2::rc::Retained;
    use objc2::runtime::{AnyClass, AnyObject};
    use objc2_foundation::NSString;

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGGetActiveDisplayList(max: u32, ids: *mut u32, count: *mut u32) -> i32;
        fn CGDisplayCopyDisplayMode(id: u32) -> *mut std::ffi::c_void;
        fn CGDisplayModeGetRefreshRate(mode: *mut std::ffi::c_void) -> f64;
        fn CGDisplayModeRelease(mode: *mut std::ffi::c_void);
    }
    let mut out = Vec::new();
    // AppKit's screens: the most frames a second each shows (ProMotion's 120 too)
    if let Some(class) = AnyClass::get(c"NSScreen") {
        let screens: Option<Retained<AnyObject>> = unsafe { msg_send![class, screens] };
        if let Some(screens) = screens {
            let count: usize = unsafe { msg_send![&*screens, count] };
            let key = NSString::from_str("NSScreenNumber");
            for i in 0..count {
                let screen: Option<Retained<AnyObject>> = unsafe { msg_send![&*screens, objectAtIndex: i] };
                let Some(screen) = screen else { continue };
                let fps: isize = unsafe { msg_send![&*screen, maximumFramesPerSecond] };
                let description: Option<Retained<AnyObject>> = unsafe { msg_send![&*screen, deviceDescription] };
                let Some(description) = description else { continue };
                let number: Option<Retained<AnyObject>> = unsafe { msg_send![&*description, objectForKey: &*key] };
                let Some(number) = number else { continue };
                let id: u32 = unsafe { msg_send![&*number, unsignedIntValue] };
                if fps > 0 {
                    out.push((id, fps as f64));
                }
            }
        }
    }
    // Core Graphics for the rest (0 Hz: a panel that doesn't say)
    let mut ids = [0u32; 32];
    let mut count = 0u32;
    if unsafe { CGGetActiveDisplayList(ids.len() as u32, ids.as_mut_ptr(), &mut count) } == 0 {
        for &id in &ids[..count as usize] {
            if out.iter().any(|(d, _)| *d == id) {
                continue;
            }
            let hz = unsafe {
                let mode = CGDisplayCopyDisplayMode(id);
                if mode.is_null() {
                    0.0
                } else {
                    let hz = CGDisplayModeGetRefreshRate(mode);
                    CGDisplayModeRelease(mode);
                    hz
                }
            };
            if hz > 0.0 {
                out.push((id, hz));
            }
        }
    }
    out
}

#[cfg(not(target_os = "macos"))]
fn refresh_rates() -> Vec<(u32, f64)> {
    Vec::new()
}

/// The main display's rate when nothing else said (Windows: its current mode).
#[cfg(windows)]
fn main_rate() -> Option<f64> {
    use windows_sys::Win32::Graphics::Gdi::{DEVMODEW, ENUM_CURRENT_SETTINGS, EnumDisplaySettingsW};
    let mut mode: DEVMODEW = unsafe { std::mem::zeroed() };
    mode.dmSize = std::mem::size_of::<DEVMODEW>() as u16;
    let ok = unsafe { EnumDisplaySettingsW(std::ptr::null(), ENUM_CURRENT_SETTINGS, &mut mode) };
    // 0 and 1 mean "the hardware's default"
    (ok != 0 && mode.dmDisplayFrequency > 1).then_some(mode.dmDisplayFrequency as f64)
}

#[cfg(not(windows))]
fn main_rate() -> Option<f64> {
    None
}

/// How much this computer can take.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Tier {
    /// No hardware encoder, few cores or little memory.
    Light,
    Standard,
    /// Apple silicon with 10 or more cores, or 8 or more cores with a hardware encoder; 16 GB.
    Strong,
}

impl Tier {
    pub fn label(self) -> &'static str {
        match self {
            Tier::Light => "Keep it light: 720p",
            Tier::Standard => "Comfortable at 1080p",
            Tier::Strong => "Plenty of headroom",
        }
    }
}

pub fn tier(f: &Facts) -> Tier {
    let gb = f.memory_gb();
    let m = &f.machine;
    if f.encoders.h264.is_none() || m.physical_cores < 4 || gb < 7.5 {
        Tier::Light
    } else if gb >= 15.5 && ((m.arm && m.logical_cores >= 10) || (!m.arm && m.physical_cores >= 8)) {
        Tier::Strong
    } else {
        Tier::Standard
    }
}

/// A canvas size and rate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Size {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
}

impl Size {
    const fn new(width: u32, height: u32, fps: u32) -> Size {
        Size { width, height, fps }
    }
    pub fn label(self) -> String {
        format!("{}p{}", self.height, self.fps)
    }
}

const P1440_60: Size = Size::new(2560, 1440, 60);
const P1080_60: Size = Size::new(1920, 1080, 60);
const P1080_30: Size = Size::new(1920, 1080, 30);
const P720_60: Size = Size::new(1280, 720, 60);
const P720_30: Size = Size::new(1280, 720, 30);

/// Twitch's bitrate for a size (Broadcasting Guidelines): what every platform takes safely.
fn safe_kbps(s: Size) -> u32 {
    match (s.height >= 1080, s.fps > 30) {
        (true, true) => 6000,
        (true, false) | (false, true) => 4500,
        (false, false) => 3000,
    }
}

/// YouTube's recommended H.264 bitrate for a size: the most worth sending.
fn generous_kbps(s: Size) -> u32 {
    match (s.height, s.fps > 30) {
        (h, true) if h >= 1440 => 34_000,
        (h, false) if h >= 1440 => 21_000,
        (h, true) if h >= 1080 => 17_000,
        (h, false) if h >= 1080 => 14_000,
        _ => 8_000,
    }
}

/// A recording's bitrate for a size: bits per pixel each frame (H.264 0.30, HEVC 0.18), at
/// least 8 Mbps, in whole Mbps.
fn recording_kbps(s: Size, encoder: VideoEncoder) -> u32 {
    let bpp = if encoder == VideoEncoder::Hevc { 0.18 } else { 0.30 };
    let kbps = (s.width * s.height * s.fps) as f64 * bpp / 1000.0;
    ((kbps / 1000.0).round() as u32 * 1000).max(8000)
}

/// What a recommendation changes.
#[derive(Debug, Clone, PartialEq)]
pub enum Change {
    Canvas(Size),
    StreamBitrate(u32),
    Recording(RecordingSettings),
    /// These destinations back on Automatic quality.
    Automatic(Vec<Id>),
    /// These Twitch destinations' Enhanced Broadcasting limited to this much upload.
    EnhancedLimit(Vec<Id>, u32),
    /// Preferences: the previews' rate (`None`: the canvas's).
    PreviewFps(Option<u32>),
    /// Preferences: new cameras' height.
    CameraHeight(Option<u32>),
}

/// One recommendation: what it is now, what it would be, and why.
#[derive(Debug, Clone)]
pub struct Item {
    pub title: &'static str,
    pub now: String,
    pub then: String,
    pub why: String,
    pub change: Change,
    /// Already set like this: shown, not applied.
    pub same: bool,
}

/// The recommendations, with notes and warnings that come with them.
#[derive(Debug, Clone, Default)]
pub struct Advice {
    pub items: Vec<Item>,
    pub notes: Vec<String>,
    pub warnings: Vec<String>,
}

/// The upload one destination may use: 75% of the line, shared by the destinations that are on.
pub fn budget_kbps(upload_kbps: u32, workspace: &Workspace) -> u32 {
    let on = workspace.outputs.destinations.iter().filter(|d| d.enabled).count().max(1) as u32;
    upload_kbps * 3 / 4 / on
}

/// The settings that suit this computer, for these answers.
pub fn recommend(
    f: &Facts,
    purpose: Purpose,
    motion: Motion,
    upload_kbps: Option<u32>,
    workspace: &Workspace,
    prefs: &crate::prefs::Preferences,
) -> Advice {
    let mut out = Advice::default();
    let tier = tier(f);
    let main = f.displays.iter().find(|d| d.main).or(f.displays.first());
    let slow_display = main.and_then(|d| d.hz).is_some_and(|hz| hz < 59.0);
    let fast = motion == Motion::Fast && !slow_display;
    if motion == Motion::Fast && slow_display {
        out.notes.push("Your main display shows under 60 frames a second, so 30 is plenty.".into());
    }
    let upload = upload_kbps.filter(|_| purpose.streams());
    let budget = upload.map(|up| budget_kbps(up, workspace));
    // the stream's audio comes out of the budget
    let video_budget = budget.map(|b| b.saturating_sub(160));

    // ------------------------------------------------ the canvas
    let mut sizes: Vec<Size> = if fast { vec![P1080_60, P720_60, P720_30] } else { vec![P1080_30, P720_30] };
    if tier == Tier::Light {
        sizes.retain(|s| s.height <= 720);
        // software H.264 on a few cores: 30 frames a second (OBS's CPU tiers say the same)
        if f.encoders.h264.is_none() && f.machine.physical_cores < 6 {
            sizes.retain(|s| s.fps <= 30);
        }
    }
    let mut size = match video_budget {
        Some(b) => sizes.iter().copied().find(|s| safe_kbps(*s) <= b).unwrap_or(*sizes.last().unwrap_or(&P720_30)),
        None => sizes.first().copied().unwrap_or(P720_30),
    };
    let mut size_why = match (tier, video_budget) {
        (Tier::Light, _) => {
            "This computer works hardest at 1080p; 720p keeps streams and recordings smooth.".to_string()
        }
        (_, Some(b)) if safe_kbps(size) <= b => {
            format!(
                "{} fits your upload, and {} on screen.",
                size.label(),
                if fast {
                    "60 frames a second keeps motion smooth"
                } else {
                    "30 frames a second puts every bit into detail"
                }
            )
        }
        (_, Some(_)) => "Your upload is too slow for more; 720p30 is the least that still looks clear.".to_string(),
        (_, None) if fast => {
            "1080p at 60 frames a second: smooth motion, and what this computer handles easily.".to_string()
        }
        (_, None) => "1080p at 30 frames a second: talking and slides need detail more than motion.".to_string(),
    };
    if let Some(b) = video_budget
        && b < safe_kbps(P720_30)
    {
        out.warnings.push(format!(
            "Your upload leaves {:.1} Mbps for the stream: it may stutter. A wired connection, or fewer destinations at once, helps.",
            b as f64 / 1000.0
        ));
    }
    if purpose == Purpose::Record && tier == Tier::Strong && main.is_some_and(|d| d.pixels.0 >= 2560) {
        size = Size { fps: if fast { 60 } else { 30 }, ..P1440_60 };
        size_why = "Recording only, on a computer with headroom and a large display: 1440p keeps text sharp.".into();
    }
    let canvas = workspace.primary_canvas();
    let now_fps = canvas.fps().round() as u32;
    if canvas.width >= canvas.height {
        out.items.push(Item {
            title: "Canvas",
            now: canvas_label(
                canvas.width,
                canvas.height,
                crate::shell::canvas_fps_label(canvas.fps_num, canvas.fps_den),
            ),
            then: canvas_label(size.width, size.height, size.fps),
            why: size_why,
            same: (canvas.width, canvas.height, now_fps, canvas.fps_den) == (size.width, size.height, size.fps, 1),
            change: Change::Canvas(size),
        });
    } else {
        out.notes.push(format!("Your main canvas, {}, is vertical: it's left as it is.", canvas.name));
    }

    // ------------------------------------------------ streaming
    if purpose.streams() {
        out.notes.push(match f.encoders.h264 {
            Some(maker) => format!("Streams are encoded as H.264 on the {maker}, which leaves the processor free."),
            None => "No hardware video encoder was found: streams are encoded in software, on the processor.".into(),
        });
        let kbps = match video_budget {
            Some(b) => b.min(generous_kbps(size)).max(1000),
            None => safe_kbps(size),
        };
        let now = workspace.outputs.stream_bitrate_kbps;
        let why = match video_budget {
            Some(_) => format!(
                "Three quarters of your {:.0} Mbps upload{}, up to what YouTube recommends for {}. Twitch and Kick still get their own limits (6 and 8 Mbps).",
                upload.unwrap_or(0) as f64 / 1000.0,
                if workspace.outputs.destinations.iter().filter(|d| d.enabled).count() > 1 {
                    ", shared by the outputs that are on"
                } else {
                    ""
                },
                size.label(),
            ),
            None => format!(
                "What Twitch asks for at {}, which every platform takes. Test your upload to send YouTube more.",
                size.label()
            ),
        };
        out.items.push(Item {
            title: "Stream bitrate",
            now: mbps(now),
            then: mbps(kbps),
            why,
            same: now == kbps,
            change: Change::StreamBitrate(kbps),
        });
        if let Some(b) = video_budget {
            let over: Vec<Id> = workspace
                .outputs
                .destinations
                .iter()
                .filter(|d| d.encoding.is_some_and(|e| e.bitrate_kbps > b))
                .map(|d| d.id)
                .collect();
            if !over.is_empty() {
                let n = over.len();
                out.items.push(Item {
                    title: "Outputs with their own quality",
                    now: format!("{n} above your upload"),
                    then: "Automatic".into(),
                    why: "Their bitrate is more than your connection can carry; Automatic follows the stream bitrate above.".into(),
                    same: false,
                    change: Change::Automatic(over),
                });
            }
        }
        if let Some(b) = budget {
            let enhanced: Vec<&lightair_model::Destination> = workspace
                .outputs
                .destinations
                .iter()
                .filter(|d| d.platform.as_deref() == Some("twitch") && d.options.enhanced.is_some())
                .collect();
            if !enhanced.is_empty() {
                let same =
                    enhanced.iter().all(|d| d.options.enhanced.as_ref().is_some_and(|e| e.max_bitrate_kbps == Some(b)));
                let now = match enhanced[0].options.enhanced.as_ref().and_then(|e| e.max_bitrate_kbps) {
                    Some(k) => mbps(k),
                    None => "Twitch decides".into(),
                };
                out.items.push(Item {
                    title: "Twitch Enhanced Broadcasting",
                    now,
                    then: format!("At most {}", mbps(b)),
                    why: "Twitch plans the encodes for this computer; this keeps its plan within your upload.".into(),
                    same,
                    change: Change::EnhancedLimit(enhanced.iter().map(|d| d.id).collect(), b),
                });
            } else if f.encoders.h264.is_some()
                && workspace.outputs.destinations.iter().any(|d| d.platform.as_deref() == Some("twitch"))
            {
                out.notes.push("Twitch can plan the stream for this computer: turn on Enhanced Broadcasting in the Twitch output's settings.".into());
            }
        }
    }

    // ------------------------------------------------ recording
    if purpose.records() {
        let rec = &workspace.outputs.recording;
        let encoder = if f.encoders.hevc {
            VideoEncoder::Hevc
        } else if f.encoders.h264.is_some() {
            VideoEncoder::H264
        } else {
            VideoEncoder::Software
        };
        let new = RecordingSettings {
            encoder,
            container: "mp4".into(),
            bitrate_kbps: recording_kbps(size, encoder),
            audio_kbps: 320,
            height: None,
            ..rec.clone()
        };
        let why = match encoder {
            VideoEncoder::Hevc => {
                "HEVC on the hardware encoder: the same quality as H.264 in about half the space. MP4 that survives a crash; full-quality sound."
            }
            VideoEncoder::H264 => {
                "H.264 on the hardware encoder, at a bitrate that looks like the original. MP4 that survives a crash; full-quality sound."
            }
            _ => {
                "H.264 in software, on the processor (no hardware encoder was found). MP4 that survives a crash; full-quality sound."
            }
        };
        out.items.push(Item {
            title: "Recording",
            now: recording_label(rec),
            then: recording_label(&new),
            why: why.into(),
            // (a bitrate within 15% isn't worth changing)
            same: rec.encoder == new.encoder
                && rec.container == new.container
                && (rec.bitrate_kbps.abs_diff(new.bitrate_kbps) * 100 <= new.bitrate_kbps * 15
                    || rec.encoder == VideoEncoder::ProRes)
                && rec.audio_kbps == new.audio_kbps
                && rec.height == new.height,
            change: Change::Recording(new),
        });
        if purpose == Purpose::Both && f.encoders.h264.is_none() {
            out.warnings.push(
                "Streaming and recording at once encodes twice on the processor: record only when you need to.".into(),
            );
        }
    }

    // ------------------------------------------------ this computer's preferences
    let preview = (tier == Tier::Light).then_some(30);
    out.items.push(Item {
        title: "Canvas previews",
        now: prefs.preview_fps.map_or("The canvas's rate".into(), |r| format!("{r} fps")),
        then: preview.map_or("The canvas's rate".into(), |r| format!("{r} fps")),
        why: if preview.is_some() {
            "Previews drawn at 30 frames a second leave more for the stream and recording (which keep the canvas's rate).".into()
        } else {
            "This computer draws the previews at the canvas's rate easily.".into()
        },
        same: prefs.preview_fps == preview,
        change: Change::PreviewFps(preview),
    });
    if f.cameras.iter().any(|c| !c.virtual_camera && !c.desk_view) {
        let h = if size.height <= 720 { 720 } else { 1080 };
        let height = Some(h);
        out.items.push(Item {
            title: "New cameras",
            now: prefs.camera.height.map_or("The camera's best".into(), |h| format!("{h}p")),
            then: format!("{h}p"),
            why: "Cameras at the canvas's height: sharp, without sending more than the canvas shows.".into(),
            same: prefs.camera.height == height,
            change: Change::CameraHeight(height),
        });
        if let Some(c) = f
            .cameras
            .iter()
            .filter(|c| !c.virtual_camera && !c.desk_view)
            .max_by_key(|c| c.best.map_or(0, |b| b.0 * b.1))
            && let Some((_, h, _)) = c.best
            && h < size.height
        {
            out.notes.push(format!("{}, your best camera, sends {h}p at most.", c.name));
        }
    }
    out
}

fn mbps(kbps: u32) -> String {
    if kbps.is_multiple_of(1000) {
        format!("{} Mbps", kbps / 1000)
    } else {
        format!("{:.1} Mbps", kbps as f64 / 1000.0)
    }
}

/// "HEVC 22 Mbps", and the container when it isn't MP4 ("ProRes 422 MOV").
fn recording_label(r: &RecordingSettings) -> String {
    let quality = if r.encoder == VideoEncoder::ProRes { String::new() } else { format!(" {}", mbps(r.bitrate_kbps)) };
    let container = if r.container == "mp4" { String::new() } else { format!(" {}", r.container.to_uppercase()) };
    format!("{}{quality}{container}", r.encoder.label())
}

/// "1080p60" for a 16:9 canvas, "1920×1200 60 fps" for another.
fn canvas_label(width: u32, height: u32, fps: impl std::fmt::Display) -> String {
    if width * 9 == height * 16 { format!("{height}p{fps}") } else { format!("{width}×{height} {fps} fps") }
}

/// The commands that apply the chosen recommendations to the workspace (the preferences'
/// changes are the window's).
pub fn commands(workspace: &Workspace, changes: &[&Change]) -> Vec<Command> {
    let mut out = Vec::new();
    for change in changes {
        match change {
            Change::Canvas(s) => {
                let old = workspace.primary_canvas().clone();
                let new = Canvas { width: s.width, height: s.height, fps_num: s.fps, fps_den: 1, ..old.clone() };
                out.extend(canvas_commands(workspace, &old, &new));
            }
            Change::StreamBitrate(kbps) => out.push(Command::SetStreamBitrate { kbps: *kbps }),
            Change::Recording(settings) => out.push(Command::SetRecordingSettings { settings: settings.clone() }),
            Change::Automatic(ids) => {
                for d in workspace.outputs.destinations.iter().filter(|d| ids.contains(&d.id)) {
                    out.push(Command::UpdateDestination {
                        destination: lightair_model::Destination { encoding: None, ..d.clone() },
                    });
                }
            }
            Change::EnhancedLimit(ids, kbps) => {
                for d in workspace.outputs.destinations.iter().filter(|d| ids.contains(&d.id)) {
                    let mut d = d.clone();
                    if let Some(e) = d.options.enhanced.as_mut() {
                        e.max_bitrate_kbps = Some(*kbps);
                    }
                    out.push(Command::UpdateDestination { destination: d });
                }
            }
            Change::PreviewFps(_) | Change::CameraHeight(_) => {}
        }
    }
    out
}

/// A canvas's new size and rate, with every top-level object reframed into the new size.
pub fn canvas_commands(workspace: &Workspace, old: &Canvas, new: &Canvas) -> Vec<Command> {
    let mut commands = vec![Command::UpdateCanvas { canvas: new.clone() }];
    if (new.width, new.height) != (old.width, old.height) {
        for scene in &workspace.scenes {
            for object in scene.objects.iter().filter(|l| l.parent.is_none()) {
                if let Some(l) = object.layouts.get(&old.id) {
                    let layout = crate::reframe::reframe(l, old, new);
                    commands.push(Command::SetLayout { scene: scene.id, object: object.id, canvas: old.id, layout });
                }
            }
        }
    }
    commands
}

/// Cloudflare's public speed test: it takes the bytes and answers when they've all arrived.
const SPEED_TEST: &str = "https://speed.cloudflare.com/__up";

/// Measures the upload, in kbps: random bytes (nothing else) to a speed-test server, about
/// eight seconds. Blocks: call it off the main thread.
pub fn upload_kbps() -> Result<u32, String> {
    let agent = ureq::Agent::config_builder()
        .tls_config(lightair_live::net::tls_config())
        .timeout_global(Some(Duration::from_secs(40)))
        .http_status_as_error(false)
        .build()
        .new_agent();
    // a megabyte to estimate, then about six seconds' worth
    let estimate = send(&agent, 1 << 20)?;
    let bytes = (estimate / 8.0 * 6.0).clamp(2e6, 40e6) as usize;
    let bps = send(&agent, bytes)?;
    Ok((bps / 1000.0) as u32)
}

/// Bits a second for `bytes` sent, timed until the server answered (so the connection's own
/// buffer doesn't flatter it).
fn send(agent: &ureq::Agent, bytes: usize) -> Result<f64, String> {
    let mut body = vec![0u8; bytes];
    let _ = getrandom::fill(&mut body);
    let start = Instant::now();
    let res = agent
        .post(SPEED_TEST)
        .header("Content-Type", "application/octet-stream")
        .header("User-Agent", &format!("Lightair/{}", env!("CARGO_PKG_VERSION")))
        .send(&body[..])
        .map_err(|e| format!("The test couldn't reach its server ({e})."))?;
    if !res.status().is_success() {
        return Err(format!("The test's server refused it (HTTP {}).", res.status().as_u16()));
    }
    Ok(bytes as f64 * 8.0 / start.elapsed().as_secs_f64().max(0.001))
}
