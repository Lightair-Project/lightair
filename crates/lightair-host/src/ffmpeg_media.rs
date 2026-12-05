//! A media source's runtime (`ffmpeg_source`, the OBS-compatible id): every media file and
//! stream a source plays, a playlist's files one after another, the soundboard's pads, and the
//! Library's player, on macOS and Windows alike.
//!
//! In order, while the source is on air:
//! 1. Lightair's own reader ([`crate::media_source`]): local files of every container it reads,
//!    HTTP(S), HLS and live inputs (SRT, UDP and RTP, RTMP, RTSP), in real time, at any speed,
//!    decoded on the GPU.
//! 2. Windows: Media Foundation's source reader (`ffmpeg_media_mf.rs`) for a local file at
//!    normal speed the reader refuses, until the reader's Direct3D 11 path has been checked on
//!    Windows machines (then it goes, as macOS's AVFoundation player went).
//! 3. The `ffmpeg` tool Lightair ships (`lightair_render::media::ffmpeg`), for what the reader
//!    refuses (said in the log), other URLs and a live input that doesn't open within 5 s: two
//!    processes per run, the pictures (raw RGBA, published by the source's id for the
//!    compositor: [`crate::frames`]) and the sound (float PCM at the mixer's rate, into its feed
//!    by id), at normal speed.
//!
//! When neither reads the file, the source's state is an error and
//! [`crate::media_source::cant_read`] says why, for the UI.
//!
//! Settings, as the media source keeps them: `local_file` (with `is_local_file`, on by default)
//! or `input` (a URL), `looping`, `restart_on_activate` (on by default: off air it stops, on air
//! it plays from the start; off: it carries on from where it was), `speed_percent` (100 by
//! default), `clear_on_media_end` (on by default: at the end, or stopped, it shows nothing;
//! off: its last picture stays).
//!
//! A rotation stored in the file (a phone's portrait video) is turned upright, and the size
//! reported is the turned one, so the pictures match it. Moved while paused, it shows the
//! picture at the new place.

use std::io::Read;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use lightair_model::Id;
use parking_lot::Mutex;

use crate::media::{MediaStateCode, state};
use crate::media_source::{self, CantRead};

#[cfg(windows)]
#[path = "ffmpeg_media_mf.rs"]
mod mf;

/// A command for the `ffmpeg` tool. Windows: without a console window of its own (from a window
/// app, each run would flash one).
fn tool(program: impl AsRef<std::ffi::OsStr>) -> Command {
    #[allow(unused_mut)]
    let mut cmd = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// What the source plays, from its settings.
#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    pub input: String,
    pub local: bool,
    pub looping: bool,
    pub restart_on_activate: bool,
    /// 1.0 is normal speed (`speed_percent` / 100).
    pub speed: f64,
    /// At the end (and when stopped) it shows nothing; else its last picture stays.
    pub clear_on_end: bool,
}

impl Settings {
    pub fn from_json(s: &serde_json::Value) -> Settings {
        let local = s["is_local_file"].as_bool().unwrap_or(true);
        let key = if local { "local_file" } else { "input" };
        Settings {
            input: s[key].as_str().unwrap_or_default().to_string(),
            local,
            looping: s["looping"].as_bool().unwrap_or(false),
            restart_on_activate: s["restart_on_activate"].as_bool().unwrap_or(true),
            speed: (s["speed_percent"].as_f64().unwrap_or(100.0) / 100.0).clamp(0.01, 10.0),
            clear_on_end: s["clear_on_media_end"].as_bool().unwrap_or(true),
        }
    }

    /// A local file at normal speed, not restarted on activation, clearing at its end (a
    /// soundboard pad, the Library's player).
    pub fn file(input: impl Into<String>, looping: bool) -> Settings {
        Settings {
            input: input.into(),
            local: true,
            looping,
            restart_on_activate: false,
            speed: 1.0,
            clear_on_end: true,
        }
    }
}

/// A run of the decoders, stopped as it drops.
struct Run {
    children: Vec<Child>,
    stop: Arc<AtomicBool>,
}

impl Drop for Run {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        for c in &mut self.children {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

struct Control {
    settings: Settings,
    run: Option<Run>,
    state: MediaStateCode,
    /// Where it plays from (ms into the file) and since when; where it was when paused.
    from_ms: i64,
    since: Option<Instant>,
    /// How fast it plays now (the tool plays at normal speed only).
    speed: f64,
    /// The picture's size and the file's length, once probed.
    size: (u32, u32),
    duration_ms: i64,
    /// Why Lightair's reader can't read the file, while the tool tries it.
    cant: Option<CantRead>,
}

/// One media source played through FFmpeg.
pub struct FfmpegMedia {
    id: Id,
    rate: u32,
    control: Arc<Mutex<Control>>,
    /// Where its sound goes instead of the mixer (the Library's player).
    sound_to: Option<SoundTo>,
}

/// Where a player's sound goes instead of the mixer: stereo, interleaved, at the rate given, in
/// real time.
pub type SoundTo = Arc<dyn Fn(&[f32], u32) + Send + Sync>;

impl FfmpegMedia {
    pub fn new(id: Id, settings: Settings, rate: u32) -> FfmpegMedia {
        // its sound into a track of the mixer
        crate::audio_host::feed_slot(id);
        FfmpegMedia::make(id, settings, rate, None)
    }

    /// A player whose sound goes to `sound_to`, not into the mixer (not a document's source).
    pub fn with_sound_to(id: Id, settings: Settings, rate: u32, sound_to: SoundTo) -> FfmpegMedia {
        FfmpegMedia::make(id, settings, rate, Some(sound_to))
    }

    fn make(id: Id, settings: Settings, rate: u32, sound_to: Option<SoundTo>) -> FfmpegMedia {
        let control = Control {
            settings,
            run: None,
            state: state::NONE,
            from_ms: 0,
            since: None,
            speed: 1.0,
            size: (0, 0),
            duration_ms: 0,
            cant: None,
        };
        FfmpegMedia { id, rate, control: Arc::new(Mutex::new(control)), sound_to }
    }

    /// New settings: a new file or stream plays from the start (when it's playing).
    pub fn update(&self, settings: Settings) {
        let mut c = self.control.lock();
        let reopen = c.settings.input != settings.input
            || c.settings.looping != settings.looping
            || c.settings.speed != settings.speed
            || c.settings.local != settings.local;
        c.settings = settings;
        c.size = (0, 0);
        let playing = c.run.is_some();
        drop(c);
        if reopen && playing {
            self.play_from(0);
        }
    }

    /// On air: from the start (`restart_on_activate`), or on from where it was.
    pub fn activate(&self) {
        let c = self.control.lock();
        let from = if c.settings.restart_on_activate { 0 } else { c.from_ms };
        drop(c);
        self.play_from(from);
    }

    /// Off air: stopped, or paused where it is.
    pub fn deactivate(&self) {
        let restart = self.control.lock().settings.restart_on_activate;
        if restart { self.stop() } else { self.play_pause(true) }
    }

    pub fn play_pause(&self, pause: bool) {
        if pause {
            let mut c = self.control.lock();
            c.from_ms = time_of(&c);
            c.since = None;
            c.run = None;
            if c.state == state::PLAYING {
                c.state = state::PAUSED;
            }
        } else {
            let from = self.control.lock().from_ms;
            self.play_from(from);
        }
    }

    pub fn restart(&self) {
        self.play_from(0);
    }

    pub fn stop(&self) {
        let mut c = self.control.lock();
        c.run = None;
        c.since = None;
        c.from_ms = 0;
        c.state = state::STOPPED;
        let clear = c.settings.clear_on_end;
        drop(c);
        if clear {
            crate::frames::forget(self.id);
        }
    }

    pub fn set_time_ms(&self, ms: i64) {
        let mut c = self.control.lock();
        if c.run.is_some() {
            drop(c);
            self.play_from(ms.max(0));
            return;
        }
        c.from_ms = ms.max(0);
        // paused: the picture at the new place
        if c.state == state::PAUSED && c.settings.local {
            media_source::show_still(self.id, &c.settings.input, c.from_ms);
        }
    }

    pub fn state(&self) -> MediaStateCode {
        self.control.lock().state
    }

    pub fn time_ms(&self) -> i64 {
        time_of(&self.control.lock())
    }

    pub fn duration_ms(&self) -> i64 {
        self.control.lock().duration_ms
    }

    /// The picture's size (0×0 before it's known, and for sound only).
    pub fn size(&self) -> (u32, u32) {
        self.control.lock().size
    }

    /// Starts playing at `from_ms`: the platform's player (Windows), Lightair's reader, or the
    /// tool.
    fn play_from(&self, from_ms: i64) {
        let mut c = self.control.lock();
        c.run = None;
        let settings = c.settings.clone();
        if settings.input.is_empty() {
            return;
        }
        // Lightair's own reader
        let stop = Arc::new(AtomicBool::new(false));
        let weak = Arc::downgrade(&self.control);
        let job = media_source::Job {
            id: self.id,
            input: settings.input.clone(),
            local: settings.local,
            from_ms,
            looping: settings.looping,
            speed: settings.speed,
            rate: self.rate,
            stop: stop.clone(),
            sound_to: self.sound_to.clone(),
            size: Arc::new({
                let weak = weak.clone();
                move |size| {
                    if let Some(control) = weak.upgrade() {
                        control.lock().size = size;
                    }
                }
            }),
            ended: Arc::new({
                let (id, stop) = (self.id, stop.clone());
                move || {
                    if let Some(control) = weak.upgrade() {
                        ended(id, &stop, &control);
                    }
                }
            }),
        };
        match media_source::play(job) {
            Ok(opened) => {
                if opened.size != (0, 0) {
                    c.size = opened.size;
                }
                c.duration_ms = opened.duration_ms;
                c.run = Some(Run { children: Vec::new(), stop });
                c.from_ms = from_ms;
                c.since = Some(Instant::now());
                c.speed = settings.speed;
                c.state = state::PLAYING;
                c.cant = None;
                let damaged = opened.damaged.then_some(CantRead::Damaged { partly: true });
                media_source::note(Some(self.id), &settings.input, damaged);
                return;
            }
            Err(Some(e)) => {
                tracing::info!(id = %self.id, input = %settings.input, "media: Lightair's reader can't play it ({e}); the ffmpeg tool tries");
                c.cant = CantRead::of(&e);
            }
            Err(None) => c.cant = None,
        }
        // Windows: a local file Media Foundation plays at normal speed (until the reader's
        // Direct3D 11 path has been checked on Windows machines)
        #[cfg(windows)]
        if settings.local && settings.speed == 1.0 {
            let stop = Arc::new(AtomicBool::new(false));
            let job = mf::Job {
                id: self.id,
                path: settings.input.clone(),
                from_ms,
                looping: settings.looping,
                rate: self.rate,
                stop: stop.clone(),
                control: self.control.clone(),
                sound_to: self.sound_to.clone(),
            };
            if let Some((size, duration_ms)) = mf::play(job) {
                c.size = size;
                c.duration_ms = duration_ms;
                c.run = Some(Run { children: Vec::new(), stop });
                c.from_ms = from_ms;
                c.since = Some(Instant::now());
                c.speed = 1.0;
                c.state = state::PLAYING;
                c.cant = None;
                media_source::note(Some(self.id), &settings.input, None);
                return;
            }
        }
        // the tool
        let Ok(ffmpeg) = lightair_render::media::ffmpeg() else {
            tracing::warn!(id = %self.id, "media: no ffmpeg to play it");
            c.state = state::ERROR;
            media_source::note(Some(self.id), &settings.input, c.cant.clone());
            return;
        };
        if settings.speed != 1.0 {
            tracing::info!(id = %self.id, "media: the ffmpeg tool plays it at normal speed");
        }
        if c.size == (0, 0)
            && let Ok(p) = lightair_render::media::probe(Path::new(&settings.input))
        {
            c.size = (p.width, p.height);
            c.duration_ms = p.duration_ms as i64;
        }
        let stop = Arc::new(AtomicBool::new(false));
        // whether the tool gave anything at all (nothing: it can't read it either)
        let got = Arc::new(AtomicBool::new(false));
        let mut children = Vec::new();
        let base = |cmd: &mut Command| {
            // (pictures turned upright by a rotation stored in the file: the probed size)
            cmd.args(["-hide_banner", "-loglevel", "error", "-nostdin", "-re"]);
            if settings.looping && settings.local {
                cmd.args(["-stream_loop", "-1"]);
            }
            if from_ms > 0 {
                cmd.args(["-ss", &format!("{:.3}", from_ms as f64 / 1000.0)]);
            }
            cmd.arg("-i").arg(&settings.input);
            cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
        };
        // the pictures
        let (w, h) = c.size;
        if w > 0 && h > 0 {
            let mut cmd = tool(&ffmpeg);
            base(&mut cmd);
            cmd.args(["-map", "0:v:0", "-an", "-f", "rawvideo", "-pix_fmt", "rgba", "-"]);
            if let Ok(mut child) = cmd.spawn()
                && let Some(out) = child.stdout.take()
            {
                let (id, stop, got, control) = (self.id, stop.clone(), got.clone(), self.control.clone());
                let _ = std::thread::Builder::new()
                    .name("lightair-ffmpeg-video".into())
                    .spawn(move || read_pictures(id, out, (w, h), stop, got, control));
                children.push(child);
            }
        }
        // the sound
        let mut cmd = tool(&ffmpeg);
        base(&mut cmd);
        cmd.args(["-map", "0:a:0?", "-vn", "-f", "f32le", "-ac", "2", "-ar", &self.rate.to_string(), "-"]);
        if let Ok(mut child) = cmd.spawn()
            && let Some(out) = child.stdout.take()
        {
            let (id, rate, stop, got, sound_to) =
                (self.id, self.rate, stop.clone(), got.clone(), self.sound_to.clone());
            let control = (w == 0 || h == 0).then(|| self.control.clone());
            let _ = std::thread::Builder::new()
                .name("lightair-ffmpeg-audio".into())
                .spawn(move || read_sound(id, out, rate, stop, got, control, sound_to));
            children.push(child);
        }
        if children.is_empty() {
            c.state = state::ERROR;
            media_source::note(Some(self.id), &settings.input, c.cant.clone());
            return;
        }
        c.run = Some(Run { children, stop });
        c.from_ms = from_ms;
        c.since = Some(Instant::now());
        c.speed = 1.0;
        c.state = state::PLAYING;
    }
}

impl Drop for FfmpegMedia {
    fn drop(&mut self) {
        self.control.lock().run = None;
        crate::frames::forget(self.id);
        media_source::forget(self.id);
        crate::audio_host::feeds_itself_no_more(self.id);
    }
}

/// Where playback is now (ms into the file; wrapping round a looping file).
fn time_of(c: &Control) -> i64 {
    let t = c.from_ms + c.since.map_or(0, |s| (s.elapsed().as_millis() as f64 * c.speed) as i64);
    match c.duration_ms {
        d if d > 0 && c.settings.looping => t % d,
        d if d > 0 => t.min(d),
        _ => t,
    }
}

/// The pictures as they come, published for the compositor; the end of a run ends playback.
fn read_pictures(
    id: Id,
    mut out: std::process::ChildStdout,
    (w, h): (u32, u32),
    stop: Arc<AtomicBool>,
    got: Arc<AtomicBool>,
    control: Arc<Mutex<Control>>,
) {
    let mut frame = vec![0u8; w as usize * h as usize * 4];
    while !stop.load(Ordering::Relaxed) {
        if out.read_exact(&mut frame).is_err() {
            break;
        }
        got.store(true, Ordering::Relaxed);
        if let Some(buffer) = crate::buffers::from_rgba(&frame, w, h) {
            crate::frames::publish(id, buffer);
        }
    }
    tool_ended(id, &stop, &got, &control);
}

/// The sound as it comes, into the mixer's feed for `id` (sound only: its end ends playback).
fn read_sound(
    id: Id,
    mut out: std::process::ChildStdout,
    rate: u32,
    stop: Arc<AtomicBool>,
    got: Arc<AtomicBool>,
    control: Option<Arc<Mutex<Control>>>,
    sound_to: Option<SoundTo>,
) {
    // 10 ms blocks, stereo
    let frames = (rate / 100).max(1) as usize;
    let mut bytes = vec![0u8; frames * 2 * 4];
    let mut samples = vec![0f32; frames * 2];
    while !stop.load(Ordering::Relaxed) {
        if out.read_exact(&mut bytes).is_err() {
            break;
        }
        got.store(true, Ordering::Relaxed);
        for (s, b) in samples.iter_mut().zip(bytes.as_chunks::<4>().0) {
            *s = f32::from_le_bytes(*b);
        }
        if let Some(to) = &sound_to {
            to(&samples, rate);
        } else if let Some(slot) = crate::audio_host::slot_of(id) {
            slot.push(&samples, 2, rate);
        }
    }
    if let Some(control) = control {
        tool_ended(id, &stop, &got, &control);
    }
}

/// The tool's output ended by itself: played to the end, or (nothing came) it can't read the
/// file either.
fn tool_ended(id: Id, stop: &AtomicBool, got: &AtomicBool, control: &Mutex<Control>) {
    if stop.load(Ordering::Relaxed) {
        return;
    }
    if got.load(Ordering::Relaxed) {
        ended(id, stop, control);
        return;
    }
    let mut c = control.lock();
    tracing::warn!(%id, input = %c.settings.input, "media: nothing here reads it");
    c.state = state::ERROR;
    c.from_ms = 0;
    c.since = None;
    let why = c.cant.clone();
    let input = c.settings.input.clone();
    drop(c);
    media_source::note(Some(id), &input, why);
}

/// A run's output ended by itself (not stopped): the file played to its end (and shows nothing
/// more when it clears at its end).
fn ended(id: Id, stop: &AtomicBool, control: &Mutex<Control>) {
    if stop.load(Ordering::Relaxed) {
        return;
    }
    let mut c = control.lock();
    c.state = state::ENDED;
    c.from_ms = 0;
    c.since = None;
    let clear = c.settings.clear_on_end;
    drop(c);
    if clear {
        crate::frames::forget(id);
    }
}

/// A file's frames in order, as fast as they're read (a stinger that AVFoundation can't read:
/// WebM with its alpha), through the `ffmpeg` tool: straight RGBA, each with its time, turned
/// upright by a rotation stored in the file.
pub struct Frames {
    child: Child,
    out: std::process::ChildStdout,
    size: (u32, u32),
    fps: f64,
    /// Frames read so far, and one read ahead when opening.
    read: u64,
    first: Option<Vec<u8>>,
    pub duration_ms: u32,
}

impl Frames {
    /// Opens `path` (`None`: no ffmpeg, or nothing it can read).
    pub fn open(path: &str) -> Option<Frames> {
        let probe = lightair_render::media::probe(Path::new(path)).ok()?;
        let (w, h) = (probe.width, probe.height);
        if w == 0 || h == 0 {
            return None;
        }
        let webm = path.to_ascii_lowercase().ends_with(".webm");
        // VP9's own decoder keeps the alpha FFmpeg's built-in one drops; VP8 then plain
        for decoder in [webm.then_some("libvpx-vp9"), webm.then_some("libvpx"), None] {
            let Some((child, mut out)) = Frames::spawn(path, decoder, (w, h)) else { continue };
            let mut first = vec![0u8; w as usize * h as usize * 4];
            if out.read_exact(&mut first).is_ok() {
                let duration_ms = probe.duration_ms.min(u32::MAX as u64) as u32;
                return Some(Frames {
                    child,
                    out,
                    size: (w, h),
                    fps: probe.fps.max(1.0),
                    read: 0,
                    first: Some(first),
                    duration_ms,
                });
            }
            let mut child = child;
            let _ = child.kill();
            let _ = child.wait();
            if decoder.is_none() {
                break;
            }
        }
        None
    }

    fn spawn(path: &str, decoder: Option<&str>, _size: (u32, u32)) -> Option<(Child, std::process::ChildStdout)> {
        let ffmpeg = lightair_render::media::ffmpeg().ok()?;
        let mut cmd = tool(ffmpeg);
        cmd.args(["-hide_banner", "-loglevel", "error", "-nostdin"]);
        if let Some(d) = decoder {
            cmd.args(["-c:v", d]);
        }
        cmd.arg("-i").arg(path);
        cmd.args(["-map", "0:v:0", "-an", "-f", "rawvideo", "-pix_fmt", "rgba", "-"]);
        cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
        let mut child = cmd.spawn().ok()?;
        let out = child.stdout.take()?;
        Some((child, out))
    }

    /// The next frame and its time (ms from the file's start); `None` at the end.
    pub fn next_frame(&mut self) -> Option<(u32, Picture)> {
        let (w, h) = self.size;
        let bytes = match self.first.take() {
            Some(b) => b,
            None => {
                let mut b = vec![0u8; w as usize * h as usize * 4];
                self.out.read_exact(&mut b).ok()?;
                b
            }
        };
        let at = (self.read as f64 * 1000.0 / self.fps) as u32;
        self.read += 1;
        let buffer = crate::buffers::from_rgba(&bytes, w, h)?;
        #[cfg(windows)]
        return Some((at, buffer));
        // SAFETY: the buffer's one reference is given up to the pixel buffer, which releases it
        #[cfg(target_os = "macos")]
        let pixels = unsafe {
            lightair_render::texture::PixelBuffer::from_raw(
                objc2_core_foundation::CFRetained::into_raw(buffer).as_ptr().cast(),
            )
        }?;
        #[cfg(target_os = "macos")]
        Some((at, pixels))
    }
}

/// A stinger frame as [`Frames`] reads it: a pixel buffer (macOS), a Lightair buffer (Windows).
#[cfg(target_os = "macos")]
pub type Picture = lightair_render::texture::PixelBuffer;
#[cfg(windows)]
pub type Picture = crate::buffers::Buffer;

impl Drop for Frames {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
