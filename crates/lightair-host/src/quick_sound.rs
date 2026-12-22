//! A quick recording's sound: a microphone and what the computer plays, each captured for it alone
//! and written to a file of its own. It never touches the mixer or its files.
//!
//! What a device delivers is brought to the host clock, the pictures' own, as it comes: each block
//! says when it was captured, and a resampler follows the difference between the device's clock and
//! the host's (`lightair_audio::clock`), so an hour in it's still in step. A device that goes away
//! leaves silence where it was gone, and is taken up again when it's back. From that one unbroken
//! run of sound the file gets the parts the recording's clock ([`FileClock`]) says are recorded.
//!
//! The file is a WAV whose header is brought up to date once a second: one cut off opens, with all
//! but its last second.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, StreamTrait};
use lightair_audio::clock::{DriftControl, Resampler};
use lightair_capture::sound::{SoundCapture, Target};
use lightair_capture::{Sound, SoundSink};
use parking_lot::Mutex;

use crate::clock::now_ns;
use crate::quick_clock::FileClock;
use crate::quick_picture::{Problem, Progress, thread};

/// The files' rate.
pub const RATE: u32 = 48_000;
/// How long a block may take to arrive before silence stands in for it.
const LAG_NS: i64 = 250_000_000;
/// Further off than this a block is put where it belongs at once, not followed (frames: 20 ms).
const JUMP: f64 = 960.0;
/// How often the difference between the clocks is looked at (frames).
const STEP: usize = 480;
/// Input frames resampled at a time.
const PIECE: usize = 4_096;
/// How long a device that failed or went away is left before it's tried again.
const RETRY: Duration = Duration::from_secs(2);
/// The most a WAV file's sizes can say, less some room (bytes).
const MOST_BYTES: u64 = 4_200_000_000;

/// Where a recording's sound comes from.
pub enum SoundFrom {
    /// A microphone or audio interface, by the id settings store ("": the system's default).
    /// `channel`: that input of it alone, counted from 0 (`None`: its first two, or the one it has).
    Device { id: String, channel: Option<u16> },
    /// Everything the computer plays but Lightair.
    System,
    /// Sound someone else makes ([`feed`]).
    Fed(Fed),
}

impl SoundFrom {
    /// The file's channels when nothing has been heard yet.
    fn channels(&self) -> usize {
        match self {
            SoundFrom::Device { .. } => 1,
            SoundFrom::System | SoundFrom::Fed(_) => 2,
        }
    }
}

/// A block of sound in the ring.
#[derive(Debug, Clone, Copy)]
struct Block {
    frames: usize,
    channels: usize,
    rate: u32,
    ns: i64,
}

/// Where sound is handed over, on any thread, a real-time one too (it never waits or allocates).
pub struct SoundFeed {
    samples: rtrb::Producer<f32>,
    blocks: rtrb::Producer<Block>,
    only: Option<u16>,
}

/// The other end of a [`SoundFeed`].
pub struct Fed {
    samples: rtrb::Consumer<f32>,
    blocks: rtrb::Consumer<Block>,
}

/// A way in for sound made elsewhere.
pub fn feed() -> (SoundFeed, Fed) {
    let (samples, samples_out) = rtrb::RingBuffer::new(RATE as usize * 8);
    let (blocks, blocks_out) = rtrb::RingBuffer::new(4_096);
    (SoundFeed { samples, blocks, only: None }, Fed { samples: samples_out, blocks: blocks_out })
}

impl SoundFeed {
    /// Interleaved sound whose first frame was captured at `ns` (the host clock). At most two of
    /// its channels are kept. A block there's no room for is left out (silence stands for it).
    pub fn push(&mut self, samples: &[f32], channels: u32, rate: u32, ns: i64) {
        let all = channels.max(1) as usize;
        let (first, n) = match self.only {
            Some(c) => ((c as usize).min(all - 1), 1),
            None => (0, all.min(2)),
        };
        let frames = samples.len() / all;
        if frames == 0 || self.blocks.is_full() {
            return;
        }
        let Ok(chunk) = self.samples.write_chunk_uninit(frames * n) else { return };
        chunk.fill_from_iter(samples.chunks_exact(all).flat_map(|f| f[first..first + n].iter().copied()));
        let _ = self.blocks.push(Block { frames, channels: n, rate, ns });
    }
}

/// The computer's sound into a feed.
struct Tapped {
    feed: SoundFeed,
    gone: Arc<AtomicBool>,
}

impl SoundSink for Tapped {
    fn sound(&mut self, s: &Sound<'_>) {
        self.feed.push(s.samples, s.channels, s.rate, s.host_ns);
    }

    fn stopped(&mut self, reason: &str) {
        tracing::warn!(reason, "quick recording: the computer's sound stopped");
        self.gone.store(true, Ordering::Release);
    }
}

// ---------------------------------------------------------------- devices

#[expect(dead_code, reason = "held: a device is captured until it's dropped")]
enum Open {
    Mic(cpal::Stream),
    System(SoundCapture),
}

/// What's captured now, and its sound.
struct Device {
    from: SoundFrom,
    open: Option<Open>,
    fed: Option<Fed>,
    gone: Arc<AtomicBool>,
    tried: Option<Instant>,
}

impl Device {
    fn new(from: SoundFrom) -> Device {
        let (from, fed) = match from {
            // (its other end is what's read; nothing is opened)
            SoundFrom::Fed(fed) => (SoundFrom::Fed(feed().1), Some(fed)),
            from => (from, None),
        };
        Device { from, open: None, fed, gone: Arc::default(), tried: None }
    }

    /// Opens the device when it isn't, or lets go of one that went away. `heard`: when it last
    /// delivered. Why it isn't open, when that was just found out.
    fn keep(&mut self, heard: Option<Instant>) -> Option<Result<(), String>> {
        if matches!(self.from, SoundFrom::Fed(_)) {
            return None;
        }
        // (a microphone always delivers; the computer's sound says when it stopped)
        let silent = matches!(self.from, SoundFrom::Device { .. })
            && heard.or(self.tried).is_some_and(|t| t.elapsed() > RETRY)
            && self.tried.is_some_and(|t| t.elapsed() > RETRY);
        if self.open.is_some() && !silent && !self.gone.load(Ordering::Acquire) {
            return None;
        }
        let lost = self.open.take().is_some();
        if self.tried.is_some_and(|t| t.elapsed() < RETRY) {
            return lost.then(|| Err("it stopped".into()));
        }
        self.tried = Some(Instant::now());
        self.gone = Arc::default();
        let (mut into, fed) = feed();
        let opened = match &self.from {
            SoundFrom::Device { id, channel } => {
                into.only = *channel;
                open_mic(id, into, self.gone.clone()).map(Open::Mic)
            }
            _ => SoundCapture::start(
                &Target::System { include_own: false },
                Tapped { feed: into, gone: self.gone.clone() },
            )
            .map(Open::System)
            .map_err(|e| e.to_string()),
        };
        Some(opened.map(|o| {
            self.open = Some(o);
            self.fed = Some(fed);
        }))
    }
}

/// Opens an audio input as it runs itself, into `feed`.
fn open_mic(id: &str, mut feed: SoundFeed, gone: Arc<AtomicBool>) -> Result<cpal::Stream, String> {
    let device = crate::devices::find_input(id).ok_or("it isn't connected")?;
    let config = device.default_input_config().map_err(|e| e.to_string())?.config();
    let (channels, rate) = (config.channels as u32, config.sample_rate);
    let stream = device
        .build_input_stream(
            config,
            move |data: &[f32], info| {
                // (how long ago its first frame was captured, by the device's own word)
                let t = info.timestamp();
                let ago = t.callback.saturating_duration_since(t.capture);
                feed.push(data, channels, rate, now_ns() as i64 - ago.as_nanos() as i64);
            },
            move |e| {
                tracing::warn!(%e, "quick recording: the microphone");
                gone.store(true, Ordering::Release);
            },
            None,
        )
        .map_err(|e| e.to_string())?;
    stream.play().map_err(|e| e.to_string())?;
    Ok(stream)
}

// ---------------------------------------------------------------- on the host clock

/// One unbroken run of sound at [`RATE`] on the host clock, from what a device delivers: frame `k`
/// is what was captured at `base` + `k` ÷ [`RATE`].
struct Follower {
    base: i64,
    channels: usize,
    rate: u32,
    resampler: Resampler,
    control: DriftControl,
    ratio: f64,
    /// Frames since the control last looked.
    since: usize,
    /// The next frame to make.
    next: i64,
    /// What's made and not taken yet: from this frame on, interleaved.
    from: i64,
    made: Vec<f32>,
    mapped: Vec<f32>,
    scratch: Vec<f32>,
    started: bool,
}

impl Follower {
    fn new(base: i64, channels: usize) -> Follower {
        Follower {
            base,
            channels,
            rate: RATE,
            resampler: Resampler::new(channels, 1.0, PIECE),
            control: DriftControl::new(0.0, RATE as f64, STEP),
            ratio: 1.0,
            since: 0,
            next: 0,
            from: 0,
            made: Vec::new(),
            mapped: Vec::new(),
            scratch: Vec::new(),
            started: false,
        }
    }

    /// The frame captured at `ns`.
    fn frame_at(&self, ns: i64) -> f64 {
        (ns - self.base) as f64 * RATE as f64 / 1e9
    }

    /// Makes everything it can from what's been pushed.
    fn make(&mut self) {
        let n = self.resampler.available(self.ratio);
        self.scratch.resize((n * self.channels).max(self.scratch.len()), 0.0);
        let made = self.resampler.produce_interleaved(self.ratio, &mut self.scratch, n);
        self.made.extend_from_slice(&self.scratch[..made * self.channels]);
        self.next += made as i64;
    }

    /// Silence up to frame `to`, after what the resampler still holds.
    fn silence(&mut self, to: i64) {
        if to <= self.next {
            return;
        }
        if self.started {
            self.resampler.push_silence(self.resampler.delay() + 1);
            self.make();
            if self.next > to {
                let over = (self.next - to) as usize;
                self.made.truncate(self.made.len().saturating_sub(over * self.channels));
                self.next = to;
            }
        }
        self.made.resize(self.made.len() + (to - self.next) as usize * self.channels, 0.0);
        self.next = to;
        self.resampler.reset();
        self.control.restart();
        self.started = false;
    }

    /// A block as it was delivered.
    fn block(&mut self, samples: &[f32], b: Block) {
        // one channel to two, or two to one
        self.mapped.clear();
        match (b.channels, self.channels) {
            (a, c) if a == c => self.mapped.extend_from_slice(samples),
            (1, _) => self.mapped.extend(samples.iter().flat_map(|s| [*s, *s])),
            _ => self.mapped.extend(samples.chunks_exact(b.channels).map(|f| f.iter().sum::<f32>() / f.len() as f32)),
        }
        let nominal = b.rate as f64 / RATE as f64;
        if b.rate != self.rate {
            let to = self.next + (self.resampler.buffered() / self.ratio) as i64;
            self.silence(to);
            self.rate = b.rate;
            self.resampler = Resampler::new(self.channels, nominal, PIECE);
            self.ratio = nominal;
        }
        let belongs = self.frame_at(b.ns);
        let lands = |s: &Self| s.next as f64 + s.resampler.buffered() / s.ratio;
        let mut skip = 0;
        if !self.started || (lands(self) - belongs).abs() > JUMP {
            if belongs > lands(self) {
                self.silence(belongs.round() as i64);
            } else {
                // (it's been stood in for already)
                skip = ((lands(self) - belongs) * nominal).round() as usize;
                self.control.restart();
            }
            if skip >= b.frames {
                return;
            }
            self.started = true;
        }
        let ahead = if skip > 0 { 0.0 } else { lands(self) - belongs };
        self.since += (b.frames as f64 / nominal) as usize;
        while self.since >= STEP {
            self.since -= STEP;
            // ahead of the host clock: more of the device's frames to one of ours
            self.ratio = nominal * (1.0 + self.control.update(ahead));
        }
        let mapped = std::mem::take(&mut self.mapped);
        for piece in mapped[skip * self.channels..].chunks(PIECE * self.channels) {
            self.resampler.push_interleaved(piece, &[]);
            self.make();
        }
        self.mapped = mapped;
    }

    /// What's been made since the last time: its first frame, and the sound.
    fn take(&mut self, into: &mut Vec<f32>) -> i64 {
        into.clear();
        std::mem::swap(into, &mut self.made);
        std::mem::replace(&mut self.from, self.next)
    }
}

// ---------------------------------------------------------------- files

/// A file being recorded.
struct Job {
    clock: Arc<FileClock>,
    writer: Option<hound::WavWriter<std::io::BufWriter<std::fs::File>>>,
    progress: Arc<Progress>,
    channels: usize,
    flushed: Instant,
}

impl Job {
    /// Writes what of `sound` (from frame `from`, the follower's) is recorded.
    fn write(&mut self, f: &Follower, from: i64, sound: &[f32]) {
        let n = (sound.len() / self.channels) as i64;
        let ns_of = |k: i64| f.base + (k as f64 * 1e9 / RATE as f64).round() as i64;
        for (a, b) in self.clock.recorded(ns_of(from), ns_of(from + n)) {
            let at = |ns: i64| (f.frame_at(ns).round() as i64 - from).clamp(0, n) as usize * self.channels;
            self.put(&sound[at(a)..at(b)]);
        }
        if self.flushed.elapsed() >= Duration::from_secs(1) {
            self.flushed = Instant::now();
            if let Some(Err(e)) = self.writer.as_mut().map(|w| w.flush()) {
                self.fail(e);
            }
        }
    }

    fn put(&mut self, samples: &[f32]) {
        let bytes = samples.len() as u64 * 3;
        if self.progress.bytes.load(Ordering::Relaxed) + bytes > MOST_BYTES {
            return;
        }
        let Some(w) = &mut self.writer else { return };
        for s in samples {
            if let Err(e) = w.write_sample((s.clamp(-1.0, 1.0) * 8_388_607.0) as i32) {
                return self.fail(e);
            }
        }
        self.progress.frames.fetch_add((samples.len() / self.channels) as u64, Ordering::Relaxed);
        self.progress.bytes.fetch_add(bytes, Ordering::Relaxed);
    }

    fn fail(&mut self, e: hound::Error) {
        self.progress.fail(match &e {
            hound::Error::IoError(io) => Problem::of(io),
            e => Problem::Other(e.to_string()),
        });
        // (what's written so far opens: its header was brought up to date with it)
        self.writer = None;
    }

    fn finish(mut self) {
        if let Some(w) = self.writer.take()
            && let Err(e) = w.finalize()
        {
            self.progress.fail(match &e {
                hound::Error::IoError(io) => Problem::of(io),
                e => Problem::Other(e.to_string()),
            });
        }
    }
}

struct Shared {
    job: Mutex<Option<Job>>,
    quit: AtomicBool,
    /// What's wrong with the device now, in plain words.
    wrong: Mutex<Option<String>>,
    /// The channels heard (0: nothing yet).
    channels: std::sync::atomic::AtomicUsize,
}

/// A device captured for a recording, from when it's made ready until it's let go: over restarts
/// too.
pub struct SoundSource {
    shared: Arc<Shared>,
    /// Its file's channels.
    channels: usize,
    thread: Option<JoinHandle<()>>,
}

/// A sound file, ready to begin once its clock does.
pub struct SoundFile {
    pub path: PathBuf,
    pub progress: Arc<Progress>,
    shared: Arc<Shared>,
}

impl SoundSource {
    /// Opens `from`. A device that can't be opened is tried again while this lives; its file has
    /// silence until then ([`SoundSource::wrong`] says so). Blocks up to a second or so, for the
    /// device's first sound.
    pub fn open(from: SoundFrom) -> Result<SoundSource, String> {
        let assumed = from.channels();
        let shared = Arc::new(Shared {
            job: Mutex::new(None),
            quit: AtomicBool::new(false),
            wrong: Mutex::new(None),
            channels: Default::default(),
        });
        let (told, tell) = std::sync::mpsc::channel::<usize>();
        let s = shared.clone();
        // (the device is opened on the thread that holds it)
        let thread = thread("lightair-quick-sound", move || run(Device::new(from), &s, &tell))?;
        let until = Instant::now() + Duration::from_millis(1500);
        while shared.channels.load(Ordering::Acquire) == 0 && shared.wrong.lock().is_none() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
        let channels = match shared.channels.load(Ordering::Acquire) {
            0 => assumed,
            n => n,
        };
        let _ = told.send(channels);
        Ok(SoundSource { shared, channels, thread: Some(thread) })
    }

    /// What's wrong with the device now: silence is recorded meanwhile.
    pub fn wrong(&self) -> Option<String> {
        self.shared.wrong.lock().clone()
    }

    /// Makes a file at `path`; nothing is recorded until `clock` starts.
    pub fn ready(&self, path: &Path, clock: &Arc<FileClock>) -> Result<SoundFile, String> {
        let spec = hound::WavSpec {
            channels: self.channels as u16,
            sample_rate: RATE,
            bits_per_sample: 24,
            sample_format: hound::SampleFormat::Int,
        };
        let writer = hound::WavWriter::create(path, spec).map_err(|e| format!("Couldn't make a sound file ({e})."))?;
        let progress = Arc::new(Progress::default());
        *self.shared.job.lock() = Some(Job {
            clock: clock.clone(),
            writer: Some(writer),
            progress: progress.clone(),
            channels: self.channels,
            flushed: Instant::now(),
        });
        Ok(SoundFile { path: path.to_path_buf(), progress, shared: self.shared.clone() })
    }
}

impl Drop for SoundSource {
    fn drop(&mut self) {
        self.shared.quit.store(true, Ordering::Release);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl SoundFile {
    /// Waits until the file is whole (its clock has ended).
    pub fn finish(&mut self) {
        let until = Instant::now() + Duration::from_secs(5);
        while self.shared.job.lock().is_some() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}

/// The device's thread: opens it, brings its sound to the host clock and writes what's recorded.
fn run(mut device: Device, shared: &Shared, channels: &std::sync::mpsc::Receiver<usize>) {
    let mut follower: Option<Follower> = None;
    let mut heard: Option<Instant> = None;
    let mut block = Vec::new();
    let mut made = Vec::new();
    while !shared.quit.load(Ordering::Acquire) {
        match device.keep(heard) {
            Some(Ok(())) => *shared.wrong.lock() = None,
            Some(Err(e)) => *shared.wrong.lock() = Some(e),
            None => {}
        }
        if follower.is_none()
            && let Ok(n) = channels.try_recv()
        {
            let now = now_ns() as i64;
            follower = Some(Follower::new(now - LAG_NS, n));
        }
        while let Some(fed) = &mut device.fed
            && let Ok(b) = fed.blocks.pop()
        {
            block.clear();
            if let Ok(chunk) = fed.samples.read_chunk(b.frames * b.channels) {
                let (x, y) = chunk.as_slices();
                block.extend_from_slice(x);
                block.extend_from_slice(y);
                chunk.commit_all();
            }
            heard = Some(Instant::now());
            shared.channels.store(b.channels, Ordering::Release);
            if let Some(f) = &mut follower {
                f.block(&block, b);
            }
        }
        if let Some(f) = &mut follower {
            // nothing came for a while: silence stands in
            f.silence(f.frame_at(now_ns() as i64 - LAG_NS) as i64);
            let from = f.take(&mut made);
            let mut job = shared.job.lock();
            if let Some(j) = job.as_mut() {
                j.write(f, from, &made);
                if j.clock.ended().is_some_and(|e| f.frame_at(e) <= f.next as f64)
                    && let Some(j) = job.take()
                {
                    j.finish();
                }
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}
