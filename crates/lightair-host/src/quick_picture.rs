//! A quick recording's pictures: a screen (a display, a window, an area) or a camera captured for
//! it alone, and the picture-only file each is recorded to.
//!
//! - [`Hub`]: a capture's newest picture, and whoever records it. The capture runs from when the
//!   recording is made ready to when it's let go, over a restart too.
//! - [`PictureFile`]: one file. Its pictures go on the recording's own frame grid by when they were
//!   captured ([`FileClock`]), each once and in order; while nothing changes the last one is
//!   repeated a few times a second. Its encoder is opened and has encoded a picture before the
//!   recording starts, so the first frame is there when it does. The file is fragmented MP4 while it's
//!   written (one cut off plays up to about its last second), an ordinary one once finished.
//!
//! The encoder and the file's writer are lightair-encode's, held here rather than through
//! `own_outputs`: its recordings pause and stop all together.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender, TrySendError, bounded, unbounded};
use lightair_capture::camera::{self, CameraCapture};
use lightair_capture::screen::{self, ScreenCapture};
use lightair_capture::{Frame, PixelFormat, Rect, VideoSink};
use lightair_encode::encoder::{VideoOutput, VideoSettings};
use lightair_encode::{Container, NalLayout, Packet, Recorder, RecorderOptions, TrackFormat, TrackSpec, VideoCodec};
use parking_lot::{Condvar, Mutex};

use crate::buffers::Buffer;
use crate::clock::now_ns;
use crate::quick_clock::{At, FileClock};

/// The largest side a picture is recorded at: what HEVC takes on a Mac and on every graphics card
/// that has it, and H.264 anywhere.
const LONGEST: u32 = 8192;
const LONGEST_H264: u32 = 3840;
/// Pictures waiting for the encoder at most, through a moment when it has much else to do (a capture
/// has eight buffers in all: the newest, and those the encoder works on, are the others).
const QUEUED: usize = 5;
/// How often the last picture is repeated while no new one comes.
const STILL: Duration = Duration::from_millis(250);
/// How long after the end the last pictures captured may still arrive.
const LATE_NS: i64 = 60_000_000;
/// How long a capture's first picture may take.
const FIRST: Duration = Duration::from_secs(8);

/// A captured picture.
#[derive(Clone)]
pub struct Taken {
    pub buffer: Buffer,
    /// When it was captured (the host clock).
    pub ns: i64,
    pub size: (u32, u32),
    /// The part of it that holds what was captured, in its pixels.
    pub content: Rect,
}

// SAFETY: Lightair's buffers are reference counted thread-safely, and a captured picture isn't
// written again while it's held.
unsafe impl Send for Taken {}
unsafe impl Sync for Taken {}

#[derive(Default)]
struct Held {
    latest: Option<Taken>,
    to: Option<Sender<Taken>>,
    ended: Option<String>,
}

/// A capture's newest picture, and the file it's recorded to.
#[derive(Default)]
pub struct Hub {
    held: Mutex<Held>,
    came: Condvar,
    /// Pictures the file's encoder was too far behind to take.
    missed: AtomicU64,
}

impl Hub {
    /// A picture was captured. Cheap; never waits for the encoder.
    pub fn give(&self, taken: Taken) {
        let mut held = self.held.lock();
        if let Some(to) = &held.to
            && let Err(TrySendError::Full(_)) = to.try_send(taken.clone())
        {
            self.missed.fetch_add(1, Ordering::Relaxed);
        }
        held.latest = Some(taken);
        drop(held);
        self.came.notify_all();
    }

    fn end(&self, why: &str) {
        self.held.lock().ended.get_or_insert_with(|| why.to_string());
        self.came.notify_all();
    }

    /// Why the capture ended by itself, once it has.
    pub fn ended(&self) -> Option<String> {
        self.held.lock().ended.clone()
    }

    pub fn latest(&self) -> Option<Taken> {
        self.held.lock().latest.clone()
    }

    /// The first picture that's `wanted`, waiting for it at most [`FIRST`].
    fn first(&self, wanted: impl Fn(&Taken) -> bool) -> Result<Taken, String> {
        let until = Instant::now() + FIRST;
        let mut held = self.held.lock();
        loop {
            if let Some(t) = held.latest.as_ref().filter(|t| wanted(t)) {
                return Ok(t.clone());
            }
            if let Some(why) = &held.ended {
                return Err(why.clone());
            }
            if self.came.wait_until(&mut held, until).timed_out() {
                return Err("no picture came".into());
            }
        }
    }
}

/// Where a capture delivers.
struct Sink {
    hub: Arc<Hub>,
    #[cfg(windows)]
    copier: crate::buffers::Copier,
}

impl Sink {
    fn new(hub: &Arc<Hub>) -> Sink {
        // the capture's textures on the graphics adapter of Lightair's own pictures
        #[cfg(windows)]
        lightair_capture::set_adapter(crate::buffers::adapter());
        Sink {
            hub: hub.clone(),
            #[cfg(windows)]
            copier: crate::buffers::Copier::new().ahead(3),
        }
    }

    #[cfg(target_os = "macos")]
    fn buffer_of(&mut self, frame: Frame) -> Option<Buffer> {
        let raw = std::ptr::NonNull::new(frame.into_raw().cast::<objc2_core_video::CVPixelBuffer>())?;
        // SAFETY: `into_raw` gave up the frame's reference, now this one's
        Some(unsafe { objc2_core_foundation::CFRetained::from_raw(raw) })
    }

    #[cfg(windows)]
    fn buffer_of(&mut self, frame: Frame) -> Option<Buffer> {
        use lightair_capture::Image;
        match frame.image() {
            Image::Texture(t) => {
                self.copier.copy(t.shared_handle(), frame.size, t.fence().map(|f| (f.handle, f.value)))
            }
            Image::Memory(m) => self.copier.from_memory(&m.data, m.stride, frame.size),
        }
    }
}

impl VideoSink for Sink {
    fn frame(&mut self, frame: Frame) {
        if frame.format != PixelFormat::Bgra {
            return;
        }
        let (ns, size) = (frame.host_ns, frame.size);
        let whole = Rect { x: 0.0, y: 0.0, width: size.0 as f64, height: size.1 as f64 };
        // (macOS says it in points)
        let k = frame.scale.unwrap_or(1.0);
        let content = frame
            .content
            .map(|c| Rect { x: c.x * k, y: c.y * k, width: c.width * k, height: c.height * k })
            .filter(|c| c.width >= 1.0 && c.height >= 1.0)
            .unwrap_or(whole);
        if let Some(buffer) = self.buffer_of(frame) {
            self.hub.give(Taken { buffer, ns, size, content });
        }
    }

    fn stopped(&mut self, reason: &str) {
        self.hub.end(reason);
    }
}

fn even((w, h): (u32, u32)) -> (u32, u32) {
    (w.max(2) & !1, h.max(2) & !1)
}

/// The largest side a picture can be recorded at here.
fn longest() -> u32 {
    #[cfg(windows)]
    if !lightair_encode::windows::hardware_encoders(VideoCodec::Hevc { main10: false }).is_ok_and(|e| !e.is_empty()) {
        return LONGEST_H264;
    }
    LONGEST
}

/// `size` as it's recorded: even, and whole wherever the encoder takes it.
fn recorded_size(size: (u32, u32)) -> (u32, u32) {
    let k = (longest() as f64 / size.0.max(size.1).max(1) as f64).min(1.0);
    even(((size.0 as f64 * k).round() as u32, (size.1 as f64 * k).round() as u32))
}

/// A running capture, let go when it's dropped, and its pictures.
pub struct Captured {
    pub hub: Arc<Hub>,
    /// The size its pictures are recorded at.
    pub size: (u32, u32),
    /// What was captured in its own pixels, when it began: more than `size` only where the encoder
    /// takes no more.
    pub native: (u32, u32),
    _capture: Running,
}

#[expect(dead_code, reason = "held: a capture runs until it's dropped")]
enum Running {
    Screen(ScreenCapture),
    Camera(CameraCapture),
    /// Fed by whoever has its hub.
    Fed,
}

/// Captures `target` for a file of `fps` pictures a second, without the pointer (it's in the input log)
/// and without Lightair's own windows. Returns once its first picture is there; blocks.
pub fn screen(target: &screen::Target, fps: u32) -> Result<Captured, lightair_capture::Error> {
    let hub = Arc::new(Hub::default());
    // asked for twice as often as it's recorded: a capture leaves out what comes any sooner than its
    // rate after the picture before, so at the file's own rate it would lose one that was only early
    // (a film at 60 on a display that draws at 120). The file's grid takes what fits it.
    let mut config = screen::Config { fps: fps * 2, queue_depth: 8, ..Default::default() };
    let capture = ScreenCapture::start(target, &config, Sink::new(&hub))?;
    let failed = lightair_capture::Error::Failed;
    let first = hub.first(|_| true).map_err(failed)?;
    let size = recorded_size(first.size);
    // one size from here on: a window resized is fitted into it (its file has one size), and
    // more than is recorded is scaled as it's captured
    if size != first.size || cfg!(windows) {
        config.size = Some(size);
        capture.reconfigure(&config)?;
        // (Windows' encoder scales what it's given itself)
        #[cfg(target_os = "macos")]
        hub.first(|t| t.size == size).map_err(failed)?;
    }
    Ok(Captured { hub, size, native: first.size, _capture: Running::Screen(capture) })
}

/// Opens camera `id` near `height` lines and `fps`. Returns once its first picture is there;
/// blocks. With the rate it runs at.
pub fn camera(id: &str, height: Option<u32>, fps: f64) -> Result<(Captured, f64), lightair_capture::Error> {
    let hub = Arc::new(Hub::default());
    let config = camera::Config { format: None, height, fps: Some(fps), pixel_format: PixelFormat::Bgra };
    let capture = CameraCapture::start(id, &config, Sink::new(&hub))?;
    let first = hub.first(|_| true).map_err(lightair_capture::Error::Failed)?;
    let rate = capture.fps();
    let captured =
        Captured { size: recorded_size(first.size), native: first.size, hub, _capture: Running::Camera(capture) };
    Ok((captured, rate))
}

/// Pictures someone else makes ([`Hub::give`]), once the first is there.
pub fn fed(hub: Arc<Hub>) -> Result<Captured, lightair_capture::Error> {
    let first = hub.first(|_| true).map_err(lightair_capture::Error::Failed)?;
    Ok(Captured { size: recorded_size(first.size), native: first.size, hub, _capture: Running::Fed })
}

// ---------------------------------------------------------------- encoders

#[cfg(target_os = "macos")]
mod gpu {
    use lightair_encode::apple::VideoEncoder;
    use lightair_encode::encoder::{VideoSettings, VideoSink};

    use super::{Buffer, even};

    /// VideoToolbox's encoder, given the captures' pictures as they are.
    pub struct Encoder(VideoEncoder);

    impl Encoder {
        pub fn open(settings: VideoSettings, sink: VideoSink) -> Result<Self, String> {
            VideoEncoder::new(settings, sink).map(Encoder).map_err(|e| e.to_string())
        }

        pub fn encode(&mut self, buffer: &Buffer, pts: i64, key: bool) -> Result<(), String> {
            use objc2_core_video::{CVPixelBufferGetHeight, CVPixelBufferGetWidth};
            let size = (CVPixelBufferGetWidth(buffer) as u32, CVPixelBufferGetHeight(buffer) as u32);
            let s = self.0.settings();
            if even(size) != (s.width, s.height) {
                return Err(format!("a picture of another size ({}×{})", size.0, size.1));
            }
            self.0.encode(buffer, pts, key).map_err(|e| e.to_string())
        }

        /// Every picture given so far reaches the sink before this returns.
        pub fn flush(&mut self) {
            self.0.flush();
        }

        /// After a first picture: its format is known and it's as quick as it gets.
        pub fn warmed(&mut self) {
            self.0.flush();
        }
    }
}

#[cfg(windows)]
mod gpu {
    use std::sync::{Arc, Weak};

    use lightair_encode::encoder::{VideoSettings, VideoSink};
    use lightair_encode::windows::{Options, RateControl, VideoEncoder, video_device};
    use windows::Win32::Graphics::Direct3D11::{ID3D11Device1, ID3D11Texture2D};
    use windows::core::Interface;

    use super::Buffer;
    use crate::buffers::Shared;

    /// The graphics card's encoder, given copies of Lightair's pictures.
    pub struct Encoder {
        encoder: VideoEncoder,
        /// The pictures opened on its device, each once.
        opened: Vec<(Weak<Shared>, ID3D11Texture2D)>,
    }

    // SAFETY: Direct3D 11 textures are free-threaded.
    unsafe impl Send for Encoder {}

    impl Encoder {
        pub fn open(settings: VideoSettings, sink: VideoSink) -> Result<Self, String> {
            let buffers = crate::buffers::device().ok_or("there's no graphics card to encode on")?;
            let device = video_device(Some(&buffers)).map_err(|e| e.to_string())?;
            let options = Options {
                device: Some(device),
                rate_control: Some(RateControl::Vbr),
                pool_size: 6,
                vendor: None,
                quick: false,
            };
            let encoder = VideoEncoder::with_options(settings, options, sink).map_err(|e| e.to_string())?;
            Ok(Encoder { encoder, opened: Vec::new() })
        }

        fn open_picture(&mut self, buffer: &Buffer) -> Result<ID3D11Texture2D, String> {
            self.opened.retain(|(b, _)| b.strong_count() > 0);
            if let Some((_, t)) = self.opened.iter().find(|(b, _)| std::ptr::eq(b.as_ptr(), Arc::as_ptr(buffer))) {
                return Ok(t.clone());
            }
            let device: ID3D11Device1 = self.encoder.device().cast().map_err(|e| e.to_string())?;
            // SAFETY: the buffer's handle is a live shared texture's while the buffer is held.
            let texture =
                unsafe { device.OpenSharedResource1::<ID3D11Texture2D>(buffer.handle()) }.map_err(|e| e.to_string())?;
            self.opened.push((Arc::downgrade(buffer), texture.clone()));
            Ok(texture)
        }

        pub fn encode(&mut self, buffer: &Buffer, pts: i64, key: bool) -> Result<(), String> {
            let texture = self.open_picture(buffer)?;
            self.encoder.encode_copy(Some(&texture), pts, key).map(|_| ()).map_err(|e| e.to_string())
        }

        /// Every picture given so far reaches the sink before this returns.
        pub fn flush(&mut self) {
            self.encoder.flush();
        }

        /// (Not flushed: what it still holds is let go by its time.)
        pub fn warmed(&mut self) {}
    }
}

/// What a picture of this size and rate is recorded at (kbit/s): generous, as the Editor encodes
/// again from it (a raw take's rule).
fn kbps(size: (u32, u32), fps: u32) -> u32 {
    (size.0 as u64 * size.1 as u64 * fps as u64 / 40_000).clamp(6_000, 80_000) as u32
}

// ---------------------------------------------------------------- files

/// How a file is doing, read while it's recorded.
#[derive(Debug, Default)]
pub struct Progress {
    /// Pictures written.
    pub frames: AtomicU64,
    pub bytes: AtomicU64,
    /// Pictures meant for the file that aren't in it: the encoder was behind or refused them.
    pub lost: AtomicU64,
    /// When its first picture was written (the host clock; 0: not yet).
    pub first_ns: AtomicU64,
    /// Why nothing more is written.
    problem: Mutex<Option<Problem>>,
}

/// Why a file can't go on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    DiskFull,
    Other(String),
}

impl Problem {
    pub fn of(e: &std::io::Error) -> Problem {
        // (no room: the disk's, or a quota)
        match e.kind() {
            std::io::ErrorKind::StorageFull | std::io::ErrorKind::QuotaExceeded => Problem::DiskFull,
            _ => Problem::Other(e.to_string()),
        }
    }
}

impl Progress {
    pub fn problem(&self) -> Option<Problem> {
        self.problem.lock().clone()
    }

    pub fn fail(&self, why: Problem) {
        self.problem.lock().get_or_insert(why);
    }
}

/// One encoded picture on its way to the file.
struct Encoded {
    data: Vec<u8>,
    pts: i64,
    dts: i64,
    key: bool,
    format: Option<Arc<lightair_encode::VideoFormat>>,
}

/// A file being recorded, ready to begin once its clock does.
pub struct PictureFile {
    pub path: PathBuf,
    pub size: (u32, u32),
    pub fps: u32,
    pub progress: Arc<Progress>,
    hub: Arc<Hub>,
    wake: Sender<()>,
    pictures: Option<JoinHandle<()>>,
    writer: Option<JoinHandle<()>>,
}

impl PictureFile {
    /// Opens the encoder and the file for `of`'s pictures at `path`, `fps` a second; nothing is
    /// recorded until `clock` starts. Blocks a little.
    pub fn ready(of: &Captured, path: &Path, fps: u32, clock: &Arc<FileClock>) -> Result<PictureFile, String> {
        let progress = Arc::new(Progress::default());
        let (out, packets) = unbounded::<Encoded>();
        let settings = settings(of.size, fps);
        let sink = {
            let progress = progress.clone();
            move |o: VideoOutput| match o {
                VideoOutput::Packet(p) => {
                    let _ = out.send(Encoded {
                        data: p.data,
                        pts: p.pts_ns,
                        dts: p.dts_ns,
                        key: p.keyframe,
                        format: p.format,
                    });
                }
                VideoOutput::Dropped { pts_ns } if pts_ns >= 0 => {
                    progress.lost.fetch_add(1, Ordering::Relaxed);
                }
                VideoOutput::Dropped { .. } => {}
                VideoOutput::Failed(e) => {
                    progress.lost.fetch_add(1, Ordering::Relaxed);
                    tracing::warn!(%e, "quick recording: a picture wasn't encoded");
                }
            }
        };
        let mut encoder = gpu::Encoder::open(settings, Box::new(sink))
            .map_err(|e| format!("Couldn't open the video encoder ({e})."))?;
        // a picture through it now, at a time before the file's (its writer lets it go)
        if let Some(t) = of.hub.latest() {
            encoder.encode(&t.buffer, WARM_NS, true)?;
            encoder.warmed();
        }
        let writer = {
            let (path, progress) = (path.to_path_buf(), progress.clone());
            thread("lightair-quick-file", move || write(&path, packets, &progress))?
        };
        let (to, frames) = bounded(QUEUED);
        let (wake, woken) = bounded(1);
        let pictures = {
            let run = Pictures {
                encoder,
                clock: clock.clone(),
                progress: progress.clone(),
                num: fps as i64,
                latest: of.hub.latest(),
                last: None,
                next_key: 0,
                waits: None,
                put_at: Instant::now(),
                phase: 0.0,
                gap: 1.0,
                came: None,
                passed: 0,
                slowest: Duration::ZERO,
            };
            thread("lightair-quick-picture", move || run.run(&frames, &woken))?
        };
        of.hub.missed.store(0, Ordering::Relaxed);
        of.hub.held.lock().to = Some(to);
        Ok(PictureFile {
            path: path.to_path_buf(),
            size: of.size,
            fps,
            progress,
            hub: of.hub.clone(),
            wake,
            pictures: Some(pictures),
            writer: Some(writer),
        })
    }

    /// The clock started, went on or ended: looked at now rather than soon.
    pub fn wake(&self) {
        let _ = self.wake.try_send(());
    }

    /// Pictures meant for the file that aren't in it.
    pub fn lost(&self) -> u64 {
        self.progress.lost.load(Ordering::Relaxed) + self.hub.missed.load(Ordering::Relaxed)
    }

    /// Waits until the file is whole (its clock has ended).
    pub fn finish(&mut self) {
        self.wake();
        if let Some(t) = self.pictures.take() {
            let _ = t.join();
        }
        self.hub.held.lock().to = None;
        if let Some(t) = self.writer.take() {
            let _ = t.join();
        }
    }
}

pub(crate) fn thread(name: &str, f: impl FnOnce() + Send + 'static) -> Result<JoinHandle<()>, String> {
    std::thread::Builder::new().name(name.into()).spawn(f).map_err(|e| format!("Couldn't start a thread ({e})."))
}

/// The time of the picture encoded before the recording starts.
const WARM_NS: i64 = -10_000_000_000;

fn settings(size: (u32, u32), fps: u32) -> VideoSettings {
    use crate::own_outputs::{Carry, encoded_colour};
    // a Mac's media engine is shared by everything that encodes, and does the least in H.264: beside a
    // stream, or at 4K 60 alone, pictures were lost that HEVC in its faster mode kept
    let mac = cfg!(target_os = "macos");
    let codec =
        if mac || size.0.max(size.1) > LONGEST_H264 { VideoCodec::Hevc { main10: false } } else { VideoCodec::H264 };
    // (no reordering: the first picture is out at once)
    let mut s = VideoSettings::streaming(codec, size.0, size.1, fps, kbps(size, fps));
    s.realtime = !mac;
    s.keyframe_interval_s = 1.0;
    s.color = encoded_colour(Default::default(), Carry::File { range: None }, true);
    s
}

/// Why a picture isn't in the file yet.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Waits {
    /// It shows once the recording goes on.
    Paused,
    /// Its place was taken: it shows if nothing newer comes.
    Behind,
}

/// The thread that places pictures on the file's frame grid and has them encoded.
struct Pictures {
    encoder: gpu::Encoder,
    clock: Arc<FileClock>,
    progress: Arc<Progress>,
    /// Frames a second.
    num: i64,
    latest: Option<Taken>,
    /// The last frame of the grid given to the encoder.
    last: Option<i64>,
    /// The frame of the grid the next keyframe is due at.
    next_key: i64,
    /// `latest` isn't in the file: it came during a pause, or after its place was taken.
    waits: Option<Waits>,
    put_at: Instant,
    /// Where between two frames of the grid pictures come (frames), how far apart they are, and when
    /// the last one did.
    phase: f64,
    gap: f64,
    came: Option<f64>,
    /// Pictures another took the place of: the screen is drawn faster than the file.
    passed: u64,
    /// The longest the encoder took to take one.
    slowest: Duration,
}

impl Pictures {
    /// How many frames of the grid `ns` of the file are.
    fn frames_in(&self, ns: i64) -> f64 {
        ns as f64 * self.num as f64 / 1e9
    }

    fn run(mut self, frames: &Receiver<Taken>, woken: &Receiver<()>) {
        let tick = Duration::from_millis(50);
        loop {
            let frame = crossbeam_channel::select! {
                recv(frames) -> f => f.ok(),
                recv(woken) -> _ => None,
                default(tick) => None,
            };
            if self.last.is_none() && self.clock.started().is_some() {
                self.begin();
            }
            if let Some(f) = frame {
                self.took(f);
            }
            if let Some(end) = self.clock.ended() {
                self.end(end, frames);
                return;
            }
            self.hold();
        }
    }

    /// The recording starts: with what's captured now, whatever its age.
    fn begin(&mut self) {
        if self.latest.is_some() {
            self.put(0);
        }
    }

    /// A new picture: put where it belongs by when it was captured.
    fn took(&mut self, frame: Taken) {
        let at = self.clock.at(frame.ns);
        if at == At::After {
            return;
        }
        self.latest = Some(frame);
        match at {
            At::In(t) => self.place(t),
            At::Paused(_) => self.waits = Some(Waits::Paused),
            _ => self.waits = None,
        }
    }

    /// Puts the latest picture, captured `t` into the file, on the frame it's nearest: by where
    /// pictures have been coming between two frames lately, not the grid's own beat. A screen drawn at
    /// the file's rate, but half a frame off its grid, would else miss and double frames by turns.
    fn place(&mut self, t: i64) {
        let at = self.frames_in(t);
        if let Some(before) = self.came.replace(at) {
            self.gap += ((at - before).clamp(0.0, 2.0) - self.gap) * 0.1;
        }
        // (one drawn faster than the file has no place between frames to keep)
        let fast = self.gap < 0.75;
        let phase = if fast { 0.0 } else { self.phase };
        let nearest = (at - phase).round() as i64;
        let slot = match self.last {
            Some(last) if nearest <= last => {
                // two on one frame: the next one, unless that runs ahead of the picture's own time
                let ahead = at - phase - (last + 1) as f64;
                if ahead < if fast { -0.6 } else { -1.1 } {
                    self.waits = Some(Waits::Behind);
                    self.passed += 1;
                    return;
                }
                last + 1
            }
            _ => nearest.max(0),
        };
        self.phase = (self.phase + (at - slot as f64 - self.phase) * 0.05).clamp(-0.25, 0.25);
        self.put(slot);
    }

    fn put(&mut self, slot: i64) {
        let Some(t) = &self.latest else { return };
        let key = slot >= self.next_key;
        if key {
            self.next_key = slot + self.num;
        }
        let pts = (slot as i128 * 1_000_000_000 / self.num as i128) as i64;
        let began = Instant::now();
        let encoded = self.encoder.encode(&t.buffer, pts, key);
        self.slowest = self.slowest.max(began.elapsed());
        if let Err(e) = encoded {
            self.progress.lost.fetch_add(1, Ordering::Relaxed);
            tracing::debug!(%e, "quick recording: a picture was refused");
            if key {
                self.next_key = slot + 1;
            }
        }
        self.last = Some(slot);
        self.waits = None;
        self.put_at = Instant::now();
    }

    /// Nothing new for a while: the last picture again. After a pause, one that came during it.
    fn hold(&mut self) {
        if self.waits.is_none() && self.put_at.elapsed() < STILL {
            return;
        }
        let At::In(t) = self.clock.at(now_ns() as i64) else { return };
        let slot = match (self.waits, self.last) {
            (Some(Waits::Paused), Some(last)) => last + 1,
            // (a little ago: a picture captured since may still be on its way)
            _ => self.frames_in(t - LATE_NS) as i64,
        };
        if self.last.is_some_and(|l| slot > l) {
            self.put(slot);
        }
    }

    /// The recording ended at `end` (the host clock): the pictures captured before it that are
    /// still on their way, then the last one up to the end.
    fn end(mut self, end: i64, frames: &Receiver<Taken>) {
        while (now_ns() as i64) < end + LATE_NS {
            if let Ok(f) = frames.recv_timeout(Duration::from_millis(10)) {
                self.took(f);
            }
        }
        while let Ok(f) = frames.try_recv() {
            self.took(f);
        }
        let last = (self.frames_in(self.clock.length(end)).ceil() as i64 - 1).max(0);
        if self.clock.started().is_some() && self.last.is_none_or(|l| last > l) {
            self.put(last);
        }
        self.encoder.flush();
        tracing::debug!(
            passed = self.passed,
            refused = self.progress.lost.load(Ordering::Relaxed),
            slowest_ms = self.slowest.as_secs_f64() * 1000.0,
            "quick recording: a file's pictures are all encoded"
        );
    }
}

/// The file's thread: what the encoder makes, written as it comes, so a slow disk never holds the
/// encoder up.
fn write(path: &Path, packets: Receiver<Encoded>, progress: &Progress) {
    let mut recorder: Option<Recorder> = None;
    let mut format = None;
    for p in packets {
        if p.format.is_some() {
            format = p.format;
        }
        if progress.problem().is_some() {
            continue;
        }
        if recorder.is_none() {
            // (made with the first picture, before the recording starts)
            let Some(f) = &format else { continue };
            let options = RecorderOptions { fragment_ms: 1000, ..RecorderOptions::default() };
            let tracks = vec![TrackSpec::new(TrackFormat::Video((**f).clone()))];
            match Recorder::create(path, Container::Mp4, tracks, options) {
                Ok(r) => recorder = Some(r),
                Err(e) => {
                    progress.fail(problem(&e));
                    continue;
                }
            }
        }
        let Some(r) = &mut recorder else { continue };
        if p.pts < 0 {
            continue;
        }
        let packet =
            Packet { data: &p.data, layout: NalLayout::LengthPrefixed, pts_ns: p.pts, dts_ns: p.dts, keyframe: p.key };
        match r.write(0, packet) {
            Ok(()) => {
                if progress.frames.fetch_add(1, Ordering::Relaxed) == 0 {
                    progress.first_ns.store(now_ns(), Ordering::Relaxed);
                }
                progress.bytes.fetch_add(p.data.len() as u64, Ordering::Relaxed);
            }
            Err(e) => progress.fail(problem(&e)),
        }
    }
    let Some(r) = recorder else { return };
    if progress.frames.load(Ordering::Relaxed) == 0 {
        drop(r);
        let _ = std::fs::remove_file(path);
    } else if let Err(e) = r.finish() {
        // (what's written still plays)
        progress.fail(problem(&e));
    }
}

fn problem(e: &lightair_encode::Error) -> Problem {
    match e {
        lightair_encode::Error::Io(io) => Problem::of(io),
        e => Problem::Other(e.to_string()),
    }
}
