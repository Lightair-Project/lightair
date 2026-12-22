//! Screens (displays, windows, apps; games on Windows) and cameras captured by Lightair itself
//! (`lightair-capture`: ScreenCaptureKit and AVFoundation on macOS; Windows Graphics Capture,
//! Desktop Duplication and Media Foundation on Windows) for the compositor.
//!
//! - **One capture per source**, shared by every canvas's compositor. A compositor says which
//!   sources the scenes it draws show ([`want`]); a capture runs while any compositor wants it and
//!   is let go a second after none does, so a scene being rebuilt or a switch's hand-over
//!   doesn't restart it.
//! - **Off the compositor's and the main thread.** Starting, changing and stopping a capture can
//!   block (the window server answering, a camera opening or closing), so a thread of this
//!   module's own looks after the captures and each start, change and stop runs on a short-lived
//!   thread. Nothing here asks the user for access: a capture starts only once screen recording or
//!   the camera is already allowed, and until then the source isn't drawn. Nothing is listed or
//!   opened at startup: only when a compositor draws the source.
//! - **Pictures.** Each new frame (a BGRA IOSurface-backed pixel buffer, never copied) becomes the
//!   source's newest picture ([`frame`]) and is published by the source's id
//!   (`bridge::publish_capture`, for a Studio take recording it). On macOS a camera or capture
//!   card is asked for its own 4:2:0 pictures (`420v`/`420f`) and each is made BGRA on the GPU
//!   with the colour range and matrix its Capture settings choose (`capture_yuv`; Auto: what the
//!   picture says of itself).
//! - **The Inspector's Capture settings** (settings keys): `fps` (a number; absent, Auto: the
//!   canvases' fastest), `buffering` (bool), a camera's `height` (the short side; absent, Auto)
//!   and `color_range` (`"partial"`, `"full"`; absent or `"default"`, Auto) and `color_space`
//!   (`"709"`, `"601"`; absent or `"default"`, Auto), a screen's `cursor`. The colour and
//!   Buffering change a running capture without starting it again (on Windows a camera's colour
//!   starts it again). [`status`] is what runs: its size, rate and format, and the delay from the
//!   device's timestamp to Lightair, averaged over a second.
//! - **Buffering** (off by default): pictures are held and handed on at an even delay from when
//!   they were taken, so uneven arrival (a USB capture card's) evens out: the delay is the
//!   lowest arrival delay of the last second plus a buffer sized from that second's jitter (one
//!   and a half times it, from one to three frames). On Windows a frame is the
//!   capture's shared Direct3D 11 texture (or, from some cameras, bytes), copied on the GPU into
//!   one of Lightair's own pictures (`lightair_host::buffers::Copier`, after waiting on the GPU
//!   for the capture's shared fence): the capture gets its texture back at once.
//! - **Windows's settings:** a display is its monitor's device path (none, or a Mac's display:
//!   the primary monitor); a window, an app or a game is OBS's window string
//!   (`title:class:executable`), the window found again when its capture starts; a camera is
//!   Media Foundation's symbolic link, or OBS's DirectShow id (`name:path`) of an older
//!   project.
//! - **Muxed devices** (an iPhone's or iPad's screen by cable, some capture cards: pictures and
//!   sound in one stream) are captured as any camera.
//! - **A camera's own sound** (macOS: a muxed device's, or the audio device a capture card has
//!   beside its video) is captured in the same session as its pictures, stamped on the same
//!   clock, while a mixer track takes the source (its plan's `sound`; adding or removing the track
//!   starts the capture again, so a webcam's microphone isn't opened for nothing). It goes into the
//!   slot the host registered for the camera with the mixer (`audio_host::slot_of`).
//! - **What isn't captured:** screens and cameras before access is given, and a capture that couldn't start or ended by itself (a window closed, a
//!   camera unplugged), tried again every few seconds. The compositor draws no picture of such a
//!   source meanwhile.
//!
//! The pointer: a capture draws the system's pointer as the source's `cursor` setting says,
//! except while Lightair draws its own (the drawn pointer effect, or a scene's screen look that
//! draws or hides it).

use std::collections::HashMap;
#[cfg(target_os = "macos")]
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use std::collections::VecDeque;
use std::sync::Weak;

use lightair_capture::{Error, Frame, PixelFormat, VideoSink, camera, screen};
use lightair_host::bridge;
use lightair_model::{Id, Source, Workspace, kinds};
#[cfg(target_os = "macos")]
use objc2_core_foundation::CFRetained;
#[cfg(target_os = "macos")]
use objc2_core_video::CVPixelBuffer;
use parking_lot::{Condvar, Mutex};

/// How long a capture keeps running once no compositor wants it.
const LINGER: Duration = Duration::from_secs(1);
/// How often the captures are looked after.
const PERIOD: Duration = Duration::from_millis(50);
/// A capture that ended by itself (a window closed, a camera unplugged) is tried again after this.
const RETRY_ENDED: Duration = Duration::from_secs(3);
/// Pixel buffers a screen capture may have in flight: the newest picture, the one a Studio take
/// records, one per compositor drawing it, the looks' analysis, and spares for the window
/// server.
#[cfg(target_os = "macos")]
const SCREEN_QUEUE_DEPTH: u32 = 8;
/// Windows: shared textures a screen capture may have in flight (each is copied into Lightair's
/// own picture as it arrives, and given back at once).
#[cfg(windows)]
const SCREEN_QUEUE_DEPTH: u32 = 4;
/// Screen captures with Buffering on may hold this many pictures more.
#[cfg(target_os = "macos")]
const BUFFERED_EXTRA: u32 = 4;
/// Buffering holds at most this many pictures (the oldest are let go).
const BUFFERED_MAX: usize = 8;
/// A delay from the device's timestamp to Lightair beyond this is taken as a timestamp on
/// another clock, not a delay.
const DELAY_SANE_NS: i64 = 1_000_000_000;
/// A window capture's picture follows the window's size when they differ by more than this
/// (pixels).
const RESIZE_SLACK: u32 = 2;

// ---------------------------------------------------------------- what a capture is

/// What a screen capture takes.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Aim {
    /// A display by its UUID or device path ("" for the main display), a window by its id, or
    /// an app's windows.
    Target(screen::Target),
    /// Windows: a window by OBS's window string, found when its capture starts.
    #[cfg(windows)]
    Window(String),
    /// Windows: a game, by its executable (its file name), captured as the game capture sees
    /// fit.
    #[cfg(windows)]
    Game(String),
    /// Windows: a game with none chosen: whatever application is full screen in front.
    #[cfg(windows)]
    AnyGame,
}

/// What a source's capture is: what it takes and how.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Plan {
    Screen {
        aim: Aim,
        /// Lightair's own windows left out of a display capture (`hide_obs`).
        exclude_own: bool,
        fps: u32,
        /// The system's pointer drawn into the picture.
        cursor: bool,
        buffering: bool,
        /// A display capture without the desktop's icons, the menu bar, the notch's strip.
        hide_icons: bool,
        hide_menubar: bool,
        hide_notch: bool,
        /// Captured in HDR, 16-bit float (macOS, while a canvas is HDR): an HDR canvas keeps the
        /// display's HDR, an SDR one shows it clipped at SDR white as before.
        hdr: bool,
    },
    Camera {
        device: String,
        /// The short side asked for (`height`, or the preset of an older project).
        height: Option<u32>,
        /// The frame rate asked for: `fps`, else the canvases' fastest (the camera's format
        /// nearest it).
        fps: f64,
        colour: Colour,
        buffering: bool,
        /// A mixer track takes its sound: its own sound is captured too, when it has some.
        sound: bool,
        /// Interlaced pictures made whole (`deinterlace`, `field_order`).
        deint: Deint,
    },
}

/// A camera's deinterlacing (macOS: Windows' capture doesn't deinterlace yet).
pub(crate) type Deint = lightair_host::deinterlace::Setting;

/// How a camera's 4:2:0 pictures are read: `None` is Auto (what the picture says).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Colour {
    /// Full range (0–255) rather than limited (16–235).
    pub(crate) full_range: Option<bool>,
    pub(crate) matrix: Option<Matrix>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Matrix {
    Bt709,
    Bt601,
}

impl Colour {
    /// From a source's settings: `color_range` (`"partial"`, `"full"`; an older project's 1 and
    /// 2) and `color_space` (`"709"`, `"601"`; an older project's 2 and 1).
    fn of(s: &serde_json::Value) -> Colour {
        let full_range = match &s["color_range"] {
            serde_json::Value::String(r) if r == "full" => Some(true),
            serde_json::Value::String(r) if r == "partial" || r == "limited" => Some(false),
            v => match v.as_i64() {
                Some(2) => Some(true),
                Some(1) => Some(false),
                _ => None,
            },
        };
        let matrix = match &s["color_space"] {
            serde_json::Value::String(m) if m == "709" => Some(Matrix::Bt709),
            serde_json::Value::String(m) if m == "601" => Some(Matrix::Bt601),
            v => match v.as_i64() {
                Some(2) => Some(Matrix::Bt709),
                Some(1) => Some(Matrix::Bt601),
                _ => None,
            },
        };
        Colour { full_range, matrix }
    }
}

impl Plan {
    /// The capture of `source` (in `ws`), when it's a screen or a camera Lightair captures
    /// itself; `None` for every other kind, and for a screen or camera with nothing chosen.
    /// `own_pointer`: an object showing it draws (or hides) the pointer itself, so the capture
    /// leaves the system's out.
    pub(crate) fn of(source: &Source, ws: &Workspace, own_pointer: bool) -> Option<Plan> {
        let s = &source.settings;
        let fps = match s["fps"].as_f64().filter(|f| *f > 0.0) {
            Some(chosen) => chosen.clamp(1.0, 240.0),
            None => auto_fps(ws),
        };
        let buffering = s["buffering"].as_bool().unwrap_or(false);
        let text = |key: &str| match &s[key] {
            serde_json::Value::String(t) if !t.trim().is_empty() => Some(t.trim().to_string()),
            serde_json::Value::Number(n) => Some(n.to_string()),
            _ => None,
        };
        match source.kind.as_str() {
            kinds::SCREEN => {
                let mode = s["mode"].as_i64().unwrap_or(kinds::DISPLAY);
                let display = cfg!(target_os = "macos") && mode == kinds::DISPLAY;
                let aim = screen_aim(mode, text)?;
                Some(Plan::Screen {
                    aim,
                    exclude_own: s["hide_obs"].as_bool().unwrap_or(false),
                    // a raw take's rate, when the screen is recorded at more (Capture › Raw
                    // take), so a take starts at it
                    fps: (fps.ceil() as u32).max(kinds::take_fps(s).unwrap_or(0)),
                    cursor: s["cursor"].as_bool().unwrap_or(true) && !own_pointer,
                    buffering,
                    hide_icons: display && s["hide_icons"].as_bool().unwrap_or(false),
                    hide_menubar: display && s["hide_menubar"].as_bool().unwrap_or(false),
                    hide_notch: display && s["hide_notch"].as_bool().unwrap_or(false),
                    hdr: cfg!(target_os = "macos") && ws.canvases.iter().any(|c| ws.canvas_colour(c.id).is_hdr()),
                })
            }
            kinds::CAMERA => {
                let device = text("device").filter(|d| d != "default")?;
                let height = s["height"].as_u64().map(|h| h as u32).or_else(|| preset_height(s));
                let sound = cfg!(target_os = "macos") && ws.tracks.iter().any(|t| t.source == source.id);
                Some(Plan::Camera {
                    device,
                    height,
                    fps,
                    colour: Colour::of(s),
                    buffering,
                    sound,
                    deint: Deint::from_json(s),
                })
            }
            _ => None,
        }
    }

    /// Whether `self` differs from `other` only in what the sink does (Buffering; on macOS a
    /// camera's colour): the running capture keeps going.
    fn same_capture(&self, other: &Plan) -> bool {
        match (self, other) {
            (
                Plan::Camera { device: a, height: ha, fps: fa, colour: ca, sound: sa, .. },
                Plan::Camera { device: b, height: hb, fps: fb, colour: cb, sound: sb, .. },
            ) => a == b && ha == hb && fa == fb && sa == sb && (cfg!(target_os = "macos") || ca == cb),
            _ => false,
        }
    }

    /// One capture for two canvases that show it: what both can draw from (the pointer left out
    /// when either draws its own, the faster rate).
    fn agree(&mut self, other: &Plan) {
        if let (Plan::Screen { cursor, fps, .. }, Plan::Screen { cursor: c, fps: f, .. }) = (self, other) {
            *cursor &= c;
            *fps = (*fps).max(*f);
        }
    }

    fn buffering(&self) -> bool {
        match self {
            Plan::Screen { buffering, .. } | Plan::Camera { buffering, .. } => *buffering,
        }
    }

    fn colour(&self) -> Colour {
        match self {
            Plan::Camera { colour, .. } => *colour,
            Plan::Screen { .. } => Colour::default(),
        }
    }

    fn deint(&self) -> Deint {
        match self {
            Plan::Camera { deint, .. } => *deint,
            Plan::Screen { .. } => Deint::default(),
        }
    }

    /// Whether `self` can be had from a running capture of `other` by changing its frame rate or
    /// pointer (the same screen target), rather than starting again.
    fn reconfigures(&self, other: &Plan) -> bool {
        match (self, other) {
            (
                Plan::Screen { aim: a, exclude_own: ea, hide_icons: ia, hide_menubar: ma, hide_notch: na, .. },
                Plan::Screen { aim: b, exclude_own: eb, hide_icons: ib, hide_menubar: mb, hide_notch: nb, .. },
            ) => a == b && ea == eb && ia == ib && ma == mb && na == nb,
            _ => false,
        }
    }

    fn is_window(&self) -> bool {
        match self {
            Plan::Screen { aim: Aim::Target(screen::Target::Window(_)), .. } => true,
            #[cfg(windows)]
            Plan::Screen { aim: Aim::Window(_), .. } => true,
            _ => false,
        }
    }
}

/// Auto's frame rate: the canvases' fastest (60 with none).
pub fn auto_fps(ws: &Workspace) -> f64 {
    let fps = ws.canvases.iter().map(|c| c.fps()).fold(0.0, f64::max);
    if fps > 0.0 { fps.clamp(1.0, 240.0) } else { 60.0 }
}

/// What a screen source in `mode` takes, from its settings (`text`); `None` with nothing chosen.
#[cfg(target_os = "macos")]
fn screen_aim(mode: i64, text: impl Fn(&str) -> Option<String>) -> Option<Aim> {
    Some(Aim::Target(match mode {
        // a game is a window here
        kinds::WINDOW | kinds::GAME => screen::Target::Window(text("window")?.parse().ok()?),
        kinds::APP => screen::Target::App { bundle: text("app")?, display: text("display") },
        _ => screen::Target::Display(text("display").unwrap_or_default()),
    }))
}

/// What a screen source in `mode` takes, from its settings (`text`); `None` with nothing chosen.
/// A window, app or game is OBS's window string (a window's id is taken too); an app or game
/// by its executable. A game with none chosen is "any full-screen application".
#[cfg(windows)]
fn screen_aim(mode: i64, text: impl Fn(&str) -> Option<String>) -> Option<Aim> {
    use lightair_host::displays::parse_window_string;
    let exe = |value: String| match parse_window_string(&value) {
        Some((_, _, exe)) => exe,
        None => value,
    };
    Some(match mode {
        kinds::WINDOW => {
            let window = text("window")?;
            match window.parse() {
                Ok(id) => Aim::Target(screen::Target::Window(id)),
                Err(_) => Aim::Window(window),
            }
        }
        kinds::APP => Aim::Target(screen::Target::App { bundle: exe(text("app")?), display: None }),
        kinds::GAME => match text("window") {
            Some(window) => Aim::Game(exe(window)),
            None => Aim::AnyGame,
        },
        _ => Aim::Target(screen::Target::Display(text("display").unwrap_or_default())),
    })
}

/// The short side an older project's camera preset asks for (`use_preset` with `preset`; on
/// Windows, `res_type` 1 with `resolution`).
fn preset_height(s: &serde_json::Value) -> Option<u32> {
    if s["res_type"].as_i64() == Some(1) {
        let (w, h) = s["resolution"].as_str()?.split_once('x')?;
        let (w, h): (u32, u32) = (w.trim().parse().ok()?, h.trim().parse().ok()?);
        return Some(w.min(h));
    }
    if s["use_preset"].as_bool() != Some(true) {
        return None;
    }
    match s["preset"].as_str()? {
        "AVCaptureSessionPreset640x480" => Some(480),
        "AVCaptureSessionPreset960x540" => Some(540),
        "AVCaptureSessionPreset1280x720" => Some(720),
        "AVCaptureSessionPreset1920x1080" => Some(1080),
        "AVCaptureSessionPreset3840x2160" => Some(2160),
        _ => None,
    }
}

/// Whether `source` is a screen that would show the system's pointer but whose capture leaves it
/// out now, for another object showing it that draws its own: one shown as captured then has a
/// plain pointer drawn on it.
pub(crate) fn pointer_left_out(source: &Source) -> bool {
    source.kind == kinds::SCREEN
        && source.settings["cursor"].as_bool().unwrap_or(true)
        && matches!(HOST.lock().entries.get(&source.id).map(|e| &e.plan), Some(Plan::Screen { cursor: false, .. }))
}

/// The screen capture's settings for `plan` at `size` (`None`: the target's own).
fn screen_config(plan: &Plan, size: Option<(u32, u32)>) -> Option<screen::Config> {
    let Plan::Screen {
        exclude_own,
        fps,
        cursor,
        buffering,
        hide_icons,
        hide_menubar,
        hide_notch,
        hdr,
        ..
    } = plan
    else {
        return None;
    };
    // pictures held by Buffering are more in flight
    #[cfg(target_os = "macos")]
    let queue_depth = SCREEN_QUEUE_DEPTH + if *buffering { BUFFERED_EXTRA } else { 0 };
    #[cfg(windows)]
    let queue_depth = {
        let _ = buffering;
        SCREEN_QUEUE_DEPTH
    };
    Some(screen::Config {
        size,
        fps: *fps,
        format: if *hdr { PixelFormat::RgbaF16 } else { PixelFormat::Bgra },
        cursor: *cursor,
        exclude_own: *exclude_own,
        hide_icons: *hide_icons,
        hide_menubar: *hide_menubar,
        hide_notch: *hide_notch,
        queue_depth,
        // Windows Graphics Capture, Desktop Duplication where it isn't there
        #[cfg(windows)]
        backend: screen::Backend::Auto,
    })
}

// ---------------------------------------------------------------- pictures

/// A captured picture: BGRA; IOSurface-backed as the capture made it (macOS), or a copy of it
/// in a shared texture (Windows).
#[derive(Clone)]
pub(crate) struct Captured {
    pub(crate) buffer: bridge::Buffer,
    /// Counts the capture's frames: a different value is a new picture.
    pub(crate) serial: u64,
    /// When the capture took it, on Lightair's clock (ns): its presentation time.
    pub(crate) taken_ns: i64,
    /// When it reached Lightair (ns, the same clock).
    pub(crate) arrived_ns: i64,
    /// When it became the source's newest picture (ns, the same clock).
    pub(crate) shown_ns: i64,
}

impl Captured {
    /// As a picture for the keyers and the looks: bare, without the source's effects.
    pub(crate) fn picture(&self) -> bridge::Picture {
        bridge::Picture { buffer: self.buffer.clone(), serial: self.serial }
    }
}

// SAFETY: CoreVideo's buffers are reference counted thread-safely, and a captured picture isn't
// written again once it's handed over.
#[cfg(target_os = "macos")]
unsafe impl Send for Captured {}
#[cfg(target_os = "macos")]
unsafe impl Sync for Captured {}

/// What a running capture's sink shares with the rest.
pub(crate) struct Latest {
    /// The newest picture, and whether pictures are still taken (false once the capture is
    /// being let go: a late frame isn't published after the capture was let go).
    frame: Mutex<(bool, Option<Captured>)>,
    serial: AtomicU64,
    /// The capture ended by itself.
    ended: AtomicBool,
    /// A window capture: the size its picture should be to fit the window (w << 32 | h; 0 none).
    resize: AtomicU64,
    /// The size the screen capture was last asked for (w << 32 | h; 0: the target's own).
    size: AtomicU64,
    /// A change of size or settings is under way.
    changing: AtomicBool,
    /// What the sink does that changes without starting the capture again.
    live: Mutex<Live>,
    /// Delays measured, and Buffering's hold.
    stats: Mutex<Stats>,
    /// Buffering's held pictures, while it's on (its thread hands them on).
    pacer: Mutex<Option<Arc<Pacer>>>,
    /// What the newest 4:2:0 picture said of itself (macOS cameras).
    #[cfg(target_os = "macos")]
    seen: Mutex<Option<crate::capture_yuv::Seen>>,
}

#[derive(Debug, Clone, Copy, Default)]
struct Live {
    /// (read by the sink on macOS; on Windows the capture reads it as it starts)
    #[cfg_attr(windows, allow(dead_code))]
    colour: Colour,
    buffering: bool,
    /// (read by the sink on macOS)
    #[cfg_attr(windows, allow(dead_code))]
    deint: Deint,
}

/// Delays from the device's timestamps to Lightair, a second at a time.
#[derive(Debug, Default)]
struct Stats {
    /// This second so far: since when (arrival, ns), pictures, their delays' sum, least and most,
    /// and the gaps between their timestamps.
    since: i64,
    count: u32,
    sum: i64,
    least: i64,
    most: i64,
    last_taken: Option<i64>,
    gaps: i64,
    gap_count: u32,
    /// The last whole second: the average delay (ns), the least, and the frame interval.
    average: Option<i64>,
    lowest: i64,
    interval: i64,
    /// Buffering: how long after its timestamp a picture is handed on (ns; 0 until measured).
    hold: i64,
}

impl Stats {
    /// A picture taken at `taken` (ns) reached Lightair at `arrived`.
    fn measure(&mut self, taken: i64, arrived: i64) {
        let delay = arrived - taken;
        if !(0..DELAY_SANE_NS).contains(&delay) {
            return;
        }
        if self.count == 0 {
            self.since = arrived;
            self.least = delay;
            self.most = delay;
        }
        self.count += 1;
        self.sum += delay;
        self.least = self.least.min(delay);
        self.most = self.most.max(delay);
        if let Some(last) = self.last_taken
            && taken > last
            && taken - last < DELAY_SANE_NS
        {
            self.gaps += taken - last;
            self.gap_count += 1;
        }
        self.last_taken = Some(taken);
        // until a whole second is measured: the most delay so far and a frame
        if self.average.is_none() {
            let gap = if self.gap_count > 0 { self.gaps / self.gap_count as i64 } else { 16_666_667 };
            self.hold = self.most + gap;
        }
        if arrived - self.since >= 1_000_000_000 {
            self.average = Some(self.sum / self.count as i64);
            self.lowest = self.least;
            if self.gap_count > 0 {
                self.interval = self.gaps / self.gap_count as i64;
            }
            let interval = if self.interval > 0 { self.interval } else { 16_666_667 };
            let jitter = self.most - self.least;
            let buffer = (jitter * 3 / 2 + 2_000_000).clamp(interval, interval * 3);
            let target = self.least + buffer;
            // up at once (a late picture shown late is the jerk this is for); down slowly
            self.hold =
                if target >= self.hold || self.hold == 0 { target } else { (self.hold - 2_000_000).max(target) };
            self.count = 0;
            self.sum = 0;
            self.gaps = 0;
            self.gap_count = 0;
        }
    }
}

/// Buffering: pictures waiting to be handed on, oldest first, with when each was taken (ns).
#[derive(Default)]
struct Pacer {
    held: Mutex<VecDeque<(i64, Captured)>>,
    bell: Condvar,
}

impl Latest {
    fn new(plan: &Plan) -> Arc<Latest> {
        Arc::new(Latest {
            frame: Mutex::new((true, None)),
            serial: AtomicU64::new(0),
            ended: AtomicBool::new(false),
            resize: AtomicU64::new(0),
            size: AtomicU64::new(0),
            changing: AtomicBool::new(false),
            live: Mutex::new(Live { colour: plan.colour(), buffering: plan.buffering(), deint: plan.deint() }),
            stats: Mutex::new(Stats::default()),
            pacer: Mutex::new(None),
            #[cfg(target_os = "macos")]
            seen: Mutex::new(None),
        })
    }

    /// Takes `plan`'s colour and Buffering from now on.
    fn apply(&self, plan: &Plan) {
        *self.live.lock() = Live { colour: plan.colour(), buffering: plan.buffering(), deint: plan.deint() };
        if let Some(pacer) = self.pacer.lock().as_ref() {
            pacer.bell.notify_all();
        }
    }

    /// No more pictures are taken, and the source's published picture is let go.
    fn let_go(&self, source: Id) {
        let mut f = self.frame.lock();
        f.0 = false;
        let old = f.1.take();
        bridge::release_capture(source);
        drop(f);
        drop(old);
        self.stop_pacing();
    }

    /// No more pictures are taken, but the source's published picture stays: another capture of
    /// the same source is starting.
    fn quiet(&self) {
        let mut f = self.frame.lock();
        f.0 = false;
        let old = f.1.take();
        drop(f);
        drop(old);
        self.stop_pacing();
    }

    fn stop_pacing(&self) {
        if let Some(pacer) = self.pacer.lock().take() {
            pacer.held.lock().clear();
            pacer.bell.notify_all();
        }
    }

    fn asked_size(&self) -> Option<(u32, u32)> {
        unpack(self.size.load(Ordering::Acquire))
    }

    /// `captured` becomes the source's newest picture (unless pictures aren't taken now).
    fn publish(&self, source: Id, mut captured: Captured) {
        let mut f = self.frame.lock();
        if !f.0 {
            return;
        }
        captured.shown_ns = lightair_host::clock::now_ns() as i64;
        bridge::publish_capture(source, &captured.buffer, captured.shown_ns);
        let old = f.1.replace(captured);
        drop(f);
        drop(old);
        ring();
    }

    /// `captured` is shown now, or held until its time with Buffering on.
    pub(crate) fn route(self: &Arc<Latest>, source: Id, captured: Captured) {
        if self.live.lock().buffering {
            self.hold(source, captured);
        } else {
            self.publish(source, captured);
        }
    }

    /// Buffering: `captured` is held until its time (a thread hands it on).
    fn hold(self: &Arc<Latest>, source: Id, captured: Captured) {
        let pacer = {
            let mut slot = self.pacer.lock();
            match slot.as_ref() {
                Some(p) => p.clone(),
                None => {
                    let pacer = Arc::new(Pacer::default());
                    let (weak, p) = (Arc::downgrade(self), pacer.clone());
                    let spawned = std::thread::Builder::new()
                        .name("lightair-capture-buffer".into())
                        .spawn(move || pace(source, weak, p));
                    if spawned.is_err() {
                        drop(slot);
                        // no thread: shown at once, as without Buffering
                        self.publish(source, captured);
                        return;
                    }
                    *slot = Some(pacer.clone());
                    pacer
                }
            }
        };
        // a timestamp on another clock: held from when it arrived instead
        let taken = if (0..DELAY_SANE_NS).contains(&(captured.arrived_ns - captured.taken_ns)) {
            captured.taken_ns
        } else {
            captured.arrived_ns - self.stats.lock().lowest
        };
        let mut held = pacer.held.lock();
        held.push_back((taken, captured));
        while held.len() > BUFFERED_MAX {
            held.pop_front();
        }
        drop(held);
        pacer.bell.notify_all();
    }
}

/// Buffering's thread: hands each held picture on once it's `hold` old, until the capture is let
/// go or Buffering turned off (what's still held then is let go: newer pictures are shown at
/// once).
fn pace(source: Id, latest: Weak<Latest>, pacer: Arc<Pacer>) {
    let mut held = pacer.held.lock();
    loop {
        let Some(l) = latest.upgrade() else { return };
        let current = l.pacer.lock().as_ref().is_some_and(|p| Arc::ptr_eq(p, &pacer));
        if !current || !l.live.lock().buffering {
            held.clear();
            let mut slot = l.pacer.lock();
            if slot.as_ref().is_some_and(|p| Arc::ptr_eq(p, &pacer)) {
                *slot = None;
            }
            return;
        }
        let hold = l.stats.lock().hold;
        let now = lightair_host::clock::now_ns() as i64;
        match held.front() {
            Some((taken, _)) if now >= taken + hold => {
                let (_, captured) = held.pop_front().expect("a held picture");
                parking_lot::MutexGuard::unlocked(&mut held, || l.publish(source, captured));
            }
            Some((taken, _)) => {
                let wait = Duration::from_nanos((taken + hold - now).clamp(0, 500_000_000) as u64);
                drop(l);
                pacer.bell.wait_for(&mut held, wait);
            }
            None => {
                drop(l);
                pacer.bell.wait_for(&mut held, Duration::from_millis(250));
            }
        }
    }
}

/// What a source's capture runs now, for the Inspector.
#[derive(Debug, Clone, PartialEq)]
pub struct CaptureStatus {
    /// The newest picture's size.
    pub size: (u32, u32),
    /// The frame rate asked of the device.
    pub fps: f64,
    /// A camera's format as the device sends it ("420v", "yuvs", "jpeg").
    pub format: Option<String>,
    /// A camera's delay from its timestamp to Lightair, averaged over the last second (ms).
    pub delay_ms: Option<f64>,
    /// With Buffering on: how much longer pictures are held, on average (ms).
    pub buffering_ms: Option<f64>,
    /// What a camera's pictures say of themselves (Auto): full range, and the matrix's name.
    pub full_range: Option<bool>,
    pub matrix: Option<&'static str>,
}

/// What `source`'s capture runs now; `None` while it isn't captured.
pub fn status(source: Id) -> Option<CaptureStatus> {
    let (running, latest) = {
        let host = HOST.lock();
        let entry = host.entries.get(&source)?;
        let State::Running(running) = &entry.state else { return None };
        (running.clone(), entry.latest.clone())
    };
    let size = latest.frame.lock().1.as_ref().map(|c| crate::buffer_gpu::size(&c.buffer))?;
    let (fps, format, camera) = match &*running {
        Running::Camera(c) => (c.fps(), Some(c.format().fourcc_text().trim().to_string()), true),
        Running::Screen(_) => (0.0, None, false),
        #[cfg(all(target_os = "macos", feature = "test-hooks"))]
        Running::Film(_) => (0.0, None, false),
        #[cfg(windows)]
        Running::Game(_) | Running::AnyGame(_) => (0.0, None, false),
    };
    let fps = if camera {
        fps
    } else {
        match HOST.lock().entries.get(&source).map(|e| e.plan.clone()) {
            Some(Plan::Screen { fps, .. }) => fps as f64,
            _ => 0.0,
        }
    };
    let (delay_ms, buffering_ms) = {
        let stats = latest.stats.lock();
        let delay = stats.average.map(|a| a as f64 / 1e6);
        let buffering = (latest.live.lock().buffering && stats.hold > 0)
            .then(|| ((stats.hold - stats.average.unwrap_or(stats.lowest)) as f64 / 1e6).max(0.0));
        (delay.filter(|_| camera), buffering)
    };
    #[cfg(target_os = "macos")]
    let (full_range, matrix) = match *latest.seen.lock() {
        Some(seen) => (Some(seen.full_range), Some(crate::capture_yuv::matrix_name(seen.matrix))),
        None => (None, None),
    };
    #[cfg(windows)]
    let (full_range, matrix) = match &*running {
        Running::Camera(c) => windows_colour(c),
        _ => (None, None),
    };
    Some(CaptureStatus { size, fps, format, delay_ms, buffering_ms, full_range, matrix })
}

/// Rung on each new captured picture, so a compositor drawing its source draws it at once rather
/// than at its next beat (`wait`).
static BELL: LazyLock<(Mutex<u64>, Condvar)> = LazyLock::new(|| (Mutex::new(0), Condvar::new()));

/// Wakes whoever waits for a picture ([`wait`]).
pub(crate) fn ring() {
    let (rung, bell) = &*BELL;
    *rung.lock() += 1;
    bell.notify_all();
}

/// How many pictures have been captured so far, for [`wait`].
pub(crate) fn rung() -> u64 {
    *BELL.0.lock()
}

/// Waits until a picture newer than `seen` ([`rung`]) is captured, or `until`; what [`rung`]
/// says then.
pub(crate) fn wait(seen: u64, until: Instant) -> u64 {
    let (rung, bell) = &*BELL;
    let mut n = rung.lock();
    if *n == seen {
        let _ = bell.wait_until(&mut n, until);
    }
    *n
}

/// The serial of `source`'s newest picture, while Lightair captures it.
pub(crate) fn serial(source: Id) -> Option<u64> {
    let host = HOST.lock();
    let entry = host.entries.get(&source)?;
    entry.latest.frame.lock().1.as_ref().map(|c| c.serial)
}

fn pack((w, h): (u32, u32)) -> u64 {
    ((w as u64) << 32) | h as u64
}

fn unpack(v: u64) -> Option<(u32, u32)> {
    (v != 0).then_some(((v >> 32) as u32, v as u32))
}

/// Where a capture delivers: its frames become the source's newest picture.
struct Sink {
    source: Id,
    latest: Arc<Latest>,
    window: bool,
    /// macOS: a camera's 4:2:0 pictures made BGRA.
    #[cfg(target_os = "macos")]
    yuv: crate::capture_yuv::ToBgra,
    /// macOS: interlaced pictures made whole, and what the newest said of its fields.
    #[cfg(target_os = "macos")]
    deint: crate::capture_yuv::FieldsOf,
    /// Windows: copies each frame into Lightair's own pictures.
    #[cfg(windows)]
    copier: lightair_host::buffers::Copier,
}

impl VideoSink for Sink {
    fn frame(&mut self, frame: Frame) {
        #[cfg(windows)]
        if frame.format != PixelFormat::Bgra {
            return;
        }
        if self.window {
            self.follow_window(&frame);
        }
        let arrived_ns = lightair_host::clock::now_ns() as i64;
        let taken_ns = frame.host_ns;
        let Some(buffer) = self.buffer_of(frame) else { return };
        // one picture, or (deinterlacing) a picture of each field, the second half a frame on
        #[cfg(target_os = "macos")]
        let pictures = self.deint.run(self.source, buffer, taken_ns, self.latest.live.lock().deint);
        #[cfg(windows)]
        let pictures = vec![(0i64, buffer)];
        for (n, (delay, buffer)) in pictures.into_iter().enumerate() {
            let serial = self.latest.serial.fetch_add(1, Ordering::AcqRel) + 1;
            if n == 0 {
                self.latest.stats.lock().measure(taken_ns, arrived_ns);
            }
            let captured = Captured { buffer, serial, taken_ns: taken_ns + delay, arrived_ns: arrived_ns + delay, shown_ns: 0 };
            #[cfg(target_os = "macos")]
            if delay > 0 {
                self.deint.later(&self.latest, self.source, delay, captured);
                continue;
            }
            self.latest.route(self.source, captured);
        }
    }

    fn stopped(&mut self, reason: &str) {
        tracing::info!(source = %self.source, reason, "capture: ended by itself; not drawn until it's back");
        self.latest.ended.store(true, Ordering::Release);
    }
}

impl Sink {
    /// The frame as Lightair's picture: the pixel buffer itself when it's BGRA; a camera's 4:2:0
    /// picture made BGRA with the colour chosen.
    #[cfg(target_os = "macos")]
    fn buffer_of(&mut self, frame: Frame) -> Option<bridge::Buffer> {
        let format = frame.format;
        let raw = NonNull::new(frame.into_raw().cast::<CVPixelBuffer>())?;
        // SAFETY: `into_raw` gave up the frame's reference, now this one's
        let buffer = unsafe { CFRetained::from_raw(raw) };
        self.deint.said = lightair_host::deinterlace::fields_of(&buffer);
        match format {
            // (an HDR screen: tagged linear by the capture, converted where it's drawn)
            PixelFormat::Bgra | PixelFormat::RgbaF16 | PixelFormat::HdrYcc444 => Some(buffer),
            PixelFormat::Nv12Video | PixelFormat::Nv12Full => {
                if !self.latest.frame.lock().0 {
                    return None;
                }
                let colour = self.latest.live.lock().colour;
                let (bgra, seen) = self.yuv.convert(buffer, colour)?;
                *self.latest.seen.lock() = Some(seen);
                Some(bgra)
            }
        }
    }

    /// The frame copied into Lightair's own picture (none while pictures aren't taken); the
    /// capture has its texture back once this returns.
    #[cfg(windows)]
    fn buffer_of(&mut self, frame: Frame) -> Option<bridge::Buffer> {
        use lightair_capture::Image;
        if !self.latest.frame.lock().0 {
            return None;
        }
        match frame.image() {
            Image::Texture(t) => {
                self.copier.copy(t.shared_handle(), frame.size, t.fence().map(|f| (f.handle, f.value)))
            }
            Image::Memory(m) => self.copier.from_memory(&m.data, m.stride, frame.size),
        }
    }

    /// A window drawn into a picture of another size (it was resized): the size that fits it,
    /// for the capture to be changed to (the window's content in points, ÷ how much it was
    /// scaled to fit, × the display's pixels to a point).
    fn follow_window(&self, frame: &Frame) {
        let (Some(content), Some(content_scale), Some(scale)) = (frame.content, frame.content_scale, frame.scale)
        else {
            return;
        };
        if content_scale <= 0.0 || scale <= 0.0 {
            return;
        }
        let px = |points: f64| ((points / content_scale * scale).round().clamp(16.0, 8192.0) as u32) & !1;
        let fits = (px(content.width), px(content.height));
        let (w, h) = frame.size;
        if fits.0.abs_diff(w) > RESIZE_SLACK || fits.1.abs_diff(h) > RESIZE_SLACK {
            self.latest.resize.store(pack(fits), Ordering::Release);
        }
    }
}

// ---------------------------------------------------------------- the captures

/// A running capture.
enum Running {
    Screen(screen::ScreenCapture),
    Camera(camera::CameraCapture),
    /// A film made here in its place (a check's).
    #[cfg(all(target_os = "macos", feature = "test-hooks"))]
    Film(crate::test_film::Film),
    #[cfg(windows)]
    Game(lightair_capture::game::GameCapture),
    #[cfg(windows)]
    AnyGame(lightair_capture::game::FullscreenCapture),
}

impl Running {
    /// What it captures at (for the log).
    fn describe(&self) -> String {
        match self {
            Running::Screen(c) => format!("screen {}x{}", c.size().0, c.size().1),
            #[cfg(all(target_os = "macos", feature = "test-hooks"))]
            Running::Film(f) => format!("a test film {}x{}", f.size.0, f.size.1),
            #[cfg(windows)]
            Running::Game(c) => format!("game {}x{}", c.size().0, c.size().1),
            #[cfg(windows)]
            Running::AnyGame(c) => format!("the full-screen application {}x{}", c.size().0, c.size().1),
            Running::Camera(c) => {
                let f = c.format();
                let sound = if c.has_sound() { ", with its sound" } else { "" };
                format!("camera {}x{} {} at {:.2} fps{sound}", f.size.0, f.size.1, f.fourcc_text(), c.fps())
            }
        }
    }
}

enum State {
    /// A thread is starting it.
    Starting,
    Running(Arc<Running>),
    /// Not captured: until then (`None`: until its plan changes).
    NotCaptured(Option<Instant>),
}

struct Entry {
    plan: Plan,
    /// Changes with each start, so a starting thread's late answer about an older one is let go.
    generation: u64,
    state: State,
    latest: Arc<Latest>,
    /// Since when no compositor wants it.
    unwanted_since: Option<Instant>,
}

/// Work done on a thread of its own (it may block).
enum Job {
    Start { source: Id, plan: Plan, generation: u64, latest: Arc<Latest> },
    Stop(Arc<Running>),
    Change { capture: Arc<Running>, config: screen::Config, latest: Arc<Latest> },
}

#[derive(Default)]
struct Host {
    /// What each compositor (by canvas) wants captured.
    wanted: HashMap<Id, HashMap<Id, Plan>>,
    entries: HashMap<Id, Entry>,
    generation: u64,
    started: bool,
}

static HOST: LazyLock<Mutex<Host>> = LazyLock::new(Default::default);

/// The compositor of `canvas` draws scenes showing these screens and cameras now (replacing what
/// it said before; empty when it draws nothing). Doesn't block.
pub(crate) fn want(canvas: Id, plans: HashMap<Id, Plan>) {
    let mut host = HOST.lock();
    if plans.is_empty() {
        host.wanted.remove(&canvas);
    } else {
        host.wanted.insert(canvas, plans);
    }
    if !host.started && !host.wanted.is_empty() {
        host.started = std::thread::Builder::new()
            .name("lightair-captures".into())
            .spawn(run)
            .map_err(|e| tracing::error!(%e, "capture: no thread; no screen or camera is captured"))
            .is_ok();
    }
}

/// `source`'s newest picture, while Lightair captures it.
pub(crate) fn frame(source: Id) -> Option<Captured> {
    let host = HOST.lock();
    let entry = host.entries.get(&source)?;
    if !matches!(entry.state, State::Running(_)) {
        return None;
    }
    entry.latest.frame.lock().1.clone()
}

/// The captures' thread: starts what's wanted, lets go of what isn't, follows changes.
fn run() {
    loop {
        std::thread::sleep(PERIOD);
        let jobs = HOST.lock().step(Instant::now());
        for job in jobs {
            spawn(job);
        }
    }
}

impl Host {
    /// Brings the captures in line with what's wanted at `now`; the work to do off this lock.
    fn step(&mut self, now: Instant) -> Vec<Job> {
        let mut jobs = Vec::new();
        let mut wanted: HashMap<Id, Plan> = HashMap::new();
        for plans in self.wanted.values() {
            for (id, plan) in plans {
                wanted.entry(*id).and_modify(|w| w.agree(plan)).or_insert_with(|| plan.clone());
            }
        }
        // not wanted for a while: let go
        let mut gone = Vec::new();
        for (id, entry) in self.entries.iter_mut() {
            if wanted.contains_key(id) {
                entry.unwanted_since = None;
            } else if now.duration_since(*entry.unwanted_since.get_or_insert(now)) >= LINGER {
                gone.push(*id);
            }
        }
        for id in gone {
            if let Some(entry) = self.entries.remove(&id) {
                entry.latest.let_go(id);
                if let State::Running(capture) = entry.state {
                    jobs.push(Job::Stop(capture));
                }
            }
        }
        for (id, plan) in wanted {
            let Some(entry) = self.entries.get_mut(&id) else {
                self.generation += 1;
                let latest = Latest::new(&plan);
                jobs.push(Job::Start {
                    source: id,
                    plan: plan.clone(),
                    generation: self.generation,
                    latest: latest.clone(),
                });
                self.entries.insert(
                    id,
                    Entry { plan, generation: self.generation, state: State::Starting, latest, unwanted_since: None },
                );
                continue;
            };
            if entry.plan != plan && plan.same_capture(&entry.plan) {
                // the colour or Buffering: the running capture keeps going
                entry.latest.apply(&plan);
                entry.plan = plan;
                continue;
            }
            if entry.plan != plan {
                // the same screen at another frame rate or with the pointer on or off: changed live
                if let State::Running(capture) = &entry.state
                    && plan.reconfigures(&entry.plan)
                    && !entry.latest.changing.load(Ordering::Acquire)
                    && let Some(config) = screen_config(&plan, entry.latest.asked_size())
                {
                    entry.latest.changing.store(true, Ordering::Release);
                    entry.latest.apply(&plan);
                    jobs.push(Job::Change { capture: capture.clone(), config, latest: entry.latest.clone() });
                    entry.plan = plan;
                    continue;
                }
                if matches!(entry.state, State::Running(_)) && plan.reconfigures(&entry.plan) {
                    // a change already under way: this one next time round
                    continue;
                }
                // anything else: started again (the last published picture stays meanwhile)
                entry.latest.quiet();
                if let State::Running(capture) = std::mem::replace(&mut entry.state, State::Starting) {
                    jobs.push(Job::Stop(capture));
                }
                self.generation += 1;
                entry.generation = self.generation;
                entry.latest = Latest::new(&plan);
                entry.plan = plan.clone();
                entry.state = State::Starting;
                jobs.push(Job::Start { source: id, plan, generation: entry.generation, latest: entry.latest.clone() });
                continue;
            }
            match &entry.state {
                State::Running(capture) if entry.latest.ended.load(Ordering::Acquire) => {
                    entry.latest.let_go(id);
                    jobs.push(Job::Stop(capture.clone()));
                    entry.state = State::NotCaptured(Some(now + RETRY_ENDED));
                }
                State::Running(capture) if entry.plan.is_window() && !entry.latest.changing.load(Ordering::Acquire) => {
                    // the window changed size: the picture follows
                    let Some(fits) = unpack(entry.latest.resize.swap(0, Ordering::AcqRel)) else { continue };
                    if entry.latest.asked_size() == Some(fits) {
                        continue;
                    }
                    if let Some(config) = screen_config(&entry.plan, Some(fits)) {
                        entry.latest.changing.store(true, Ordering::Release);
                        entry.latest.size.store(pack(fits), Ordering::Release);
                        jobs.push(Job::Change { capture: capture.clone(), config, latest: entry.latest.clone() });
                    }
                }
                State::NotCaptured(Some(at)) if now >= *at => {
                    self.generation += 1;
                    entry.generation = self.generation;
                    entry.latest = Latest::new(&entry.plan);
                    entry.state = State::Starting;
                    jobs.push(Job::Start {
                        source: id,
                        plan: entry.plan.clone(),
                        generation: entry.generation,
                        latest: entry.latest.clone(),
                    });
                }
                _ => {}
            }
        }
        jobs
    }
}

/// Runs `job` on a thread of its own.
fn spawn(job: Job) {
    let name = match &job {
        Job::Start { .. } => "lightair-capture-start",
        Job::Stop(_) => "lightair-capture-stop",
        Job::Change { .. } => "lightair-capture-change",
    };
    let spawned = std::thread::Builder::new().name(name.into()).spawn(move || match job {
        Job::Start { source, plan, generation, latest } => start(source, &plan, generation, latest),
        // (a camera's session stops before this returns)
        Job::Stop(capture) => drop(capture),
        Job::Change { capture, config, latest } => {
            let changed = match &*capture {
                Running::Screen(c) => c.reconfigure(&config),
                #[cfg(windows)]
                Running::Game(c) => c.reconfigure(&config),
                #[cfg(windows)]
                Running::AnyGame(c) => c.reconfigure(&config),
                Running::Camera(_) => Ok(()),
                #[cfg(all(target_os = "macos", feature = "test-hooks"))]
                Running::Film(f) => {
                    f.change(config.fps, config.cursor);
                    Ok(())
                }
            };
            if let Err(e) = changed {
                tracing::warn!(%e, "capture: couldn't change a screen capture");
            }
            latest.changing.store(false, Ordering::Release);
        }
    });
    if let Err(e) = spawned {
        tracing::error!(%e, "capture: no thread");
    }
}

/// Where a camera's own sound goes: the slot the host registered for the source with the mixer,
/// while a track takes it (looked up each block: the host makes it as the source's runtime).
#[cfg(target_os = "macos")]
struct CameraSound {
    source: Id,
}

#[cfg(target_os = "macos")]
impl lightair_capture::SoundSink for CameraSound {
    fn sound(&mut self, sound: &lightair_capture::Sound<'_>) {
        if let Some(slot) = lightair_host::audio_host::slot_of(self.source) {
            // stamped with its capture time: held to line up with the pictures
            slot.push_at(sound.samples, sound.channels, sound.rate, sound.host_ns);
        }
    }

    fn stopped(&mut self, reason: &str) {
        tracing::info!(source = %self.source, reason, "capture: a camera's sound ended by itself");
    }
}

/// Why a capture didn't start, and when to try again (`None`: not until its plan changes).
struct Refused {
    reason: String,
    retry: Option<Duration>,
}

impl From<Error> for Refused {
    fn from(e: Error) -> Refused {
        let retry = match &e {
            Error::Permission(_) | Error::Failed(_) => Some(Duration::from_secs(10)),
            Error::NotFound(_) => Some(Duration::from_secs(5)),
            Error::Unsupported(_) => None,
        };
        Refused { reason: e.to_string(), retry }
    }
}

/// Starts `source`'s capture (a thread of its own) and records the outcome, unless the plan was
/// changed or the capture let go meanwhile (then it's let go again at once).
fn start(source: Id, plan: &Plan, generation: u64, latest: Arc<Latest>) {
    let outcome = open(source, plan, &latest);
    let (unwanted, replaced) = {
        let mut host = HOST.lock();
        let replaced = host.entries.contains_key(&source);
        let unwanted = match (host.entries.get_mut(&source).filter(|e| e.generation == generation), outcome) {
            (Some(entry), Ok(capture)) => {
                tracing::info!(source = %source, how = capture.describe(), "capture: Lightair captures it");
                entry.state = State::Running(Arc::new(capture));
                None
            }
            (Some(entry), Err(refused)) => {
                tracing::info!(source = %source, reason = refused.reason, "capture: not captured");
                latest.let_go(source);
                entry.state = State::NotCaptured(refused.retry.map(|d| Instant::now() + d));
                None
            }
            (None, Ok(capture)) => Some(capture),
            (None, Err(_)) => None,
        };
        (unwanted, replaced)
    };
    // let go meanwhile, or another capture of the source started since: stopped here, off the
    // lock (its published picture let go only when nothing captures it now)
    if let Some(capture) = unwanted {
        if replaced {
            latest.quiet();
        } else {
            latest.let_go(source);
        }
        drop(capture);
    }
}

/// The film a check plays in place of `plan`'s screen or camera, when it names one.
#[cfg(all(target_os = "macos", feature = "test-hooks"))]
fn film(source: Id, plan: &Plan, latest: &Arc<Latest>) -> Option<crate::test_film::Film> {
    let (id, camera, fps, cursor) = match plan {
        Plan::Screen { aim: Aim::Target(screen::Target::Display(d)), fps, cursor, .. } => (d, false, *fps, *cursor),
        Plan::Camera { device, fps, .. } => (device, true, fps.ceil() as u32, false),
        _ => return None,
    };
    let latest = latest.clone();
    crate::test_film::Film::start(id, camera, fps, cursor, move |buffer| {
        let now = lightair_host::clock::now_ns() as i64;
        let serial = latest.serial.fetch_add(1, Ordering::AcqRel) + 1;
        latest.route(source, Captured { buffer, serial, taken_ns: now, arrived_ns: now, shown_ns: 0 });
    })
}

/// Opens `plan`'s capture into `latest`. Blocks; never asks for access.
fn open(source: Id, plan: &Plan, latest: &Arc<Latest>) -> Result<Running, Refused> {
    let later = |reason: &str| Refused { reason: reason.into(), retry: Some(Duration::from_secs(5)) };
    #[cfg(all(target_os = "macos", feature = "test-hooks"))]
    if let Some(film) = film(source, plan, latest) {
        return Ok(Running::Film(film));
    }
    let sink = Sink {
        source,
        latest: latest.clone(),
        window: plan.is_window(),
        #[cfg(target_os = "macos")]
        yuv: Default::default(),
        #[cfg(target_os = "macos")]
        deint: Default::default(),
        #[cfg(windows)]
        copier: lightair_host::buffers::Copier::new(),
    };
    // the capture's textures on the graphics adapter of Lightair's own pictures, so they can be
    // copied there
    #[cfg(windows)]
    lightair_capture::set_adapter(lightair_host::buffers::adapter());
    match plan {
        Plan::Screen { aim, .. } => {
            #[cfg(target_os = "macos")]
            if !screen::access() {
                return Err(later("screen recording isn't allowed yet"));
            }
            let config = screen_config(plan, None).ok_or_else(|| later("not a screen"))?;
            let target = match aim {
                Aim::Target(screen::Target::Display(d)) => {
                    screen::Target::Display(display_of(d).ok_or_else(|| later("no main display"))?)
                }
                Aim::Target(t) => t.clone(),
                #[cfg(windows)]
                Aim::Window(named) => screen::Target::Window(
                    lightair_host::displays::find_window(named).ok_or_else(|| later("the window isn't open"))?,
                ),
                #[cfg(windows)]
                Aim::AnyGame => {
                    return Ok(Running::AnyGame(lightair_capture::game::FullscreenCapture::start(&config, sink)?));
                }
                #[cfg(windows)]
                Aim::Game(exe) => {
                    return Ok(Running::Game(lightair_capture::game::GameCapture::start(
                        &game_path(exe),
                        &config,
                        sink,
                    )?));
                }
            };
            Ok(Running::Screen(screen::ScreenCapture::start(&target, &config, sink)?))
        }
        Plan::Camera { device, height, fps, colour, sound, .. } => {
            let access = camera::access();
            // Windows asks desktop apps nothing: only its privacy setting says no
            let allowed = if cfg!(windows) {
                matches!(access, camera::Access::Allowed | camera::Access::NotAsked)
            } else {
                access == camera::Access::Allowed
            };
            if !allowed {
                return Err(later("the camera isn't allowed yet"));
            }
            let Some(found) = camera::cameras().into_iter().find(|c| same_camera(device, c)) else {
                return Err(later("the camera isn't connected"));
            };
            let mut config =
                camera::Config { format: None, height: *height, fps: Some(*fps), pixel_format: PixelFormat::Bgra };
            // macOS: the device's own 4:2:0 (420f when that's what it sends, else 420v), made
            // BGRA on the GPU with the colour chosen
            #[cfg(target_os = "macos")]
            {
                let _ = colour;
                let formats = camera::formats(&found.id).unwrap_or_default();
                let sends = camera::choose(&formats, &config).map(|i| formats[i].fourcc);
                config.pixel_format = if sends == Some(PixelFormat::Nv12Full.fourcc()) {
                    PixelFormat::Nv12Full
                } else {
                    PixelFormat::Nv12Video
                };
            }
            // Windows: Media Foundation's YCbCr made BGRA on the GPU with the range and matrix chosen
            #[cfg(windows)]
            let _ = sound;
            #[cfg(windows)]
            let started = {
                let _ = &mut config;
                let over = camera::ColourOverride {
                    matrix: colour.matrix.map(|m| match m {
                        Matrix::Bt709 => camera::ColourMatrix::Bt709,
                        Matrix::Bt601 => camera::ColourMatrix::Bt601,
                    }),
                    full_range: colour.full_range,
                };
                camera::CameraCapture::start_with_colour(&found.id, &config, over, sink)
            };
            #[cfg(target_os = "macos")]
            let started = if *sound && camera::has_sound(&found.id) == Some(true) {
                camera::CameraCapture::start_with_sound(&found.id, &config, sink, CameraSound { source })
            } else {
                camera::CameraCapture::start(&found.id, &config, sink)
            };
            Ok(Running::Camera(started?))
        }
    }
}

/// What a Windows camera's pictures are read with (Auto's answer), when it says.
#[cfg(windows)]
fn windows_colour(capture: &camera::CameraCapture) -> (Option<bool>, Option<&'static str>) {
    match capture.colour() {
        Some(c) => (
            Some(c.full_range),
            Some(match c.matrix {
                camera::ColourMatrix::Bt709 => "BT.709",
                camera::ColourMatrix::Bt601 => "BT.601",
            }),
        ),
        None => (None, None),
    }
}

/// The display a setting names: the main one for none.
#[cfg(target_os = "macos")]
fn display_of(display: &str) -> Option<String> {
    if display.is_empty() { lightair_host::displays::main_display_uuid() } else { Some(display.to_string()) }
}

/// The display a setting names: the primary monitor for none, or for one that isn't a Windows
/// monitor's (a project from a Mac).
#[cfg(windows)]
fn display_of(display: &str) -> Option<String> {
    let monitor = display.starts_with(r"\\") || display.parse::<u32>().is_ok();
    if monitor { Some(display.to_string()) } else { lightair_host::displays::main_display_uuid() }
}

/// A game's executable (its file name, as OBS's window string has it) as a full path, from
/// the game running now (its file name while it isn't: the game capture waits for it).
#[cfg(windows)]
fn game_path(exe: &str) -> String {
    let name = |path: &str| path.rsplit(['\\', '/']).next().unwrap_or(path).to_ascii_lowercase();
    lightair_capture::game::running()
        .into_iter()
        .find(|g| name(&g.exe) == name(exe))
        .map_or_else(|| exe.to_string(), |g| g.exe)
}

/// Whether `camera` is the one a `device` setting names: its id.
#[cfg(target_os = "macos")]
fn same_camera(device: &str, camera: &camera::Camera) -> bool {
    camera.id == device
}

/// Whether `camera` is the one a `device` setting names: its symbolic link; or OBS's
/// DirectShow id of an older project (`name:path`, `:` written `#3A`): the same device (its
/// path but for its device class, the last `#{…}` part), else the same name.
#[cfg(windows)]
fn same_camera(device: &str, camera: &camera::Camera) -> bool {
    if camera.id.eq_ignore_ascii_case(device) {
        return true;
    }
    let Some((name, path)) = device.split_once(':') else { return false };
    let decode = |s: &str| s.replace("#3A", ":").replace("#22", "#");
    let (name, path) = (decode(name), decode(path));
    let device_of = |p: &str| p.rsplit_once("#{").map_or(p, |(d, _)| d).to_ascii_lowercase();
    if !path.is_empty() && device_of(&path) == device_of(&camera.id) {
        return true;
    }
    !name.is_empty() && camera.name == name
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use serde_json::json;

    fn game(settings: serde_json::Value) -> Option<Plan> {
        let source =
            Source { id: Id::new(), name: "Game".into(), kind: kinds::SCREEN.into(), settings, effects: vec![] };
        Plan::of(&source, &Workspace::new("Show"), false)
    }

    fn aim(plan: Option<Plan>) -> Option<Aim> {
        match plan? {
            Plan::Screen { aim, .. } => Some(aim),
            _ => None,
        }
    }

    /// A Game source with no game chosen (no window, an empty one, or the picker's `null`)
    /// captures any full-screen application; with one chosen, that game by its executable.
    #[test]
    fn a_game_with_none_chosen_is_any_full_screen_application() {
        for settings in [
            json!({ "mode": kinds::GAME }),
            json!({ "mode": kinds::GAME, "window": null }),
            json!({ "mode": kinds::GAME, "window": "" }),
            json!({ "mode": kinds::GAME, "window": "   " }),
        ] {
            assert_eq!(aim(game(settings.clone())), Some(Aim::AnyGame), "{settings}");
        }
        let chosen = json!({ "mode": kinds::GAME, "window": "Elden Ring:ELDEN RING#3A NIGHTREIGN:eldenring.exe" });
        assert_eq!(aim(game(chosen)), Some(Aim::Game("eldenring.exe".into())));
        assert_eq!(aim(game(json!({ "mode": kinds::GAME, "window": "game.exe" }))), Some(Aim::Game("game.exe".into())));
    }

    /// Only a game falls back to any full-screen application: a window capture with no window
    /// chosen captures nothing.
    #[test]
    fn a_window_with_none_chosen_is_nothing() {
        assert_eq!(aim(game(json!({ "mode": kinds::WINDOW }))), None);
        assert_eq!(screen_aim(kinds::WINDOW, |_| None), None);
        assert_eq!(screen_aim(kinds::GAME, |_| None), Some(Aim::AnyGame));
    }
}
