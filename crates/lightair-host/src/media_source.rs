//! Live media played by Lightair's own reader (`lightair_media`) in real time: every media
//! source (`ffmpeg_source`, the OBS-compatible id), a playlist's files, the soundboard's pads
//! and the Library's player, on macOS and Windows alike ([`crate::media_runtime::MediaRuntime`]
//! runs it; on Windows Media Foundation's reader comes after it for a file it refuses).
//!
//! - **A local file**: its pictures through the reader's real-time cursor
//!   ([`reader::RealTime`] over a streaming cursor, [`reader::Media::video_streaming`]: the frame
//!   shown on the run's clock, looping seamlessly, at a speed; only the two pictures decoded
//!   ahead and the one shown are held), decoded on the GPU by the platform's decoder
//!   (VideoToolbox; Direct3D 11) or in software (VP9, VP9 with alpha, AV1, Motion JPEG); its
//!   sound decoded on a thread of its own and pushed as it comes due.
//! - **An HTTP(S) file, an HLS stream or a live input** (`input`: SRT, UDP and RTP, RTMP and
//!   RTMPS, RTSP): one demuxer over the network (`lightair_media::net`; a live input connects
//!   again by itself when its source comes back), both streams decoded on one thread, each
//!   picture and each part of the sound handed over when it's due. Other URLs are the tool's.
//! - **Pictures** become Lightair buffers published by the source's id
//!   ([`crate::media_pictures`], [`crate::frames`]); **sound** goes into the mixer's feed for the
//!   source at the engine's rate (resampled as the reader resamples, an FFT resampler), or to
//!   the player's own output. A speed other than 100% plays the sound faster or slower with its
//!   pitch, as OBS's media source does.
//! - **A stinger's frames** ([`FileFrames`]): a streaming cursor read in order, as fast as asked.
//!
//! When a file can't be read at all, [`cant_read`] says why ([`CantRead`]), for the UI.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use lightair_media::decode::{self, AudioDecoder, VideoDecoder, VideoFrame, VideoOptions};
use lightair_media::reader;
use lightair_media::{Demuxer, Error, SeekMode, Timebase, Track, TrackKind};
use lightair_model::Id;
use parking_lot::Mutex;

use crate::media_pictures::{Look, Pictures};
use crate::media_runtime::SoundTo;

// ---------------------------------------------------------------------------------------------
// Can't read: what the UI says about a file nothing here reads

/// Why a media file (or stream) doesn't play, for the UI's message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CantRead {
    /// The file isn't there.
    Missing,
    /// A format Lightair doesn't read, by the name people know it by ("AVI", "Windows Media",
    /// "Flash video", "MPEG program stream"…); "unknown" for a file that isn't media it
    /// recognises.
    Unsupported(String),
    /// No decoder on this computer for the codec, named ("HEVC", "VP9"…).
    NoDecoder(String),
    /// Damaged: nothing could be read (`partly: false`), or it plays what could be read.
    Damaged { partly: bool },
}

impl CantRead {
    /// What a reading error means for the UI; `None` when it says nothing about the file (a
    /// network or other passing failure).
    pub fn of(e: &Error) -> Option<CantRead> {
        match e {
            Error::Io(io) if io.kind() == std::io::ErrorKind::NotFound => Some(CantRead::Missing),
            Error::Io(_) => None,
            Error::Unsupported(format) => Some(CantRead::Unsupported(format.name().to_string())),
            Error::NoDecoder(codec) => Some(CantRead::NoDecoder(codec.clone())),
            Error::Invalid(_) => Some(CantRead::Damaged { partly: false }),
            Error::Platform { .. } => None,
        }
    }

    /// Whether the file plays anyway (damaged, showing what could be read).
    pub fn plays(&self) -> bool {
        matches!(self, CantRead::Damaged { partly: true })
    }
}

#[derive(Default)]
struct Problems {
    by_source: HashMap<Id, CantRead>,
    by_input: HashMap<String, CantRead>,
}

static PROBLEMS: LazyLock<Mutex<Problems>> = LazyLock::new(Default::default);

/// Why the media source (or soundboard) `source` doesn't play its file, or plays it damaged;
/// `None` while it plays (or hasn't tried). Any thread; cheap.
pub fn cant_read(source: Id) -> Option<CantRead> {
    PROBLEMS.lock().by_source.get(&source).cloned()
}

/// [`cant_read`] by the file or URL itself (a stinger's file, a playlist's file).
pub fn cant_read_input(input: &str) -> Option<CantRead> {
    PROBLEMS.lock().by_input.get(input).cloned()
}

/// Records what playing `input` (for `source`, if a source plays it) came to: `None` once it
/// plays.
pub fn note(source: Option<Id>, input: &str, why: Option<CantRead>) {
    let mut p = PROBLEMS.lock();
    match why {
        Some(w) => {
            if let Some(s) = source {
                p.by_source.insert(s, w.clone());
            }
            p.by_input.insert(input.to_string(), w);
        }
        None => {
            if let Some(s) = source {
                p.by_source.remove(&s);
            }
            p.by_input.remove(input);
        }
    }
}

/// `source` is gone: nothing more to say about it.
pub(crate) fn forget(source: Id) {
    PROBLEMS.lock().by_source.remove(&source);
}

// ---------------------------------------------------------------------------------------------
// Playing

/// Sound handed over this far ahead of when it's due (about what the mixer's feed keeps).
const LEAD: Duration = Duration::from_millis(20);
/// A picture later than this is skipped (network streams; a file's cursor always shows the one
/// due).
const LATE: Duration = Duration::from_millis(60);
/// How long a network input may take to open before the tool is tried instead.
const OPENING: Duration = Duration::from_secs(5);
/// The longest silence a gap in a stream's sound is filled with; past it the sound starts again
/// where it is (a live stream's jump).
const STREAM_GAP_NS: i64 = 2_000_000_000;

/// What a run plays, and whom it tells.
pub(crate) struct Job {
    pub id: Id,
    pub input: String,
    pub local: bool,
    pub from_ms: i64,
    pub looping: bool,
    /// 1.0 is normal speed.
    pub speed: f64,
    /// The engine's rate.
    pub rate: u32,
    /// Set to stop the run; its threads end soon after.
    pub stop: Arc<AtomicBool>,
    pub sound_to: Option<SoundTo>,
    /// The pictures' size, as shown (upright), when it's known or changes.
    pub size: Arc<dyn Fn((u32, u32)) + Send + Sync>,
    /// The run played to its end by itself (not stopped).
    pub ended: Arc<dyn Fn() + Send + Sync>,
}

/// What an opened input is: its pictures' size (upright; 0×0 for sound only, or not known yet)
/// and length (0: not known, or live).
pub(crate) struct Opened {
    pub size: (u32, u32),
    pub duration_ms: i64,
    /// Damaged, but played as far as it reads.
    pub damaged: bool,
}

/// How pictures are decoded for a live source: on the GPU (an IOSurface on macOS, a Direct3D 11
/// texture on Windows), converted there into its buffers; 8-bit is enough for them, except while
/// a canvas is HDR (an HDR video's 10 bits kept for it).
fn video_options() -> VideoOptions {
    let hdr = crate::show::snapshot()
        .is_some_and(|s| s.workspace.canvases.iter().any(|c| s.workspace.canvas_colour(c.id).is_hdr()));
    VideoOptions { gpu: true, keep_depth: hdr }
}

/// Whether the reader plays `input` (a network input other than HTTP(S), HLS and the live
/// inputs `lightair_media::net` pulls is the tool's).
fn reads(input: &str, local: bool) -> bool {
    if local {
        return true;
    }
    let lower = input.to_ascii_lowercase();
    lower.starts_with("http://")
        || lower.starts_with("https://")
        || lightair_media::net::is_live(&lower)
        || Path::new(&lower).is_absolute()
}

/// Starts playing `job` on threads of its own. `Err(Some(e))`: the reader can't play it (why);
/// `Err(None)`: not an input it reads (left to the tool). Nothing is left running on an error.
pub(crate) fn play(job: Job) -> Result<Opened, Option<Error>> {
    if job.input.is_empty() || !reads(&job.input, job.local) {
        return Err(None);
    }
    let lower = job.input.to_ascii_lowercase();
    if lower.starts_with("http://")
        || lower.starts_with("https://")
        || is_playlist(&lower)
        || lightair_media::net::is_live(&lower)
    {
        play_stream(job)
    } else {
        play_file(job).map_err(Some)
    }
}

fn is_playlist(lower: &str) -> bool {
    let path = lower.split(['?', '#']).next().unwrap_or("");
    path.ends_with(".m3u8") || path.ends_with(".m3u")
}

/// The run's clock: the wall time media time `from_ns` plays at, and the speed.
#[derive(Clone, Copy)]
struct Clock {
    origin: Instant,
    from_ns: i64,
    speed: f64,
}

impl Clock {
    /// When media time `ns` (counted on from `from_ns`, loops included) is due.
    fn due(&self, ns: i64) -> Instant {
        let after = ((ns - self.from_ns) as f64 / self.speed).max(0.0);
        self.origin + Duration::from_nanos(after as u64)
    }
}

/// Waits until `due` (`false`: stopped meanwhile).
fn wait_until(due: Instant, stop: &AtomicBool) -> bool {
    loop {
        if stop.load(Ordering::Relaxed) {
            return false;
        }
        let now = Instant::now();
        if now >= due {
            return true;
        }
        std::thread::sleep((due - now).min(Duration::from_millis(20)));
    }
}

/// A run's parts (pictures, sound): the last to end by itself ends the run.
struct Parts {
    left: AtomicUsize,
    stop: Arc<AtomicBool>,
    ended: Arc<dyn Fn() + Send + Sync>,
}

impl Parts {
    fn done(&self) {
        if self.left.fetch_sub(1, Ordering::AcqRel) == 1 && !self.stop.load(Ordering::Relaxed) {
            (self.ended)();
        }
    }
}

/// The loop's length: the shown track's (as the real-time cursor takes it), else the file's.
fn length_ns(track: Option<&Track>, file_ns: i64) -> i64 {
    track.and_then(|t| t.duration.map(|d| t.timebase.to_ns(d))).filter(|d| *d > 0).unwrap_or(file_ns.max(0))
}

// ------------------------------------------------------------------------- a local file

fn play_file(job: Job) -> Result<Opened, Error> {
    let path = Path::new(&job.input);
    let media = reader::open(path)?;
    let video_track = media.video_track().cloned();
    let audio_track = media.audio_track(None).cloned();
    if video_track.is_none() && audio_track.is_none() {
        return Err(Error::Invalid("nothing to play".into()));
    }
    let from_ns = job.from_ms.max(0) * 1_000_000;
    let shown = video_track.as_ref().or(audio_track.as_ref());
    let length = length_ns(shown, media.info().duration_ns);
    let from_ns = if job.looping && length > 0 { from_ns % length } else { from_ns };
    // the pictures' cursor (nothing kept behind the one shown), decoding from where it plays: a
    // codec this computer can't decode is said before anything starts
    let video = match &video_track {
        Some(_) => {
            let mut v = media.video_streaming(video_options())?;
            v.prepare_ns(from_ns)?;
            Some(v)
        }
        None => None,
    };
    let mut audio = match &audio_track {
        Some(t) => Some(AudioIn::open(lightair_media::demux::open(path)?, t)?),
        None => None,
    };
    if let Some(a) = audio.as_mut() {
        a.seek(from_ns)?;
    }
    let size = video_track.as_ref().and_then(|t| t.video.as_ref()).map_or((0, 0), |v| v.shown_size());
    let opened = Opened {
        size,
        duration_ms: media.info().duration_ns.max(0) / 1_000_000,
        damaged: !media.info().warnings.is_empty(),
    };
    let clock = Clock { origin: Instant::now(), from_ns, speed: job.speed };
    let parts = Arc::new(Parts {
        left: AtomicUsize::new(usize::from(video.is_some()) + usize::from(audio.is_some())),
        stop: job.stop.clone(),
        ended: job.ended.clone(),
    });
    let fail = |e: std::io::Error| {
        job.stop.store(true, Ordering::Relaxed);
        Error::Io(e)
    };
    let fps = match &video_track {
        Some(t) => t.video.as_ref().and_then(|v| v.frame_rate).map(|r| f64::from(r.num) / f64::from(r.den.max(1))),
        None => Some(0.0),
    };
    crate::frames::set_rate(job.id, fps.map(|f| f * job.speed.abs()));
    if let (Some(v), Some(track)) = (video, video_track.as_ref()) {
        // the reader's real-time cursor on the run's clock: media time `from_ns` at its start
        let mut rt = reader::RealTime::new(v, 0, job.speed, job.looping);
        rt.start_at(from_ns, 0);
        let (look, tb) = (Look::of(track), track.timebase);
        let (id, stop, parts, size) = (job.id, job.stop.clone(), parts.clone(), job.size.clone());
        std::thread::Builder::new()
            .name("lightair-media-video".into())
            .spawn(move || show_pictures(id, rt, tb, look, clock.origin, &stop, size.as_ref(), &parts))
            .map_err(fail)?;
    }
    if let Some(a) = audio {
        let out = AudioOut::new(job.id, job.sound_to.clone(), job.rate, clock, job.stop.clone(), i64::MAX);
        let (looping, stop, parts) = (job.looping, job.stop.clone(), parts.clone());
        std::thread::Builder::new()
            .name("lightair-media-audio".into())
            .spawn(move || file_sound(a, out, looping, length, &stop, &parts))
            .map_err(fail)?;
    }
    Ok(opened)
}

/// Shows the picture of the local file `input` at `ms` for `id` (a paused source moved), on a
/// thread of its own; nothing when it can't be read.
pub(crate) fn show_still(id: Id, input: &str, ms: i64) {
    let input = input.to_string();
    let _ = std::thread::Builder::new().name("lightair-media-still".into()).spawn(move || {
        let still = || -> Result<Option<crate::buffers::Buffer>, Error> {
            let media = reader::open(Path::new(&input))?;
            let Some(track) = media.video_track().cloned() else { return Ok(None) };
            let mut video = media.video_streaming(video_options())?;
            let Some(f) = video.frame_at_ns(ms.max(0) * 1_000_000)? else { return Ok(None) };
            Ok(Pictures::new().buffer(&f, Look::of(&track)))
        };
        match still() {
            Ok(Some(b)) => crate::frames::publish(id, b),
            Ok(None) => {}
            Err(e) => tracing::debug!("media: no picture at {ms} ms: {e}"),
        }
    });
}

/// How many pictures a file's pictures are converted ahead of the one waiting to be shown, on
/// Windows. Each is converted on the device every decoder shares (the video processor, then a
/// wait until the GPU has done everything queued before it, other sources' decoding and
/// conversions included), so with several 4K sources one conversion can take longer than a
/// frame; converted ahead, it's still shown on time.
#[cfg(windows)]
const PICTURES_AHEAD: usize = 2;

/// A file's pictures shown on the run's clock (ns since `origin`), each when it's due: on
/// Windows by a thread of its own while the next ones are converted ([`PICTURES_AHEAD`]),
/// elsewhere by the thread converting them, just after each.
#[allow(clippy::too_many_arguments)]
fn show_pictures(
    id: Id,
    rt: reader::RealTime,
    tb: Timebase,
    look: Look,
    origin: Instant,
    stop: &AtomicBool,
    size: &(dyn Fn((u32, u32)) + Send + Sync),
    parts: &Parts,
) {
    #[cfg(windows)]
    let ended = std::thread::scope(|scope| {
        let (to_show, made) = std::sync::mpsc::sync_channel::<(Instant, crate::buffers::Buffer)>(PICTURES_AHEAD);
        let showing = std::thread::Builder::new().name("lightair-media-show".into()).spawn_scoped(scope, move || {
            let mut known = (0, 0);
            for (due, b) in made {
                if !wait_until(due, stop) {
                    return;
                }
                publish(id, b, &mut known, size);
            }
        });
        if let Err(e) = showing {
            tracing::warn!("media: the pictures can't be shown: {e}");
            return false;
        }
        // made ahead: the ones waiting in the channel and the one waiting for its time
        let pictures = Pictures::ahead(PICTURES_AHEAD + 1);
        make_pictures(rt, tb, look, origin, stop, pictures, |due, b| to_show.send((due, b)).is_ok())
    });
    #[cfg(not(windows))]
    let ended = {
        let mut known = (0, 0);
        make_pictures(rt, tb, look, origin, stop, Pictures::new().for_source(id), |due, b| {
            if !wait_until(due, stop) {
                return false;
            }
            publish(id, b, &mut known, size);
            true
        })
    };
    if ended {
        parts.done();
    }
}

/// A file's pictures on the run's clock (ns since `origin`): each one the cursor gives for a
/// time made a buffer and handed to `show` with when it's due (`show` says `false` once the
/// run is stopped); then on to the time the next is due (or to now, when it fell behind: the
/// frames between are skipped). `true` when the pictures ended by themselves.
fn make_pictures(
    mut rt: reader::RealTime,
    tb: Timebase,
    look: Look,
    origin: Instant,
    stop: &AtomicBool,
    mut pictures: Pictures,
    mut show: impl FnMut(Instant, crate::buffers::Buffer) -> bool,
) -> bool {
    let mut shown: Option<i64> = None;
    let mut at = 0i64;
    loop {
        if stop.load(Ordering::Relaxed) {
            return false;
        }
        let f = match rt.frame(at) {
            Ok(Some(f)) => f,
            Ok(None) => {
                // the clock passed the end while the pictures were behind it (a busy machine): the
                // file's last picture is the one left, not one skipped short of it
                let last = (rt.duration_ns() > 0).then(|| rt.frame(rt.clock_at(rt.duration_ns() - 1, at)));
                if let Some(Ok(Some(f))) = last
                    && shown != Some(f.pts)
                    && let Some(b) = pictures.buffer(&f, look)
                {
                    show(Instant::now(), b);
                }
                break;
            }
            Err(e) => {
                tracing::warn!("media: the pictures stopped: {e}");
                break;
            }
        };
        // on to when the next frame is due: its own time when it's decoded, else this one's end
        // (in nanoseconds rounded up, so the cursor finds it there and not the one before)
        let end = rt.next_ns().unwrap_or_else(|| tb.to_ns(f.pts + f.duration.max(1))) + 1;
        let next = rt.clock_at(end, at);
        // (a frame with no length of its own: looked at again shortly)
        let next = if next > at { next } else { at + 5_000_000 };
        if shown != Some(f.pts) {
            shown = Some(f.pts);
            // one picture, or (deinterlacing a picture's fields) two, the second half a frame on
            for (part, b) in pictures.buffers(&f, look) {
                let when = at.max(0) + ((next - at) as f64 * part) as i64;
                if !show(origin + Duration::from_nanos(when as u64), b) {
                    return false;
                }
            }
        }
        drop(f);
        let now = origin.elapsed().as_nanos() as i64;
        at = next.max(now);
    }
    true
}

/// A buffer's size in pixels.
#[cfg(target_os = "macos")]
pub(crate) fn b_size(b: &crate::buffers::Buffer) -> (u32, u32) {
    (objc2_core_video::CVPixelBufferGetWidth(b) as u32, objc2_core_video::CVPixelBufferGetHeight(b) as u32)
}

#[cfg(windows)]
pub(crate) fn b_size(b: &crate::buffers::Buffer) -> (u32, u32) {
    b.size()
}

/// A file's sound: decoded ahead, handed over as it comes due, round again when looping.
fn file_sound(mut a: AudioIn, mut out: AudioOut, looping: bool, length: i64, stop: &AtomicBool, parts: &Parts) {
    // the loop's start on the media clock (ns), and where it was started from
    let mut base = 0i64;
    loop {
        if stop.load(Ordering::Relaxed) {
            return;
        }
        match a.next() {
            Ok(Some((ns, rate, stereo))) => {
                let mut stereo = &stereo[..];
                if looping && length > 0 {
                    // the loop's end cuts it
                    let keep = ((length - ns) as i128 * rate as i128 / 1_000_000_000).max(0) as usize;
                    if keep == 0 {
                        if !next_loop(&mut a, &mut out, &mut base, length) {
                            break;
                        }
                        continue;
                    }
                    stereo = &stereo[..(keep * 2).min(stereo.len())];
                }
                if !out.feed(base + ns, rate, stereo) {
                    return;
                }
            }
            Ok(None) if looping && length > 0 => {
                if !next_loop(&mut a, &mut out, &mut base, length) {
                    break;
                }
            }
            Ok(None) => break,
            Err(e) => {
                tracing::warn!("media: the sound stopped: {e}");
                break;
            }
        }
    }
    if out.finish() {
        parts.done();
    }
}

/// Round again: silence to the loop's end, then the file from its start.
fn next_loop(a: &mut AudioIn, out: &mut AudioOut, base: &mut i64, length: i64) -> bool {
    *base += length;
    out.silence_to(*base);
    a.seek(0).is_ok()
}

// ------------------------------------------------------------------------- the sound

/// One audio track decoded in order from a demuxer: stereo frames with their media time.
struct AudioIn {
    demux: Box<dyn Demuxer>,
    dec: Box<dyn AudioDecoder>,
    track: usize,
    tb: Timebase,
    rate: u32,
    preroll: i64,
    flushed: bool,
    /// Samples before this media time (ns) are dropped (a seek decodes from a little before).
    from_ns: i64,
}

impl AudioIn {
    fn open(mut demux: Box<dyn Demuxer>, track: &Track) -> Result<AudioIn, Error> {
        demux.select(&[track.index]);
        let dec = decode::audio_decoder(track)?;
        let info = track.audio.as_ref().ok_or_else(|| Error::Invalid("no sound".into()))?;
        Ok(AudioIn {
            demux,
            dec,
            track: track.index,
            tb: track.timebase,
            rate: info.rate.max(1),
            preroll: info.frame_samples.max(1024) as i64 * 2,
            flushed: false,
            from_ns: 0,
        })
    }

    /// Reads on from media time `ns` (decoding from a packet or two before it).
    fn seek(&mut self, ns: i64) -> Result<(), Error> {
        let _ = self.dec.reset();
        self.flushed = false;
        self.from_ns = ns;
        let back = ns - self.preroll * 1_000_000_000 / self.rate as i64;
        self.demux.seek(self.track, self.tb.from_ns(back.max(0)), SeekMode::SyncBefore)?;
        Ok(())
    }

    /// The next decoded run: its media time (ns), rate and stereo samples; `None` at the end.
    fn next(&mut self) -> Result<Option<(i64, u32, Vec<f32>)>, Error> {
        let mut errors = 0;
        loop {
            match self.dec.receive() {
                Ok(Some(f)) => {
                    let rate = f.rate.max(1);
                    let ch = f.channels.max(1);
                    let mut ns = (f.pts as i128 * 1_000_000_000 / rate as i128) as i64;
                    let mut samples = reader::remix(&f.samples, ch, 2);
                    // before where it plays from (priming, the seek's run-up)
                    let skip = ((self.from_ns - ns) as i128 * rate as i128 / 1_000_000_000).max(0) as usize;
                    if skip > 0 {
                        if skip * 2 >= samples.len() {
                            continue;
                        }
                        samples.drain(..skip * 2);
                        ns += (skip as i128 * 1_000_000_000 / rate as i128) as i64;
                    }
                    return Ok(Some((ns, rate, samples)));
                }
                Ok(None) => {}
                Err(e) => tracing::debug!("media: decoded sound lost: {e}"),
            }
            if self.flushed {
                return Ok(None);
            }
            match self.demux.read() {
                Ok(Some(p)) if p.track == self.track => {
                    if let Err(e) = self.dec.send(&p) {
                        tracing::debug!("media: sound at {} didn't decode (skipped): {e}", p.pts);
                    }
                }
                Ok(Some(_)) => {}
                Ok(None) => {
                    let _ = self.dec.flush();
                    self.flushed = true;
                }
                Err(e) => {
                    errors += 1;
                    tracing::warn!("media: damaged sound skipped: {e}");
                    if errors > 32 {
                        let _ = self.dec.flush();
                        self.flushed = true;
                    }
                }
            }
        }
    }
}

/// Sound resampled as it streams in (the reader's FFT resampler, kept between blocks), its
/// delay trimmed from the start.
struct Resampler {
    fft: rubato::Fft<f32>,
    from: u32,
    to: u32,
    input: Vec<f32>,
    /// Output frames still to drop (the resampler's delay), and frames in and out so far.
    delay: usize,
    frames_in: u64,
    frames_out: u64,
}

impl Resampler {
    const CHUNK: usize = 1024;

    fn new(from: u32, to: u32) -> Option<Resampler> {
        use rubato::{Fft, FixedSync, Resampler as _};
        let sub = if to < from { 1 } else { 4 };
        let fft = Fft::<f32>::new_custom(
            from as usize,
            to as usize,
            Self::CHUNK,
            sub,
            2,
            rubato::WindowFunction::BlackmanHarris2,
            FixedSync::Input,
        )
        .map_err(|e| tracing::warn!("media: no resampler from {from} to {to}: {e}"))
        .ok()?;
        let delay = fft.output_delay();
        Some(Resampler { fft, from, to, input: Vec::new(), delay, frames_in: 0, frames_out: 0 })
    }

    /// Takes stereo `samples`, adding what's ready to `out`.
    fn push(&mut self, samples: &[f32], out: &mut Vec<f32>) {
        self.input.extend_from_slice(samples);
        self.frames_in += (samples.len() / 2) as u64;
        self.run(out);
    }

    fn run(&mut self, out: &mut Vec<f32>) {
        use rubato::Resampler as _;
        use rubato::audioadapter_buffers::direct::InterleavedSlice;
        let need = Self::CHUNK * 2;
        let mut at = 0;
        while self.input.len() - at >= need {
            let chunk = &self.input[at..at + need];
            at += need;
            let Ok(slice) = InterleavedSlice::new(chunk, 2, Self::CHUNK) else { break };
            let Ok(done) = self.fft.process(&slice, None) else { break };
            let data = done.take_data();
            let skip = (self.delay * 2).min(data.len());
            self.delay -= skip / 2;
            let fresh = &data[skip..];
            // never past what the input's length makes
            let most = (self.frames_in * self.to as u64).div_ceil(self.from as u64);
            let room = most.saturating_sub(self.frames_out) as usize * 2;
            let fresh = &fresh[..fresh.len().min(room)];
            self.frames_out += (fresh.len() / 2) as u64;
            out.extend_from_slice(fresh);
        }
        self.input.drain(..at);
    }

    /// The rest, once the input has ended.
    fn flush(&mut self, out: &mut Vec<f32>) {
        let most = (self.frames_in * self.to as u64).div_ceil(self.from as u64);
        let mut rounds = 0;
        while self.frames_out < most && rounds < 8 {
            let pad = Self::CHUNK * 2 - self.input.len() % (Self::CHUNK * 2);
            self.input.resize(self.input.len() + pad, 0.0);
            self.run(out);
            rounds += 1;
        }
    }
}

/// Where a run's sound goes: the mixer's feed for the source (or the player's own output), at
/// the engine's rate, each block handed over as it comes due on the run's clock.
struct AudioOut {
    id: Id,
    sound_to: Option<SoundTo>,
    slot: Option<Arc<crate::audio_host::FeedSlot>>,
    engine: u32,
    clock: Clock,
    stop: Arc<AtomicBool>,
    /// The media time the next input sample stands for, as a start and samples since at `rate`.
    start_ns: i64,
    since: u64,
    rate: u32,
    resampler: Option<Resampler>,
    /// Sound at the engine's rate not handed over yet, and frames handed over so far.
    pending: Vec<f32>,
    pushed: u64,
    /// The longest gap filled with silence (ns); past it the sound starts again where it is.
    max_gap_ns: i64,
}

impl AudioOut {
    fn new(
        id: Id,
        sound_to: Option<SoundTo>,
        engine: u32,
        clock: Clock,
        stop: Arc<AtomicBool>,
        max_gap_ns: i64,
    ) -> AudioOut {
        let slot = if sound_to.is_none() { crate::audio_host::slot_of(id) } else { None };
        AudioOut {
            id,
            sound_to,
            slot,
            engine: engine.max(1),
            clock,
            stop,
            start_ns: clock.from_ns,
            since: 0,
            rate: 0,
            resampler: None,
            pending: Vec::new(),
            pushed: 0,
            max_gap_ns,
        }
    }

    fn next_ns(&self) -> i64 {
        if self.rate == 0 {
            return self.start_ns;
        }
        self.start_ns + (self.since as i128 * 1_000_000_000 / self.rate as i128) as i64
    }

    /// Sound at media time `ns`, `rate`, stereo; `false` once stopped.
    fn feed(&mut self, ns: i64, rate: u32, stereo: &[f32]) -> bool {
        if rate != self.rate {
            // (from where it is now, at the new rate)
            let at = self.next_ns();
            self.pending_flush();
            self.start_ns = at;
            self.since = 0;
            self.rate = rate;
            let effective = (rate as f64 * self.clock.speed).round().max(1.0) as u32;
            self.resampler = (effective != self.engine).then(|| Resampler::new(effective, self.engine)).flatten();
        }
        let next = self.next_ns();
        let mut data = stereo;
        if ns < next {
            // overlaps what was played
            let skip = ((next - ns) as i128 * rate as i128 / 1_000_000_000) as usize;
            if skip * 2 >= data.len() {
                return !self.stop.load(Ordering::Relaxed);
            }
            data = &data[skip * 2..];
        } else if ns - next > self.max_gap_ns {
            // a jump: on from here, no silence
            self.start_ns = ns;
            self.since = 0;
        } else {
            let gap = ((ns - next) as i128 * rate as i128 / 1_000_000_000) as usize;
            if gap > 0 && !self.input(&vec![0.0; gap * 2]) {
                return false;
            }
        }
        self.input(data)
    }

    /// Silence up to media time `ns` (a loop's end).
    fn silence_to(&mut self, ns: i64) {
        if self.rate == 0 {
            return;
        }
        let gap = ((ns - self.next_ns()) as i128 * self.rate as i128 / 1_000_000_000).max(0) as usize;
        if gap > 0 {
            self.input(&vec![0.0; gap * 2]);
        }
    }

    fn input(&mut self, stereo: &[f32]) -> bool {
        self.since += (stereo.len() / 2) as u64;
        match self.resampler.as_mut() {
            Some(r) => r.push(stereo, &mut self.pending),
            None => self.pending.extend_from_slice(stereo),
        }
        self.hand_over(false)
    }

    fn pending_flush(&mut self) {
        if let Some(r) = self.resampler.as_mut() {
            r.flush(&mut self.pending);
        }
    }

    /// Hands over whole 10 ms blocks as they come due (and the rest when `all`); `false` once
    /// stopped.
    fn hand_over(&mut self, all: bool) -> bool {
        let block = (self.engine as usize / 100).max(1) * 2;
        let mut at = 0;
        while self.pending.len() - at >= block || (all && at < self.pending.len()) {
            let n = block.min(self.pending.len() - at);
            let due = self.clock.origin + Duration::from_nanos(self.pushed * 1_000_000_000 / self.engine as u64);
            if !wait_until(due.checked_sub(LEAD).unwrap_or(due), &self.stop) {
                return false;
            }
            let part = &self.pending[at..at + n];
            if let Some(to) = &self.sound_to {
                to(part, self.engine);
            } else if let Some(slot) = &self.slot {
                slot.push(part, 2, self.engine);
            } else if let Some(slot) = crate::audio_host::slot_of(self.id) {
                slot.push(part, 2, self.engine);
                self.slot = Some(slot);
            }
            self.pushed += (n / 2) as u64;
            at += n;
        }
        self.pending.drain(..at);
        true
    }

    /// The input has ended: the rest handed over. `false` when stopped meanwhile.
    fn finish(&mut self) -> bool {
        self.pending_flush();
        self.hand_over(true)
    }
}

// ------------------------------------------------------------------------- over the network

/// The track shown of a kind: the first marked default, else the first.
fn pick(tracks: &[Track], kind: TrackKind) -> Option<Track> {
    let of = || {
        tracks.iter().filter(move |t| {
            t.kind == kind
                && (kind != TrackKind::Video || t.video.is_some())
                && (kind != TrackKind::Audio || t.audio.is_some())
        })
    };
    of().find(|t| t.default).or_else(|| of().next()).cloned()
}

fn play_stream(job: Job) -> Result<Opened, Option<Error>> {
    let (tx, rx) = std::sync::mpsc::channel();
    let stop = job.stop.clone();
    let live = lightair_media::net::is_live(&job.input);
    std::thread::Builder::new()
        .name("lightair-media-stream".into())
        .spawn(move || stream(job, tx))
        .map_err(|e| Some(Error::Io(e)))?;
    match rx.recv_timeout(OPENING) {
        Ok(opened) => opened.map_err(Some),
        // a live input that's not there yet keeps trying: connecting, with no picture (size 0×0)
        // until it comes
        Err(_) if live => Ok(Opened { size: (0, 0), duration_ms: 0, damaged: false }),
        Err(_) => {
            // too slow (or gone): left to the tool, and this one stops once it opens
            stop.store(true, Ordering::Relaxed);
            Err(None)
        }
    }
}

struct Stream {
    demux: Box<dyn Demuxer>,
    video: Option<(Track, Box<dyn VideoDecoder>, Look)>,
    audio: Option<(Track, Box<dyn AudioDecoder>)>,
}

impl Stream {
    /// Opens `input`; a live input waits for its source, and connects again, until `stop`.
    fn open(input: &str, stop: Arc<AtomicBool>) -> Result<Stream, Error> {
        let mut demux = lightair_media::net::open_with(input, stop)?;
        let tracks = demux.tracks().to_vec();
        let video = match pick(&tracks, TrackKind::Video) {
            Some(t) => {
                let dec = decode::video_decoder(&t, video_options())?;
                let look = Look::of(&t);
                Some((t, dec, look))
            }
            None => None,
        };
        let audio = match pick(&tracks, TrackKind::Audio) {
            Some(t) => Some((t.clone(), decode::audio_decoder(&t)?)),
            None => None,
        };
        if video.is_none() && audio.is_none() {
            return Err(Error::Invalid("nothing to play".into()));
        }
        let selected: Vec<usize> = video.iter().map(|v| v.0.index).chain(audio.iter().map(|a| a.0.index)).collect();
        demux.select(&selected);
        Ok(Stream { demux, video, audio })
    }
}

/// A network input on one thread: both streams decoded in the order they come, each picture
/// and each part of the sound handed over when it's due.
fn stream(job: Job, opened: std::sync::mpsc::Sender<Result<Opened, Error>>) {
    let mut s = match Stream::open(&job.input, job.stop.clone()) {
        Ok(s) => s,
        Err(e) => {
            // (when the opener has stopped waiting, the Inspector is told why)
            if let Err(std::sync::mpsc::SendError(Err(e))) = opened.send(Err(e))
                && !job.stop.load(Ordering::Relaxed)
            {
                tracing::info!(id = %job.id, "media: a network input didn't open ({e})");
                note(Some(job.id), &job.input, CantRead::of(&e));
            }
            return;
        }
    };
    let length = s.demux.duration_ns().unwrap_or(0);
    let size = s.video.as_ref().and_then(|v| v.0.video.as_ref()).map_or((0, 0), |v| v.shown_size());
    let from_ns = job.from_ms.max(0) * 1_000_000;
    if from_ns > 0 && length > 0 {
        let (t, tb) = match (&s.video, &s.audio) {
            (Some(v), _) => (v.0.index, v.0.timebase),
            (None, Some(a)) => (a.0.index, a.0.timebase),
            _ => unreachable!("one of them"),
        };
        let _ = s.demux.seek(t, tb.from_ns(from_ns % length), SeekMode::SyncBefore);
    }
    let send = opened.send(Ok(Opened { size, duration_ms: length / 1_000_000, damaged: false }));
    if send.is_err() || job.stop.load(Ordering::Relaxed) {
        return;
    }
    let stop = job.stop.clone();
    let mut pictures = Pictures::new().for_source(job.id);
    let mut last_picture: Option<i64> = None;
    let mut known = (0, 0);
    // the clock starts with the first thing decoded (a stream's times don't start at 0)
    let mut clock: Option<Clock> = None;
    let mut out: Option<AudioOut> = None;
    // added to every time: loops, and a live stream's jumps
    let mut shift = 0i64;
    // the first time read (before any shift), and the end of the last thing read (shifted)
    let mut first_raw: Option<i64> = None;
    let mut last_end = 0i64;
    let mut errors = 0;
    let mut flushed = false;
    'read: while !stop.load(Ordering::Relaxed) {
        let packet = match s.demux.read() {
            Ok(p) => p,
            Err(e) => {
                errors += 1;
                tracing::warn!(id = %job.id, "media: damaged data skipped: {e}");
                if errors > 64 {
                    break;
                }
                continue;
            }
        };
        errors = 0;
        match &packet {
            Some(p) => {
                if let Some((t, dec, _)) = s.video.as_mut()
                    && p.track == t.index
                    && let Err(e) = dec.send(p)
                {
                    tracing::debug!("media: a picture at {} didn't decode (skipped): {e}", p.pts);
                }
                if let Some((t, dec)) = s.audio.as_mut()
                    && p.track == t.index
                    && let Err(e) = dec.send(p)
                {
                    tracing::debug!("media: sound at {} didn't decode (skipped): {e}", p.pts);
                }
            }
            None if !flushed => {
                if let Some(v) = s.video.as_mut() {
                    let _ = v.1.flush();
                }
                if let Some(a) = s.audio.as_mut() {
                    let _ = a.1.flush();
                }
                flushed = true;
            }
            None => {}
        }
        // what's decoded, each when it's due
        loop {
            let mut any = false;
            if let Some((t, dec, look)) = s.video.as_mut() {
                match dec.receive() {
                    Ok(Some(f)) => {
                        any = true;
                        let raw = t.timebase.to_ns(f.pts);
                        // how far apart its pictures are (a frame's length, for a deinterlaced
                        // frame's second picture)
                        let gap =
                            last_picture.replace(raw).map(|p| raw - p).filter(|g| (4_000_000..100_000_000).contains(g));
                        first_raw.get_or_insert(raw);
                        let ns = raw + shift;
                        let c = *clock.get_or_insert(Clock { origin: Instant::now(), from_ns: ns, speed: job.speed });
                        let ns = resync(&c, ns, &mut shift);
                        last_end = last_end.max(ns + t.timebase.to_ns(f.duration.max(1)));
                        let due = c.due(ns);
                        if Instant::now() > due + LATE {
                            continue;
                        }
                        let pictures_of = pictures.buffers(&f, *look);
                        let frame_ns = gap.unwrap_or_else(|| t.timebase.to_ns(f.duration.max(1)));
                        for (part, b) in pictures_of {
                            // (the second of two pictures: half a frame on)
                            let due = due + Duration::from_nanos((frame_ns as f64 * part / job.speed.max(0.01)) as u64);
                            if !wait_until(due, &stop) {
                                break 'read;
                            }
                            publish(job.id, b, &mut known, job.size.as_ref());
                        }
                    }
                    Ok(None) => {}
                    Err(e) => tracing::debug!("media: a decoded picture was lost: {e}"),
                }
            }
            if let Some((_, dec)) = s.audio.as_mut() {
                match dec.receive() {
                    Ok(Some(f)) => {
                        any = true;
                        let rate = f.rate.max(1);
                        let raw = (f.pts as i128 * 1_000_000_000 / rate as i128) as i64;
                        first_raw.get_or_insert(raw);
                        let ns = raw + shift;
                        let c = *clock.get_or_insert(Clock { origin: Instant::now(), from_ns: ns, speed: job.speed });
                        let ns = resync(&c, ns, &mut shift);
                        let stereo = reader::remix(&f.samples, f.channels.max(1), 2);
                        last_end = last_end.max(ns + (stereo.len() as i64 / 2) * 1_000_000_000 / rate as i64);
                        let out = out.get_or_insert_with(|| {
                            AudioOut::new(job.id, job.sound_to.clone(), job.rate, c, stop.clone(), STREAM_GAP_NS)
                        });
                        if !out.feed(ns, rate, &stereo) {
                            break 'read;
                        }
                    }
                    Ok(None) => {}
                    Err(e) => tracing::debug!("media: decoded sound lost: {e}"),
                }
            }
            if !any {
                break;
            }
        }
        if packet.is_none() {
            // the end: round again when looping a file of known length
            if job.looping && length > 0 && s.demux.seek(first_track(&s), 0, SeekMode::SyncBefore).is_ok() {
                if let Some(v) = s.video.as_mut() {
                    let _ = v.1.reset();
                }
                if let Some(a) = s.audio.as_mut() {
                    let _ = a.1.reset();
                }
                // the next round's first time lands where this one ended
                shift = last_end - first_raw.unwrap_or(0);
                flushed = false;
                continue;
            }
            break;
        }
    }
    if stop.load(Ordering::Relaxed) {
        return;
    }
    if let Some(o) = out.as_mut()
        && !o.finish()
    {
        return;
    }
    (job.ended)();
}

fn first_track(s: &Stream) -> usize {
    s.video.as_ref().map(|v| v.0.index).or(s.audio.as_ref().map(|a| a.0.index)).unwrap_or(0)
}

/// A stream's time far from where its clock is (a live stream's jump, a new timeline): the shift
/// moves so it plays now.
fn resync(c: &Clock, ns: i64, shift: &mut i64) -> i64 {
    let now = c.from_ns + (c.origin.elapsed().as_nanos() as f64 * c.speed) as i64;
    if (ns - now).abs() > 3_000_000_000 {
        *shift += now - ns;
        return now;
    }
    ns
}

/// A picture published for the compositor (its size said when it changes).
fn publish(id: Id, b: crate::buffers::Buffer, known: &mut (u32, u32), size: &(dyn Fn((u32, u32)) + Send + Sync)) {
    let s = b_size(&b);
    if s != *known {
        *known = s;
        size(s);
    }
    crate::frames::publish(id, b);
}

// ------------------------------------------------------------------------- a stinger's frames

/// A file's pictures in order, as fast as they're asked for, ready for the renderer (a
/// stinger's): a hardware decoder's picture as it is (macOS), a software decoder's converted on
/// the GPU; the decoder's precision and alpha kept (straight, as the renderer takes a stinger),
/// turned upright. Nothing is kept behind the frame handed out.
pub struct FileFrames {
    video: reader::Video,
    track: Track,
    duration_ms: u32,
    started: bool,
}

impl FileFrames {
    pub fn open(path: &str) -> Result<FileFrames, Error> {
        let media = reader::open(Path::new(path))?;
        let track = media.video_track().cloned().ok_or_else(|| Error::Invalid("no pictures".into()))?;
        let options = VideoOptions { gpu: true, keep_depth: true };
        let mut video = media.video_streaming(options)?;
        // decoding from the start now: a codec this computer can't decode is said here
        video.prepare_ns(0)?;
        let duration_ms =
            (length_ns(Some(&track), media.info().duration_ns) / 1_000_000).clamp(0, u32::MAX as i64) as u32;
        Ok(FileFrames { video, track, duration_ms, started: false })
    }

    /// The video's length.
    pub fn duration_ms(&self) -> u32 {
        self.duration_ms
    }

    /// The next frame and its time (ms from the file's start); `None` at the end.
    pub fn next_shot(&mut self) -> Result<Option<(u32, lightair_render::scene::Shot)>, Error> {
        loop {
            let f = if self.started {
                self.video.next_frame()?
            } else {
                self.started = true;
                self.video.frame_at_ns(0)?
            };
            let Some(f) = f else { return Ok(None) };
            let ns = self.track.timebase.to_ns(f.pts);
            let at = (ns / 1_000_000).clamp(0, u32::MAX as i64) as u32;
            match shot_of(&f, &self.track) {
                Some(shot) => return Ok(Some((at, shot))),
                None => tracing::debug!("media: a stinger's picture couldn't be drawn"),
            }
        }
    }
}

/// A decoded frame as the renderer draws it (straight alpha), at its own size, upright.
fn shot_of(frame: &VideoFrame, track: &Track) -> Option<lightair_render::scene::Shot> {
    use lightair_media::Colour;
    use lightair_media::decode::Pixels;
    use lightair_render::convert::{self, Siting, Spec};
    use lightair_render::media::Picture;
    let v = track.video.as_ref();
    let colour = if frame.image.colour == Colour::UNSPECIFIED {
        v.map_or(Colour::UNSPECIFIED, |v| v.colour)
    } else {
        frame.image.colour
    };
    let spec = Spec {
        colour: colour.or_default_for(frame.image.width, frame.image.height),
        siting: Siting::Left,
        turns: v.map_or(0, |v| (v.rotation.degrees() / 90) as u8),
        flip: v.is_some_and(|v| v.flip),
        out: None,
        peak_nits: 1000.0,
    };
    let size = spec.shown((frame.image.width, frame.image.height));
    let picture = match &frame.image.pixels {
        #[cfg(target_os = "macos")]
        Pixels::PixelBuffer(b) => {
            // SAFETY: one reference given over to the renderer's buffer
            let pb = unsafe { lightair_render::texture::PixelBuffer::from_raw(b.clone().into_raw()) }?;
            Picture::Buffer(pb.with_spec(spec))
        }
        #[cfg(windows)]
        Pixels::D3d11(t) => {
            // read where the decoder wrote it, converted on the renderer's device; the decoder
            // reuses its texture once the frame goes, so the GPU finishes first
            let gpu = lightair_render::shared_gpu().ok()?;
            let planes = lightair_render::texture_win::planes(&gpu.device, t)?;
            let texture =
                convert::convert(&gpu.device, &gpu.queue, &planes, &spec, wgpu::TextureFormat::Rgba16Float, None)?;
            let _ = gpu.device.poll(wgpu::PollType::wait_indefinitely());
            Picture::Texture(texture)
        }
        Pixels::Cpu(image) => {
            let gpu = lightair_render::shared_gpu().ok()?;
            let planes = convert::upload(&gpu.device, &gpu.queue, image)?;
            let texture =
                convert::convert(&gpu.device, &gpu.queue, &planes, &spec, wgpu::TextureFormat::Rgba16Float, None)?;
            Picture::Texture(texture)
        }
        #[allow(unreachable_patterns)]
        _ => return None,
    };
    Some(lightair_render::scene::Shot { picture, size, premultiplied: false })
}
