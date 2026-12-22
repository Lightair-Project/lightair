//! Runs the audio engine in real time (docs/plans/audio-engine.md, step 4).
//!
//! - **In**: each track's input is a document source. Audio interfaces are opened by the engine
//!   itself (`devices.rs`); a source that makes its own sound (desktop and app audio, media,
//!   web pages, NDI, links, the phone camera…) registers by its document id with
//!   [`feeds_itself`] or [`feed_slot`], and the engine hands it an [`InputFeed`] to push into
//!   while a track takes it.
//! - **Engine**: a real-time thread takes a block from each input's ring, runs the
//!   `lightair-audio` graph, and
//! - **Clock**: runs on the monitoring device's clock: a block is mixed whenever the device has
//!   taken enough of the last ones (a precise timer when there's no device, or it stops). Every
//!   input on another clock is resampled by a ratio that holds its buffer steady
//!   (`lightair_audio::clock::DriftInput`), so nothing is dropped or padded; mixes played on other
//!   devices likewise (`DriftOutput`). What recordings and streams take is brought to the system
//!   clock the picture is timed by (`FrameClock`, a resampler per tap).
//! - **Out**: hands Program, the mixes and the cue to whoever takes them ([`tap_mix`]: Lightair's
//!   encoders, the loudness meter, NDI out), plays the cue or Program on the monitoring device
//!   and mixes on devices of their own.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use la::clock::{Delay, DriftInput, DriftOutput, FrameClock, Pulled, PushStamp, Resampler};
use lightair_audio as la;
use lightair_model::Id;
use parking_lot::Mutex;

/// Frames per engine block by default (5.3 ms at 48 kHz); 128 for low latency, 512 for a
/// lighter load ([`AudioHost::start`]).
pub const BLOCK: usize = 256;
/// The block sizes offered.
pub const BLOCKS: [usize; 3] = [128, 256, 512];
/// The mixes the engine makes for the outputs: Program, then up to five mixes. [`tap_mix`]
/// takes them by index (0: Program), and the cue as index `OUT_MIXES`.
pub const OUT_MIXES: usize = 6;
/// Ring size per input (frames).
const RING_FRAMES: usize = 48_000;
/// The engine's output is stamped this far behind real time (frames): about what its inputs
/// buffer.
const PRIME: usize = 2_048;

/// Inputs on the audio thread, and how many had audio in the last block (diagnostics).
pub static RT_INPUTS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
pub static RT_INPUTS_PLAYING: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
/// Blocks the audio thread has processed (diagnostics).
pub static RT_BLOCKS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The latency (frames) the mixer's effects add to what recordings and streams take: the slowest
/// path through them (voice isolation's 93 ms, a plugin's look-ahead), which every mix, multitrack
/// file and the program are lined up to. The mixes' time stamps already account for it.
pub static PROGRAM_LATENCY: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// [`PROGRAM_LATENCY`] in nanoseconds: how much later the sound leaves the mixer than without
/// effects (what a picture shown live beside it would wait to line up).
pub fn program_latency_ns() -> u64 {
    (PROGRAM_LATENCY.load(Ordering::Relaxed) as f64 * 1e9 / engine_rate() as f64) as u64
}

/// The longest an output is held to line it up with slower paths (frames: half a second).
const ALIGN_MOST: usize = 24_000;

/// `src` (silence when `None`) into `l`/`r`, delayed by `delay` to line it up.
fn aligned<'a>(
    src: Option<(&[f32], &[f32])>,
    delay: usize,
    align: &mut Delay,
    block: usize,
    l: &'a mut [f32],
    r: &'a mut [f32],
) -> (&'a [f32], &'a [f32]) {
    match src {
        Some((a, b)) => {
            l[..block].copy_from_slice(&a[..block]);
            r[..block].copy_from_slice(&b[..block]);
        }
        None => {
            l[..block].fill(0.0);
            r[..block].fill(0.0);
        }
    }
    align.process(&mut l[..block], &mut r[..block], delay);
    (&l[..block], &r[..block])
}

/// Tracks' push to talk / push to mute keys, held or not, by track (kept across graphs).
static TALK_KEYS: Mutex<Vec<(Id, la::Hold)>> = Mutex::new(Vec::new());

/// The key state the mixer reads for track `track`'s push to talk or push to mute.
pub fn talk_key(track: Id) -> la::Hold {
    let mut all = TALK_KEYS.lock();
    if let Some((_, h)) = all.iter().find(|(t, _)| *t == track) {
        return h.clone();
    }
    let h = la::Hold::default();
    all.push((track, h.clone()));
    h
}

/// Track `track`'s push to talk or push to mute key held down or let go (any thread): its sound
/// opens or closes at the next block, on a 10 ms ramp.
pub fn hold_talk_key(track: Id, held: bool) {
    talk_key(track).set(held);
}

/// Whether track `track`'s push to talk or push to mute key is held.
pub fn talk_key_held(track: Id) -> bool {
    TALK_KEYS.lock().iter().any(|(t, h)| *t == track && h.held())
}

/// Times an input ran short (a gap in its audio), for diagnostics and tests.
pub static SHORTFALLS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// How busy the audio thread is: its time spent mixing per block's worth of time (per mille,
/// smoothed), for diagnostics.
pub static RT_LOAD_PERMILLE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
/// How far the monitoring device's clock runs from the system's (parts per million × 100), once
/// the mixer follows it; 0 on the timer.
pub static MASTER_DRIFT: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);

// ---------------------------------------------------------------- sources that feed the engine

/// Ring size of an [`InputFeed`] (stereo frames): a second.
const FEED_FRAMES: usize = 48_000;
/// Buffered at least for a fed input (frames): what the mix's stamps assume ([`PRIME`]), so a
/// fed source's sound lines up with its picture, and room for a feeder that isn't a real-time
/// thread (a decoder, a page) to push 20–40 ms late on a busy computer without a gap. (At
/// 1,024 frames a media source on a loaded Mac ran short every minute or so.)
const FEED_PRIME: usize = PRIME;
/// Frames a push takes without allocating (larger blocks grow the buffers once).
const FEED_WARM: usize = 8_192;

/// Where a source that captures its own sound pushes it: into one of the engine's inputs,
/// brought to stereo and to the engine's rate on the way. Made by the engine
/// ([`SoundFeeder::attach`]); dropping it ends nothing (the engine removes the input itself).
pub struct InputFeed {
    ring: rtrb::Producer<f32>,
    /// Stamped at every push: the engine measures the ring's level as if it filled steadily.
    stamp: Arc<PushStamp>,
    /// The engine's rate.
    rate: u32,
    /// Converts another rate to the engine's (windowed sinc), made for the rate it was set
    /// for, and its output.
    convert: Option<(u32, Resampler, Vec<f32>)>,
    stereo: Vec<f32>,
}

impl InputFeed {
    fn new(ring: rtrb::Producer<f32>, stamp: Arc<PushStamp>, rate: u32) -> Self {
        Self { ring, stamp, rate, convert: None, stereo: Vec::with_capacity(FEED_WARM * 2) }
    }

    /// The engine's rate.
    pub fn rate(&self) -> u32 {
        self.rate
    }

    /// One block of sound: `samples` interleaved, `channels` to a frame (mono is heard on both
    /// sides; past two, the first two are taken), at `rate` frames a second (resampled when it
    /// isn't the engine's). Real-time safe: no locks, no waiting, and no allocation for blocks
    /// up to 8192 frames (and none after the first block at a new rate); what doesn't fit (the
    /// engine stopped reading) is dropped.
    pub fn push(&mut self, samples: &[f32], channels: u32, rate: u32) {
        if self.stereo_from(samples, channels, rate) {
            self.send(rate, None);
        }
    }

    /// [`Self::push`] for sound that says when it was captured: its first frame at `host_ns`
    /// (Lightair's clock, the pictures' too). The mixer holds such sound a fixed time after its
    /// capture ([`PRIME`], what the mix's time stamps assume), so it lines up with the pictures
    /// captured with it.
    pub fn push_at(&mut self, samples: &[f32], channels: u32, rate: u32, host_ns: i64) {
        if self.stereo_from(samples, channels, rate) {
            let frames = self.stereo.len() / 2;
            let end = host_ns.max(0) as f64 + frames as f64 * 1e9 / rate as f64;
            self.send(rate, Some(end));
        }
    }

    /// `samples` (interleaved, `channels` to a frame) as stereo into `self.stereo`; false when
    /// there's nothing.
    fn stereo_from(&mut self, samples: &[f32], channels: u32, rate: u32) -> bool {
        let ch = channels.max(1) as usize;
        let frames = samples.len() / ch;
        if frames == 0 || rate == 0 {
            return false;
        }
        self.stereo.clear();
        for frame in samples.chunks_exact(ch) {
            let l = frame[0];
            let r = if ch > 1 { frame[1] } else { l };
            self.stereo.push(l);
            self.stereo.push(r);
        }
        true
    }

    /// [`Self::push`] for planar sound: one slice a channel, all the same length (a decoder's or
    /// a web page's planes).
    pub fn push_planar(&mut self, planes: &[&[f32]], rate: u32) {
        let Some(l) = planes.first() else { return };
        let r = planes.get(1).unwrap_or(l);
        if l.is_empty() || r.is_empty() || rate == 0 {
            return;
        }
        self.stereo.clear();
        for (&a, &b) in l.iter().zip(r.iter()) {
            self.stereo.push(a);
            self.stereo.push(b);
        }
        self.send(rate, None);
    }

    /// The stereo block in `self.stereo`, at `rate`, into the engine's ring; `captured_end`: when
    /// the frame after it was captured (ns), if known.
    fn send(&mut self, rate: u32, captured_end: Option<f64>) {
        if rate == self.rate {
            self.convert = None;
            write_ring(&mut self.ring, &self.stereo);
        } else {
            let ratio = rate as f64 / self.rate as f64;
            if self.convert.as_ref().is_none_or(|(from, _, _)| *from != rate) {
                // a new rate: a filter made for it (allocates, once)
                let out = vec![0f32; ((FEED_WARM as f64 / ratio).ceil() as usize + 16) * 2];
                self.convert = Some((rate, Resampler::new(2, ratio, FEED_WARM), out));
            }
            if let Some((_, r, out)) = &mut self.convert {
                for piece in self.stereo.chunks(FEED_WARM * 2) {
                    r.push_interleaved(piece, &[]);
                    let n = r.available(ratio).min(out.len() / 2);
                    let made = r.produce_interleaved(ratio, out, n);
                    write_ring(&mut self.ring, &out[..made * 2]);
                }
            }
        }
        let now = crate::clock::now_ns();
        match captured_end {
            Some(end) => {
                // what the converter still holds hasn't reached the ring yet
                let held = self.convert.as_ref().map_or(0.0, |(_, r, _)| r.buffered() + r.delay() as f64);
                let end = end - held * 1e9 / rate as f64;
                self.stamp.stamp_at(now, end.max(1.0) as u64)
            }
            None => self.stamp.stamp(now),
        }
    }
}

/// `samples` into `ring` whole, or not at all when it hasn't the room (never waits).
fn write_ring(ring: &mut rtrb::Producer<f32>, samples: &[f32]) {
    if samples.is_empty() || ring.slots() < samples.len() {
        return;
    }
    if let Ok(mut chunk) = ring.write_chunk_uninit(samples.len()) {
        let (a, b) = chunk.as_mut_slices();
        for (dst, src) in a.iter_mut().chain(b.iter_mut()).zip(samples) {
            dst.write(*src);
        }
        unsafe { chunk.commit_all() };
    }
}

/// A source that makes its own sound and pushes it into the [`InputFeed`] it's given while a
/// track takes it.
pub trait SoundFeeder: Send + Sync {
    /// A track takes this source's sound: push it into `feed` from now on (`Some`), or nothing
    /// takes it any more (`None`; the last feed is dropped, and anything only it needed, such as
    /// a capture, can stop). Called on the engine thread: hand over and return, never wait on a
    /// capture starting.
    fn attach(&self, feed: Option<InputFeed>);
}

type Feeders = Vec<(Id, Arc<dyn SoundFeeder>)>;

/// Sources that feed the engine themselves, by document id.
static FEEDERS: Mutex<Feeders> = Mutex::new(Vec::new());

/// Registers document source `source` as feeding the engine itself (see [`SoundFeeder`]): from
/// now on a track on it takes its sound from `feeder`. Call when its runtime is made, before any
/// track can take it, and [`feeds_itself_no_more`] when it goes.
pub fn feeds_itself(source: Id, feeder: Arc<dyn SoundFeeder>) {
    let mut all = FEEDERS.lock();
    all.retain(|(s, _)| *s != source);
    all.push((source, feeder));
}

/// Ends [`feeds_itself`] (or [`feed_slot`]) for `source`. Nothing for a source that never
/// registered.
pub fn feeds_itself_no_more(source: Id) {
    FEEDERS.lock().retain(|(s, _)| *s != source);
    SLOTS.lock().retain(|(s, _)| *s != source);
}

/// Whether `source` feeds the engine itself.
pub fn feeds(source: Id) -> bool {
    FEEDERS.lock().iter().any(|(s, _)| *s == source)
}

/// The feed a track hands a source registered with [`feed_slot`], held for whatever makes the
/// source's sound (a decoder, a page, a receiver) to push into.
#[derive(Default)]
pub struct FeedSlot(Mutex<Option<InputFeed>>);

impl FeedSlot {
    /// Whether a track takes the sound now.
    pub fn attached(&self) -> bool {
        self.0.lock().is_some()
    }

    /// Pushes planar sound into the track's feed ([`InputFeed::push_planar`]). True when the
    /// mixer took it (or it was dropped while the feed was being swapped: never waits); false
    /// when no track takes the sound.
    pub fn push_planar(&self, planes: &[&[f32]], rate: u32) -> bool {
        match self.0.try_lock() {
            Some(mut feed) => feed.as_mut().map(|f| f.push_planar(planes, rate)).is_some(),
            None => true,
        }
    }

    /// [`Self::push_planar`] for interleaved sound ([`InputFeed::push`]).
    pub fn push(&self, samples: &[f32], channels: u32, rate: u32) -> bool {
        match self.0.try_lock() {
            Some(mut feed) => feed.as_mut().map(|f| f.push(samples, channels, rate)).is_some(),
            None => true,
        }
    }

    /// [`Self::push`] for sound captured from `host_ns` (Lightair's clock): held to line up with
    /// the pictures captured with it ([`InputFeed::push_at`]).
    pub fn push_at(&self, samples: &[f32], channels: u32, rate: u32, host_ns: i64) -> bool {
        match self.0.try_lock() {
            Some(mut feed) => feed.as_mut().map(|f| f.push_at(samples, channels, rate, host_ns)).is_some(),
            None => true,
        }
    }
}

impl SoundFeeder for FeedSlot {
    fn attach(&self, feed: Option<InputFeed>) {
        // the old feed (if any) is dropped here, on the engine thread
        drop(std::mem::replace(&mut *self.0.lock(), feed));
    }
}

/// Sources registered with [`feed_slot`], by document id.
static SLOTS: Mutex<Vec<(Id, Arc<FeedSlot>)>> = Mutex::new(Vec::new());

/// Registers document source `source` as feeding the engine itself ([`feeds_itself`]) through a
/// [`FeedSlot`] that whatever makes its sound pushes into, and returns the slot. Call when its
/// runtime is made, and [`feeds_itself_no_more`] when it goes.
pub fn feed_slot(source: Id) -> Arc<FeedSlot> {
    let slot = Arc::new(FeedSlot::default());
    {
        let mut all = SLOTS.lock();
        all.retain(|(s, _)| *s != source);
        all.push((source, slot.clone()));
    }
    feeds_itself(source, slot.clone());
    slot
}

/// The slot `source` was registered with ([`feed_slot`]), if any.
pub fn slot_of(source: Id) -> Option<Arc<FeedSlot>> {
    SLOTS.lock().iter().find(|(s, _)| *s == source).map(|(_, f)| f.clone())
}

fn feeder_of(source: Id) -> Option<Arc<dyn SoundFeeder>> {
    FEEDERS.lock().iter().find(|(s, _)| *s == source).map(|(_, f)| f.clone())
}

// ---------------------------------------------------------------- the real-time side

struct RtInput {
    id: la::NodeId,
    /// Its ring of interleaved frames, read at the mixer's clock.
    input: DriftInput,
    /// This block, one buffer per channel.
    bufs: Vec<Box<[f32]>>,
    has: bool,
}

impl RtInput {
    /// `least`: frames held buffered at least (more when the source delivers in bigger bursts).
    fn new(
        id: la::NodeId,
        ring: rtrb::Consumer<f32>,
        stamp: Arc<PushStamp>,
        channels: usize,
        rate: u32,
        block: usize,
        least: usize,
    ) -> Self {
        let bufs = (0..channels.max(1)).map(|_| vec![0.0; la::MAX_BLOCK].into_boxed_slice()).collect();
        // a source that says when its sound was captured is held to the mix's stamped latency
        let input = DriftInput::new(ring, Some(stamp), channels, 1.0, rate, block, least).timed(PRIME);
        Self { id, input, bufs, has: false }
    }
}

struct RtInputs(Vec<RtInput>);

impl la::Inputs for RtInputs {
    fn channel(&self, input: la::NodeId, ch: u16) -> Option<&[f32]> {
        let i = self.0.iter().find(|i| i.id == input && i.has)?;
        // a mono input is heard on both sides
        Some(&i.bufs[(ch as usize).min(i.bufs.len() - 1)][..])
    }
}

/// A multitrack file being recorded, on the audio thread: what to take and where it goes.
struct MultitrackRt {
    id: la::NodeId,
    tap: la::Tap,
    channels: u16,
    ring: rtrb::Producer<f32>,
    /// Lines it up with the slowest path through the effects.
    align: Delay,
}

/// Rate of the sound [`AudioHost::listen`] hands out (mono, 16-bit): what speech recognition
/// and the co-host's live voice take.
pub const LISTEN_RATE: u32 = 16_000;

/// A strip being listened to (the co-host hears it), on the audio thread: its sound folded to
/// mono and brought down to [`LISTEN_RATE`] by averaging (a box filter: enough for speech).
struct ListenRt {
    id: la::NodeId,
    tap: la::Tap,
    /// Silence while set (the track is muted, for a tap before its fader).
    muted: Arc<AtomicBool>,
    ring: rtrb::Producer<i16>,
    step: f64,
    phase: f64,
    sum: f32,
    count: u32,
}

impl ListenRt {
    fn feed(&mut self, src: Option<(&[f32], &[f32])>, block: usize) {
        let muted = self.muted.load(Ordering::Relaxed);
        let mut out = [0i16; la::MAX_BLOCK];
        let mut n = 0usize;
        for k in 0..block {
            let x = match src {
                Some((l, r)) if !muted => (l[k] + r[k]) * 0.5,
                _ => 0.0,
            };
            self.sum += x;
            self.count += 1;
            self.phase += self.step;
            if self.phase >= 1.0 {
                self.phase -= 1.0;
                out[n] = ((self.sum / self.count as f32).clamp(-1.0, 1.0) * 32767.0) as i16;
                n += 1;
                (self.sum, self.count) = (0.0, 0);
            }
        }
        // what doesn't fit (nobody reading) is dropped, never waited for
        let room = self.ring.slots().min(n);
        if room > 0
            && let Ok(chunk) = self.ring.write_chunk_uninit(room)
        {
            chunk.fill_from_iter(out[..room].iter().copied());
        }
    }
}

/// The multitrack files being recorded, on the audio thread, and the ratio each block is brought
/// to the system clock by (one entry a block, pushed after the files' samples: the writer
/// resamples every file alike, so they stay sample-aligned).
struct StemsRt {
    files: Vec<MultitrackRt>,
    ratios: rtrb::Producer<f64>,
    times: StemsTimes,
}

/// Which blocks the multitrack files take, by their times on Lightair's clock: the same moments the
/// video files begin, pause and end at, to half a block, and no further off after any number of pauses.
struct StemsTimes {
    /// Nothing from before this.
    from: u64,
    /// When the first block taken was from.
    first: Option<u64>,
    /// Paused since then.
    paused: Option<u64>,
    /// Not before this (the last pause's end), less the pauses so far.
    resumed: u64,
    gaps: u64,
    /// How much the files hold.
    kept_ns: f64,
}

impl StemsTimes {
    fn new(from: u64) -> StemsTimes {
        StemsTimes { from, first: None, paused: None, resumed: 0, gaps: 0, kept_ns: 0.0 }
    }

    fn pause(&mut self, pause: bool, at: u64) {
        match (pause, self.paused) {
            (true, None) => self.paused = Some(at),
            (false, Some(since)) => {
                self.paused = None;
                self.gaps += at.saturating_sub(since);
                self.resumed = at;
            }
            _ => {}
        }
    }

    /// Whether the block at `ts`, `len_ns` long, goes in.
    fn takes(&mut self, ts: u64, len_ns: f64) -> bool {
        let half = len_ns / 2.0;
        if (ts as f64) + half < self.from as f64
            || ts >= STEMS_END_NS.load(Ordering::Relaxed)
            || self.paused.is_some_and(|p| ts >= p)
            || (ts as f64) + len_ns < self.resumed as f64
        {
            return false;
        }
        let first = *self.first.get_or_insert_with(|| {
            STEMS_START_NS.store(ts, Ordering::Relaxed);
            ts
        });
        // (after a pause: from the block nearest to where the files are)
        let due = ts as f64 - first as f64 - self.gaps as f64;
        if self.gaps > 0 && due + half < self.kept_ns {
            return false;
        }
        self.kept_ns += len_ns;
        true
    }
}

/// The monitoring device on the audio thread: what it plays, its ring, and its clock (the
/// mixer's).
struct MonitorRt {
    src: la::NodeId,
    ring: rtrb::Producer<f32>,
    clock: Arc<crate::devices::OutputClock>,
    /// The mixer's frame count when this ring got its first frame.
    first: u64,
    /// The last observation taken from the device's clock: frames taken, and when.
    seen: (u64, u64),
}

impl MonitorRt {
    /// Frames waiting in the ring.
    fn fill(&self) -> usize {
        (self.ring.buffer().capacity() - self.ring.slots()) / 2
    }

    /// Frames it keeps ahead of the device: what the device takes at once, and a block.
    fn target(&self, block: usize) -> usize {
        let period = match self.clock.period() {
            0 => 512,
            p => p,
        };
        period.max(block) + block
    }
}

/// A mix played on a device of its own (another clock): kept in step with it by resampling.
struct ExtraRt {
    src: la::NodeId,
    ring: rtrb::Producer<f32>,
    out: DriftOutput,
}

enum ToRt {
    AddInput(RtInput),
    Listen(ListenRt),
    RemoveInput(la::NodeId),
    /// Start these files on the next block (all on the same one: sample-aligned).
    StartMultitrack(StemsRt),
    StopMultitrack,
    /// (from when, on Lightair's clock)
    PauseMultitrack(bool, u64),
    /// What the monitor plays (a mix, or the program), its ring and its clock; `None`: no direct
    /// monitor.
    Monitor(Option<(la::NodeId, rtrb::Producer<f32>, Arc<crate::devices::OutputClock>)>),
    /// Mixes played on devices of their own (replacing the last list).
    Extras(Vec<ExtraRt>),
    /// Which mix each out source after Program carries, and the cue mix.
    Mixes([Option<la::NodeId>; OUT_MIXES - 1], Option<la::NodeId>),
}

/// Running state handed back from the audio thread to be freed.
#[allow(dead_code)] // held only so they're freed on the main side, never on the audio thread
#[allow(clippy::large_enum_variant)] // boxing would allocate on the audio thread
enum FromRt {
    Tap(MixTapRt),
    Input(RtInput),
    Multitrack(StemsRt),
    Monitor(MonitorRt),
    Listen(ListenRt),
    Extras(Vec<ExtraRt>),
}

/// One block of `out` (silence when `None`) into an output's ring (stereo, interleaved), unless
/// `paced` is false and the ring is already as far ahead of its device as it should be (the
/// device isn't taking sound at the mixer's pace).
fn feed_output(out: Option<(&[f32], &[f32])>, ring: &mut rtrb::Producer<f32>, block: usize, paced: bool) {
    let ahead = (ring.buffer().capacity() - ring.slots()) / 2;
    let room = ring.slots() >= block * 2;
    if room
        && (paced || ahead + block <= monitor_most(block))
        && let Ok(mut chunk) = ring.write_chunk_uninit(block * 2)
    {
        let (a, b) = chunk.as_mut_slices();
        for k in 0..block {
            let (l, r) = out.map_or((0.0, 0.0), |(l, r)| (l[k], r[k]));
            for (c, v) in [l, r].into_iter().enumerate() {
                let i = k * 2 + c;
                if i < a.len() {
                    a[i].write(v);
                } else {
                    b[i - a.len()].write(v);
                }
            }
        }
        // SAFETY: every slot of the chunk was written just above
        unsafe { chunk.commit_all() };
    }
}

/// The most the monitor ring holds ahead of the device on the timer (frames, at least three
/// blocks): keeps its latency down when the device isn't the mixer's clock.
const MONITOR_MOST: usize = 768;

fn monitor_most(block: usize) -> usize {
    MONITOR_MOST.max(block * 3)
}

/// The monitor's ring (samples): room for its target, whatever the device's period.
fn monitor_ring(block: usize) -> usize {
    (monitor_most(block) * 4).max((block * 4 + 2_048) * 2)
}

/// A monitoring device that hasn't taken sound for this long (ns) isn't the clock any more:
/// the timer takes over until it's back.
const MASTER_SILENT_NS: u64 = 100_000_000;

/// Whether multitrack files are being recorded (for the UI's record state).
pub static STEMS_RUNNING: AtomicBool = AtomicBool::new(false);
/// When the first sample of the current multitrack files was played (Lightair's clock, ns; 0:
/// not yet).
static STEMS_START_NS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// When the multitrack files started next begin (0: at once), and when those running end
/// (`u64::MAX`: not yet).
static STEMS_FROM_NS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static STEMS_END_NS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(u64::MAX);
/// The time of the block mixed last.
static MIXED_NS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The multitrack files started next begin at `at_ns` (Lightair's clock), as the videos beside them
/// do (`crate::own_outputs::Held::begin`).
pub fn begin_multitrack_at(at_ns: u64) {
    STEMS_FROM_NS.store(at_ns, Ordering::Relaxed);
}

/// The multitrack files running end at `at_ns`, as the videos beside them do. They're still to be
/// stopped ([`AudioHost::stop_multitrack`]).
pub fn end_multitrack_at(at_ns: u64) {
    // (the first to say when counts)
    let _ = STEMS_END_NS.compare_exchange(u64::MAX, at_ns, Ordering::Relaxed, Ordering::Relaxed);
}
/// Samples dropped because a file's writer fell behind (never expected).
pub static STEM_OVERRUNS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The longest the audio thread sleeps at once on its timer (what's asked of it waits this long).
const MOST_WAIT_NS: u64 = 25_000_000;

fn rt_loop(
    mut renderer: la::Renderer,
    mut commands: rtrb::Consumer<ToRt>,
    mut garbage: rtrb::Producer<FromRt>,
    sample_rate: u32,
    block: usize,
    stop: Arc<AtomicBool>,
) {
    let mut inputs = RtInputs(Vec::with_capacity(128));
    let mut mixes: [Option<la::NodeId>; OUT_MIXES - 1] = [None; OUT_MIXES - 1];
    let mut cue: Option<la::NodeId> = None;
    let mut stems: Option<StemsRt> = None;
    let mut monitor: Option<MonitorRt> = None;
    let mut extras: Vec<ExtraRt> = Vec::new();
    let mut listens: Vec<ListenRt> = Vec::with_capacity(16);
    let mut taps: Vec<MixTapRt> = Vec::with_capacity(MOST_TAPS);
    let period = Duration::from_secs_f64(block as f64 / sample_rate as f64);
    let period_ns = period.as_nanos() as f64;
    // real-time scheduling (Mach time constraint on macOS, MMCSS "Pro Audio" on Windows): without
    // it a busy computer can starve the mixer and the stream drops out
    if !lightair_platform::realtime::promote_audio_thread(period) {
        tracing::warn!("the audio thread runs without real-time scheduling");
    }
    // which system time each mixed frame belongs to: the timer's schedule, or the monitoring
    // device's clock followed
    let mut clock = FrameClock::new(sample_rate, crate::clock::now_ns() as f64);
    let mut following = false;
    let ns_per_frame = 1e9 / sample_rate as f64;
    // the engine's output is stamped this far behind real time: what the inputs buffer
    let latency_ns = PRIME as f64 * ns_per_frame;
    let mut load = 0f64;
    // resting, and mixing the blocks that gathered
    let mut behind_now = false;
    // an output's block, lined up
    let (mut al, mut ar) = (vec![0f32; la::MAX_BLOCK], vec![0f32; la::MAX_BLOCK]);
    while !stop.load(Ordering::Relaxed) {
        while let Ok(cmd) = commands.pop() {
            match cmd {
                ToRt::AddInput(i) => {
                    if inputs.0.len() < inputs.0.capacity() {
                        inputs.0.push(i)
                    } else {
                        let _ = garbage.push(FromRt::Input(i));
                    }
                }
                ToRt::RemoveInput(id) => {
                    if let Some(k) = inputs.0.iter().position(|i| i.id == id) {
                        let gone = inputs.0.swap_remove(k);
                        let _ = garbage.push(FromRt::Input(gone));
                    }
                }
                ToRt::Mixes(m, c) => (mixes, cue) = (m, c),
                ToRt::Listen(l) => {
                    if listens.len() < listens.capacity() {
                        listens.push(l)
                    } else {
                        let _ = garbage.push(FromRt::Listen(l));
                    }
                }
                ToRt::StartMultitrack(new) => {
                    if let Some(old) = stems.replace(new) {
                        let _ = garbage.push(FromRt::Multitrack(old));
                    }
                }
                ToRt::StopMultitrack => {
                    if let Some(old) = stems.take() {
                        let _ = garbage.push(FromRt::Multitrack(old));
                    }
                }
                ToRt::PauseMultitrack(p, at) => {
                    if let Some(st) = &mut stems {
                        st.times.pause(p, at);
                    }
                }
                ToRt::Monitor(m) => {
                    let new = m.map(|(src, ring, device)| MonitorRt {
                        src,
                        ring,
                        seen: device.read(),
                        clock: device,
                        first: clock.frames(),
                    });
                    if let Some(old) = std::mem::replace(&mut monitor, new) {
                        let _ = garbage.push(FromRt::Monitor(old));
                    }
                }
                ToRt::Extras(e) => {
                    let old = std::mem::replace(&mut extras, e);
                    let _ = garbage.push(FromRt::Extras(old));
                }
            }
        }
        // mix taps taken or let go of (never waiting: a busy lock is tried again next block)
        if TAPS_CHANGED.swap(false, Ordering::AcqRel) {
            match (TAPS_NEW.try_lock(), TAPS_GONE.try_lock()) {
                (Some(mut new), Some(mut gone)) => {
                    for id in gone.drain(..) {
                        if let Some(k) = taps.iter().position(|t| t.id == id) {
                            let _ = garbage.push(FromRt::Tap(taps.swap_remove(k)));
                        } else if let Some(k) = new.iter().position(|t| t.id == id) {
                            // let go of before it was taken (dropped here: not the audio thread's)
                            new.swap_remove(k);
                        }
                    }
                    while taps.len() < taps.capacity()
                        && let Some(t) = new.pop()
                    {
                        taps.push(t);
                    }
                }
                _ => TAPS_CHANGED.store(true, Ordering::Release),
            }
        }
        // ---- when to mix: as the monitoring device takes sound, else on the timer
        let now = crate::clock::now_ns();
        let master = monitor.as_mut().filter(|m| {
            let (_, at) = m.clock.read();
            at > 0 && now.saturating_sub(at) < MASTER_SILENT_NS
        });
        if let Some(m) = master {
            // the device's clock: frame `first + taken` was heard at `at`, so mixed a target's
            // worth earlier
            let (taken, at) = m.clock.read();
            if at != m.seen.1 && taken >= m.seen.0 {
                let target = m.target(block) as f64;
                let interval = (at.saturating_sub(m.seen.1)) as f64 / 1e9;
                if following {
                    clock.observe(m.first + taken, at as f64 - target * clock.ns_per_frame(), interval);
                } else {
                    clock.jump(
                        at as f64 - target * clock.ns_per_frame()
                            + (clock.frames() as f64 - (m.first + taken) as f64) * clock.ns_per_frame(),
                    );
                    following = true;
                }
                m.seen = (taken, at);
                MASTER_DRIFT.store((clock.drift() * 1e8) as i32, Ordering::Relaxed);
            }
            let (fill, target) = (m.fill(), m.target(block));
            if fill >= target {
                // until the device has taken enough to want another block
                let wait = ((fill - target + 1) as f64 * ns_per_frame).clamp(250_000.0, 2_000_000.0);
                std::thread::sleep(Duration::from_nanos(wait as u64));
                continue;
            }
        } else {
            if following {
                following = false;
                clock.nominal();
                MASTER_DRIFT.store(0, Ordering::Relaxed);
            }
            let due = clock.next_ns();
            // resting: a few blocks at once, a few blocks late (the inputs keep more ahead)
            let gathers = RESTING.load(Ordering::Relaxed)
                && block * REST_BLOCKS as usize <= PRIME / 2
                && monitor.is_none()
                && extras.is_empty()
                && listens.is_empty()
                && stems.is_none()
                && !taps.iter().any(|t| t.soon);
            behind_now &= now as f64 >= due;
            let wake = if gathers && !behind_now { due + (REST_BLOCKS - 1.0) * period_ns } else { due };
            if (now as f64) < wake {
                std::thread::sleep(Duration::from_nanos(((wake - now as f64) as u64).min(MOST_WAIT_NS)));
                continue;
            }
            behind_now = gathers;
            if now as f64 - due > period_ns * 20.0 {
                // far behind (the machine stalled): skip ahead rather than race
                clock.jump(now as f64);
            }
        }
        // ---- a block from each input, at the mixer's clock
        for input in &mut inputs.0 {
            let pulled = input.input.pull(&mut input.bufs, block, now);
            input.has = pulled != Pulled::Waiting;
            if pulled == Pulled::Short {
                SHORTFALLS.fetch_add(1, Ordering::Relaxed);
            }
        }
        RT_INPUTS.store(inputs.0.len(), Ordering::Relaxed);
        RT_INPUTS_PLAYING.store(inputs.0.iter().filter(|i| i.has).count(), Ordering::Relaxed);
        RT_BLOCKS.fetch_add(1, Ordering::Relaxed);
        // the mix-minus taps' sets of inputs, one each (no allocation: the taps hold them)
        let mut minus_ids = [la::PROGRAM; MOST_MINUS];
        let mut wanted = 0;
        for t in &mut taps {
            t.slot = usize::MAX;
            if let Some(id) = t.minus
                && wanted < MOST_MINUS
            {
                (minus_ids[wanted], t.slot) = (id, wanted);
                wanted += 1;
            }
        }
        let minus_sets: [&[la::NodeId]; MOST_MINUS] = std::array::from_fn(|k| std::slice::from_ref(&minus_ids[k]));
        let graph = renderer.process_minus(&inputs, block, &minus_sets[..wanted]);
        let (t0, t1) = clock.advance(block);
        // what the outputs take is lined up with the slowest path through the effects, so its
        // sound was captured that much earlier
        let slowest = graph.latency();
        PROGRAM_LATENCY.store(slowest, Ordering::Relaxed);
        let ts = (t0 - latency_ns - slowest as f64 * ns_per_frame).max(0.0) as u64;
        let behind =
            |id: la::NodeId, tap: la::Tap| slowest.saturating_sub(graph.output_latency(id, tap).unwrap_or(slowest));
        // input frames (the mixer's) per output frame (the system clock's) for this block
        let ratio = (period_ns / (t1 - t0).max(1.0)).clamp(0.99, 1.01);
        // the mixes, taken (silence for a mix with nothing routed to it)
        for tap in &mut taps {
            let node = match tap.mix {
                0 => Some(la::PROGRAM),
                OUT_MIXES => cue,
                k => mixes.get(k - 1).copied().flatten(),
            };
            let (out, delay) = if tap.minus.is_some() {
                (graph.minus(tap.slot), slowest.saturating_sub(graph.minus_latency()))
            } else {
                (
                    node.and_then(|m| if m == la::PROGRAM { Some(graph.program()) } else { graph.mix(m) }),
                    node.map_or(0, |m| behind(m, la::Tap::PostFader)),
                )
            };
            let (l, r) = aligned(out, delay, &mut tap.align, block, &mut al, &mut ar);
            if tap.ring.is_full() {
                continue;
            }
            let mut p = MixPacket { ts, frames: block, ratio, data: [0.0; 2 * la::MAX_BLOCK] };
            for k in 0..block {
                p.data[2 * k] = l[k];
                p.data[2 * k + 1] = r[k];
            }
            let _ = tap.ring.push(p);
        }
        // the direct monitor: this block of the cue mix (or the program)
        if let Some(m) = &mut monitor {
            let out = if m.src == la::PROGRAM { Some(graph.program()) } else { graph.mix(m.src) };
            feed_output(out, &mut m.ring, block, following);
        }
        // mixes played on devices of their own
        for e in &mut extras {
            let out = if e.src == la::PROGRAM { Some(graph.program()) } else { graph.mix(e.src) };
            e.out.push(out, block, &mut e.ring);
        }
        // what's being listened to (the co-host): this block of each; one nobody reads any more goes
        if let Some(k) = listens.iter().position(|l| l.ring.is_abandoned()) {
            let _ = garbage.push(FromRt::Listen(listens.swap_remove(k)));
        }
        for l in &mut listens {
            let src = if l.id == la::PROGRAM { Some(graph.program()) } else { graph.tap(l.id, l.tap) };
            l.feed(src, block);
        }
        // multitrack files: this block of each, interleaved, then its ratio (all or none: they
        // stay aligned)
        if let Some(st) = &mut stems
            && st.times.takes(ts, period_ns / ratio)
        {
            let room = st.ratios.slots() > 0 && st.files.iter().all(|f| f.ring.slots() >= block * f.channels as usize);
            if !room {
                STEM_OVERRUNS.fetch_add(block as u64, Ordering::Relaxed);
            } else {
                for track_file in &mut st.files {
                    let src = if track_file.id == la::PROGRAM {
                        Some(graph.program())
                    } else {
                        // a strip at its tap, or a mix as it goes out
                        graph.tap(track_file.id, track_file.tap).or_else(|| graph.mix(track_file.id))
                    };
                    let delay = behind(track_file.id, track_file.tap);
                    let src = Some(aligned(src, delay, &mut track_file.align, block, &mut al, &mut ar));
                    let n = block * track_file.channels as usize;
                    let Ok(mut chunk) = track_file.ring.write_chunk_uninit(n) else { continue };
                    let (a, b) = chunk.as_mut_slices();
                    let mut i = 0usize;
                    for k in 0..block {
                        let (l, r) = src.map_or((0.0, 0.0), |(l, r)| (l[k], r[k]));
                        let frame = [l, r];
                        for v in &frame[..track_file.channels as usize] {
                            if i < a.len() {
                                a[i].write(*v);
                            } else {
                                b[i - a.len()].write(*v);
                            }
                            i += 1;
                        }
                    }
                    // SAFETY: every slot of the chunk was written just above
                    unsafe { chunk.commit_all() };
                }
                let _ = st.ratios.push(ratio);
            }
        }
        MIXED_NS.store(ts, Ordering::Release);
        // how busy the thread is (time mixing per block's worth of time)
        let busy = crate::clock::now_ns().saturating_sub(now) as f64 / period_ns;
        load += (busy - load) * 0.01;
        RT_LOAD_PERMILLE.store((load * 1000.0) as u32, Ordering::Relaxed);
    }
    // the taps outlive this thread (the engine restarting with another block size)
    if !taps.is_empty() {
        TAPS_NEW.lock().extend(taps);
        TAPS_CHANGED.store(true, Ordering::Release);
    }
}

// ---------------------------------------------------------------- the mixes, taken

/// Whether the audio engine plays the mixer: always (nothing else mixes the tracks).
pub fn mixer_on() -> bool {
    true
}

/// A block of a mix as the engine made it: its time (Lightair's clock) and stereo frames,
/// interleaved.
struct MixPacket {
    ts: u64,
    frames: usize,
    /// The mixer's frames per system-clock frame for this block (1 on the timer).
    ratio: f64,
    data: [f32; 2 * la::MAX_BLOCK],
}

/// The rate the audio engine runs at (0 before it first starts): what taps' blocks are at.
static RATE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// The audio engine's rate (what [`tap_mix`]'s blocks are at); 48 kHz before it has started.
pub fn engine_rate() -> u32 {
    match RATE.load(Ordering::Relaxed) {
        0 => 48_000,
        r => r,
    }
}

/// Packets a tap may have waiting (about 0.7 s at 256 frames).
const TAP_PACKETS: usize = 128;

/// A tap on the audio thread: which mix, and where its blocks go.
struct MixTapRt {
    id: u64,
    mix: usize,
    /// Its blocks are sent on as they come (not gathered to measure).
    soon: bool,
    /// For a mix-minus ([`tap_mix_minus`]): the input whose tracks are left out of Program, and
    /// which of the block's mix-minus sets is this tap's.
    minus: Option<la::NodeId>,
    slot: usize,
    ring: rtrb::Producer<MixPacket>,
    /// Lines it up with the slowest path through the effects.
    align: Delay,
}

/// Taps the audio thread hasn't taken yet (new, or kept across an engine restart), and taps
/// let go of; `TAPS_CHANGED` says to look.
static TAPS_NEW: Mutex<Vec<MixTapRt>> = Mutex::new(Vec::new());
static TAPS_GONE: Mutex<Vec<u64>> = Mutex::new(Vec::new());
static TAPS_CHANGED: AtomicBool = AtomicBool::new(false);
/// The most taps at once.
const MOST_TAPS: usize = 32;

/// A mix taken as it's made ([`tap_mix`]); dropping it lets go.
pub struct MixTap {
    id: u64,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for MixTap {
    fn drop(&mut self) {
        TAPS_GONE.lock().push(self.id);
        TAPS_CHANGED.store(true, Ordering::Release);
        self.stop.store(true, Ordering::Release);
        if let Some(t) = self.thread.take() {
            t.thread().unpark();
            let _ = t.join();
        }
    }
}

/// Takes mix `mix` (0: Program, 1…5: the mixes, [`OUT_MIXES`]: the cue) from the audio engine
/// as it's made: `f` gets each
/// block (stereo, interleaved, at the engine's rate) and its time on Lightair's clock, on a
/// thread of the tap's own (never the audio thread). A mix with nothing routed to it is silence.
/// The blocks are kept to the system clock, as the picture is: when the mixer runs on a device's
/// clock, they're resampled by the difference (so a block may be a frame longer or shorter),
/// and the frames handed out keep pace with Lightair's clock over hours.
pub fn tap_mix(mix: usize, f: impl FnMut(&[f32], u64) + Send + 'static) -> MixTap {
    tap(mix, None, SOON, f)
}

/// [`tap_mix`] for what only measures the sound (loudness, a level now and then): the same blocks,
/// a few at a time, for a tenth of the wakes.
pub fn tap_mix_gathered(mix: usize, f: impl FnMut(&[f32], u64) + Send + 'static) -> MixTap {
    tap(mix, None, GATHERED, f)
}

/// Nobody sees the meters and nothing is sent anywhere ([`set_resting`]).
static RESTING: AtomicBool = AtomicBool::new(false);
/// The blocks mixed together while resting: fewer than the inputs keep ahead ([`PRIME`]).
const REST_BLOCKS: f64 = 4.0;

/// Lightair is out of sight and nothing runs: the mixer goes on (its inputs, levels and loudness),
/// a few blocks at a time, for a quarter of the wakes. Anything that plays or takes its sound as it's
/// made keeps it going block by block all the same.
pub fn set_resting(resting: bool) {
    RESTING.store(resting, Ordering::Relaxed);
}

/// Whether Lightair is out of sight with nothing running ([`set_resting`]).
pub fn resting() -> bool {
    RESTING.load(Ordering::Relaxed)
}

/// How often a tap looks for its blocks: often for what sends them on, seldom for what measures.
const SOON: Duration = Duration::from_millis(2);
const GATHERED: Duration = Duration::from_millis(40);

/// The most mix-minus taps at once (the engine's limit).
const MOST_MINUS: usize = 16;

/// Takes Program without the tracks taking `source`'s sound, as [`tap_mix`] takes a mix: the sum
/// of every strip routed to Program but those (and every mix sent to Program), after the faders
/// and Program's trim and fader, before Program's inserts; stereo, at the engine's rate, with the
/// same timestamps and the same delay compensation as the other taps. What a guest hears of the
/// program: everything but themselves. The engine makes it only while a tap exists (a sound that
/// reaches Program through a bus isn't taken out). More than 16 at once are silent.
pub fn tap_mix_minus(source: Id, f: impl FnMut(&[f32], u64) + Send + 'static) -> MixTap {
    tap(0, Some(crate::audio::node(source)), SOON, f)
}

fn tap(mix: usize, minus: Option<la::NodeId>, every: Duration, mut f: impl FnMut(&[f32], u64) + Send + 'static) -> MixTap {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let (ring, mut packets) = rtrb::RingBuffer::<MixPacket>::new(TAP_PACKETS);
    let align = Delay::new(ALIGN_MOST, la::MAX_BLOCK);
    TAPS_NEW.lock().push(MixTapRt { id, mix, soon: every == SOON, minus, slot: usize::MAX, ring, align });
    TAPS_CHANGED.store(true, Ordering::Release);
    let stop = Arc::new(AtomicBool::new(false));
    let s = stop.clone();
    let thread = std::thread::Builder::new()
        .name("lightair-mix-tap".into())
        .spawn(move || {
            let mut to_system = Resampler::new(2, 1.0, la::MAX_BLOCK * 2);
            let mut out = vec![0f32; (la::MAX_BLOCK * 2 + 64) * 2];
            while !s.load(Ordering::Acquire) {
                let mut any = false;
                while let Ok(p) = packets.pop() {
                    to_system.push_interleaved(&p.data[..p.frames * 2], &[]);
                    let n = to_system.available(p.ratio).min(out.len() / 2);
                    let made = to_system.produce_interleaved(p.ratio, &mut out, n);
                    if made > 0 {
                        f(&out[..made * 2], p.ts);
                    }
                    any = true;
                }
                if !any {
                    // (parked: letting go of the tap doesn't wait this out)
                    std::thread::park_timeout(every);
                }
            }
        })
        .ok();
    MixTap { id, stop, thread }
}

// ---------------------------------------------------------------- the main side

/// A multitrack file to record.
#[derive(Debug, Clone)]
pub struct TrackFileSpec {
    /// The strip (track or bus), a mix, or [`la::PROGRAM`] for the program mix.
    pub id: la::NodeId,
    pub path: std::path::PathBuf,
    /// 1 (a mono track) or 2.
    pub channels: u16,
    pub tap: la::Tap,
    /// 32-bit float rather than 24-bit integer.
    pub float: bool,
}

/// What a finished multitrack recording wrote.
#[derive(Debug, Clone)]
pub struct MultitrackReport {
    pub files: Vec<std::path::PathBuf>,
    /// Frames in each file.
    pub frames: u64,
    /// When their first sample played (Lightair's clock, ns): lines them up with the video file.
    pub start_ns: u64,
    pub sample_rate: u32,
}

/// A multitrack file's writer, its ring from the audio thread, whether it's float, and what
/// brings it to the system clock (the same for every file: they stay aligned).
type TrackFileWriter = (hound::WavWriter<std::io::BufWriter<std::fs::File>>, rtrb::Consumer<f32>, bool, Resampler);

struct Recorder {
    stop: Arc<AtomicBool>,
    thread: std::thread::JoinHandle<Result<MultitrackReport, String>>,
}

/// Engine meters paired with the mixer UI's meter cells they fill.
type MeterCells = Arc<Mutex<Vec<(Arc<la::meter::Meter>, Arc<crate::meters::MeterCell>)>>>;

/// The audio engine, running. Owned by the engine thread's document host.
pub struct AudioHost {
    engine: la::Engine,
    commands: rtrb::Producer<ToRt>,
    garbage: rtrb::Consumer<FromRt>,
    /// The sources whose sound is taken, each through an [`InputFeed`].
    captures: HashMap<Id, Arc<dyn SoundFeeder>>,
    mixes: ([Option<la::NodeId>; OUT_MIXES - 1], Option<la::NodeId>),
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
    /// The mixer UI's meter cells, filled from the engine's meters ~30 times a second.
    cells: MeterCells,
    pump: Option<std::thread::JoinHandle<()>>,
    recorder: Option<Recorder>,
    sample_rate: u32,
    /// Frames per block.
    block: usize,
    /// Open interfaces: their device name, channel count and the buffer they were opened with,
    /// by input.
    devices: HashMap<Id, (String, u16, u32)>,
    device_thread: Option<crate::devices::Devices>,
    /// The direct monitor: its output device and what it plays.
    monitor: Option<(String, la::NodeId)>,
    /// Mixes played on devices of their own: (the mix's node, the device) as opened.
    extras: Vec<(la::NodeId, String)>,
}

impl AudioHost {
    /// Starts the engine at `sample_rate`, processing `block` frames at a time.
    pub fn start(sample_rate: u32, block: usize) -> Option<Self> {
        let block = block.clamp(64, la::MAX_BLOCK);
        RATE.store(sample_rate, Ordering::Relaxed);
        let (engine, renderer) = la::Engine::new(la::GraphSpec::default(), sample_rate);
        let (commands, rt_commands) = rtrb::RingBuffer::new(256);
        let (rt_garbage, garbage) = rtrb::RingBuffer::new(256);
        let stop = Arc::new(AtomicBool::new(false));
        tracing::info!(sample_rate, block, "audio engine running");
        let s = stop.clone();
        let thread = std::thread::Builder::new()
            .name("lightair-audio".into())
            .spawn(move || rt_loop(renderer, rt_commands, rt_garbage, sample_rate, block, s))
            .ok()?;
        let cells: MeterCells = Default::default();
        let (c, s) = (cells.clone(), stop.clone());
        let pump = std::thread::Builder::new()
            .name("lightair-meters".into())
            .spawn(move || {
                while !s.load(Ordering::Relaxed) {
                    for (meter, cell) in c.lock().iter() {
                        let r = meter.read();
                        cell.store(&r.peak_db, &r.rms_db);
                    }
                    std::thread::sleep(Duration::from_millis(33));
                }
            })
            .ok();
        Some(Self {
            engine,
            commands,
            garbage,
            captures: HashMap::new(),
            mixes: ([None; OUT_MIXES - 1], None),
            stop,
            thread: Some(thread),
            cells,
            pump,
            recorder: None,
            sample_rate,
            block,
            devices: HashMap::new(),
            device_thread: None,
            monitor: None,
            extras: Vec::new(),
        })
    }

    /// Frames per block.
    pub fn block(&self) -> usize {
        self.block
    }

    /// Plays this mixer: compiles it, makes the first five mixes the outputs' mixes 1–5
    /// ([`tap_mix`]) and the cue mix ([`crate::audio::CUE`]) the cue.
    pub fn set(&mut self, spec: la::GraphSpec) {
        let mut mixes = [None; OUT_MIXES - 1];
        let user = spec.mixes.iter().filter(|m| m.id != crate::audio::CUE);
        for (slot, m) in mixes.iter_mut().zip(user) {
            *slot = Some(m.id);
        }
        let cue = spec.mixes.iter().any(|m| m.id == crate::audio::CUE).then_some(crate::audio::CUE);
        if (mixes, cue) != self.mixes {
            self.mixes = (mixes, cue);
            let _ = self.commands.push(ToRt::Mixes(mixes, cue));
        }
        let warnings = self.engine.set(spec);
        for w in warnings {
            tracing::warn!(?w, "audio graph corrected");
        }
        while self.garbage.pop().is_ok() {}
    }

    /// Starts taking `input`'s sound from the source itself, when it feeds the engine
    /// ([`feeds_itself`]): buffered as an interface is (its own clock, resampled to the engine's
    /// rate on the way in, drift trimmed on the audio thread), with room for Core Audio's I/O
    /// cycle. Whether it does (nothing happens otherwise).
    pub fn capture(&mut self, input: Id) -> bool {
        if self.captures.contains_key(&input) {
            return true;
        }
        let Some(feeder) = feeder_of(input) else { return false };
        let (producer, consumer) = rtrb::RingBuffer::new(FEED_FRAMES * 2);
        let stamp = PushStamp::shared();
        let least = (self.block * 2).max(FEED_PRIME);
        let rt =
            RtInput::new(crate::audio::node(input), consumer, stamp.clone(), 2, self.sample_rate, self.block, least);
        let _ = self.commands.push(ToRt::AddInput(rt));
        feeder.attach(Some(InputFeed::new(producer, stamp, self.sample_rate)));
        self.captures.insert(input, feeder);
        true
    }

    /// Stops taking `input`'s sound (the source is told to stop feeding it).
    pub fn release(&mut self, input: Id) {
        let Some(feeder) = self.captures.remove(&input) else { return };
        feeder.attach(None);
        let _ = self.commands.push(ToRt::RemoveInput(crate::audio::node(input)));
    }

    pub fn captured(&self) -> impl Iterator<Item = Id> + '_ {
        self.captures.keys().copied()
    }

    /// Opens an audio interface for `input`, every channel ("" for the default input). A
    /// device delivers small, regular buffers: it needs little buffering.
    pub fn open_device(&mut self, input: Id, device: &str) -> Result<u16, String> {
        // (opened again when the input buffer setting changed)
        let buffer = crate::devices::input_buffer();
        if self.devices.get(&input).is_some_and(|(d, _, b)| d == device && *b == buffer) {
            return Ok(self.devices[&input].1);
        }
        self.close_device(input);
        // macOS hasn't asked about the microphone yet: asked without waiting, opened once
        // answered (`Reconciler::access_answered`)
        if crate::access::hold_back(crate::access::Media::Microphone) {
            return Err("waiting for microphone access".into());
        }
        let devices = self.device_thread.get_or_insert_with(crate::devices::Devices::start);
        let (producer, consumer) = rtrb::RingBuffer::new(RING_FRAMES * 32);
        let stamp = PushStamp::shared();
        let channels = devices.open(input, device, self.sample_rate, producer, stamp.clone())?;
        // two blocks at least: a device's latency is the engine's block (more if it delivers
        // in bigger bursts)
        let rt = RtInput::new(
            crate::audio::node(input),
            consumer,
            stamp,
            channels as usize,
            self.sample_rate,
            self.block,
            self.block * 2,
        );
        let _ = self.commands.push(ToRt::AddInput(rt));
        self.devices.insert(input, (device.to_string(), channels, buffer));
        Ok(channels)
    }

    pub fn close_device(&mut self, input: Id) {
        if self.devices.remove(&input).is_some() {
            if let Some(d) = &self.device_thread {
                d.close(input);
            }
            let _ = self.commands.push(ToRt::RemoveInput(crate::audio::node(input)));
        }
    }

    pub fn open_devices(&self) -> impl Iterator<Item = Id> + '_ {
        self.devices.keys().copied()
    }

    /// Starts recording these multitrack files, sample-aligned, until [`Self::stop_multitrack`]
    /// (from [`begin_multitrack_at`]'s moment, when one was given). Refused while others are being
    /// recorded: one set at a time, and starting another never ends one.
    pub fn start_multitrack(&mut self, specs: Vec<TrackFileSpec>) -> Result<(), String> {
        let from = STEMS_FROM_NS.swap(0, Ordering::Relaxed);
        if self.recorder.is_some() {
            return Err("sound files are being recorded already".into());
        }
        let sample_rate = self.sample_rate;
        let block = self.block;
        let mut writers = Vec::new();
        let mut rts = Vec::new();
        let mut files = Vec::new();
        for spec in &specs {
            let wav = hound::WavSpec {
                channels: spec.channels,
                sample_rate,
                bits_per_sample: if spec.float { 32 } else { 24 },
                sample_format: if spec.float { hound::SampleFormat::Float } else { hound::SampleFormat::Int },
            };
            let writer =
                hound::WavWriter::create(&spec.path, wav).map_err(|e| format!("{}: {e}", spec.path.display()))?;
            // ten seconds of slack for the writer
            let (producer, consumer) = rtrb::RingBuffer::new(sample_rate as usize * 10 * spec.channels as usize);
            let to_system = Resampler::new(spec.channels as usize, 1.0, self.block * 2);
            writers.push((writer, consumer, spec.float, to_system));
            let align = Delay::new(ALIGN_MOST, la::MAX_BLOCK);
            rts.push(MultitrackRt { id: spec.id, tap: spec.tap, channels: spec.channels, ring: producer, align });
            files.push(spec.path.clone());
        }
        STEMS_START_NS.store(0, Ordering::Relaxed);
        STEMS_END_NS.store(u64::MAX, Ordering::Relaxed);
        // a ratio per block: ten seconds of slack, as the files have
        let (ratios, mut ratios_in) = rtrb::RingBuffer::new(sample_rate as usize * 10 / self.block + 16);
        if self.commands.push(ToRt::StartMultitrack(StemsRt { files: rts, ratios, times: StemsTimes::new(from) })).is_err() {
            return Err("the audio engine is busy".into());
        }
        STEMS_RUNNING.store(true, Ordering::Relaxed);
        let stop = Arc::new(AtomicBool::new(false));
        let s = stop.clone();
        let thread = std::thread::Builder::new()
            .name("lightair-track_files".into())
            .spawn(move || {
                let mut frames = 0u64;
                let mut out = vec![0f32; (block * 2 + 64) * 2];
                // block by block: each file's block, brought to the system clock by that block's
                // ratio, every file alike
                // (`last`: the end, with what the resamplers still hold: `due` frames in all)
                let mut due = 0f64;
                let mut drain = |writers: &mut Vec<TrackFileWriter>, frames: &mut u64, last: bool| -> Result<(), String> {
                    let mut tail = if last { 2 } else { 0 };
                    loop {
                        let (ratio, blank) = match ratios_in.pop() {
                            Ok(ratio) => (ratio, false),
                            Err(_) if tail > 0 => (1.0, true),
                            Err(_) => break,
                        };
                        match blank {
                            true => tail -= 1,
                            false => due += block as f64 / ratio,
                        }
                        let room = (due.round() as u64).saturating_sub(*frames) as usize;
                        for (k, (w, ring, float, to_system)) in writers.iter_mut().enumerate() {
                            let ch = w.spec().channels as usize;
                            let want = block * ch;
                            let n = if blank { 0 } else { ring.slots().min(want) };
                            if n > 0 {
                                let chunk = ring.read_chunk(n).map_err(|e| e.to_string())?;
                                let (a, b) = chunk.as_slices();
                                to_system.push_interleaved(a, b);
                                chunk.commit_all();
                            }
                            if n < want {
                                to_system.push_silence((want - n) / ch);
                            }
                            if out.len() < (block * 2 + 64) * ch {
                                out.resize((block * 2 + 64) * ch, 0.0);
                            }
                            let m = to_system.available(ratio).min(out.len() / ch).min(room);
                            let made = to_system.produce_interleaved(ratio, &mut out, m);
                            for &v in &out[..made * ch] {
                                if *float {
                                    w.write_sample(v).map_err(|e| e.to_string())?;
                                } else {
                                    w.write_sample((v.clamp(-1.0, 1.0) * 8_388_607.0) as i32)
                                        .map_err(|e| e.to_string())?;
                                }
                            }
                            if k == 0 {
                                *frames += made as u64;
                            }
                        }
                    }
                    Ok(())
                };
                let mut writers = writers;
                // (each file says how long it is every few seconds: one cut short opens to there)
                let mut said = std::time::Instant::now();
                while !s.load(Ordering::Relaxed) {
                    drain(&mut writers, &mut frames, false)?;
                    if said.elapsed() >= Duration::from_secs(2) {
                        said = std::time::Instant::now();
                        for (w, _, _, _) in &mut writers {
                            w.flush().map_err(|e| e.to_string())?;
                        }
                    }
                    std::thread::sleep(Duration::from_millis(40));
                }
                // the audio thread has stopped feeding: take the rest
                drain(&mut writers, &mut frames, true)?;
                for (w, _, _, _) in writers {
                    w.finalize().map_err(|e| e.to_string())?;
                }
                Ok(MultitrackReport { files, frames, start_ns: STEMS_START_NS.load(Ordering::Relaxed), sample_rate })
            })
            .map_err(|e| e.to_string())?;
        self.recorder = Some(Recorder { stop, thread });
        Ok(())
    }

    /// Pauses or resumes the multitrack files now (no gap: the files just don't get those blocks).
    pub fn pause_multitrack(&mut self, pause: bool) {
        if self.recorder.is_some() {
            let _ = self.commands.push(ToRt::PauseMultitrack(pause, crate::clock::now_ns()));
        }
    }

    /// Stops the multitrack files and finishes writing them.
    pub fn stop_multitrack(&mut self) -> Option<MultitrackReport> {
        let rec = self.recorder.take()?;
        // up to now, or to when the videos beside them ended: what's mixed is from a moment ago
        end_multitrack_at(crate::clock::now_ns());
        let end = STEMS_END_NS.load(Ordering::Relaxed);
        let waited = std::time::Instant::now();
        while MIXED_NS.load(Ordering::Acquire) < end && waited.elapsed() < Duration::from_millis(250) {
            std::thread::sleep(Duration::from_millis(2));
        }
        let _ = self.commands.push(ToRt::StopMultitrack);
        // let the audio thread see it (two blocks), then the writer takes the rest
        std::thread::sleep(Duration::from_millis(15));
        rec.stop.store(true, Ordering::Relaxed);
        STEMS_RUNNING.store(false, Ordering::Relaxed);
        while self.garbage.pop().is_ok() {}
        match rec.thread.join() {
            Ok(Ok(report)) => Some(report),
            Ok(Err(e)) => {
                tracing::error!(%e, "multitrack recording failed");
                None
            }
            Err(_) => None,
        }
    }

    /// Whether the direct monitor's device is open.
    pub fn monitored(&self) -> bool {
        self.monitor.is_some()
    }

    /// Plays `source` (the cue mix, or [`la::PROGRAM`]) straight to output `device` ("" for
    /// the default), with a few milliseconds of buffering; `None` stops it.
    pub fn set_headphones(&mut self, monitor: Option<(String, la::NodeId)>) -> Result<(), String> {
        if monitor == self.monitor {
            return Ok(());
        }
        let _ = self.commands.push(ToRt::Monitor(None));
        if let Some(d) = &self.device_thread {
            d.close_output();
        }
        self.monitor = None;
        let Some((device, source)) = monitor else {
            return Ok(());
        };
        let (producer, consumer) = rtrb::RingBuffer::new(monitor_ring(self.block));
        let devices = self.device_thread.get_or_insert_with(crate::devices::Devices::start);
        // the mixer runs on this device's clock
        let clock = Arc::new(crate::devices::OutputClock::default());
        match devices.open_main_output(&device, self.sample_rate, consumer, clock.clone()) {
            Ok(()) => {
                let _ = self.commands.push(ToRt::Monitor(Some((source, producer, clock))));
                self.monitor = Some((device, source));
                Ok(())
            }
            Err(e) => Err(e),
        }
    }

    /// Plays each of `wanted` (a mix's node, an output device) on that device, besides
    /// everything else; outputs no longer wanted close. Returns what couldn't open.
    pub fn set_extra_outputs(&mut self, wanted: Vec<(la::NodeId, String)>) -> Vec<String> {
        if wanted == self.extras {
            return Vec::new();
        }
        let devices = self.device_thread.get_or_insert_with(crate::devices::Devices::start);
        for (node, _) in &self.extras {
            devices.close_extra(*node);
        }
        let mut rings = Vec::new();
        let mut opened = Vec::new();
        let mut failed = Vec::new();
        for (node, device) in wanted {
            let (producer, consumer) = rtrb::RingBuffer::new(monitor_ring(self.block));
            match devices.open_extra(node, &device, self.sample_rate, consumer) {
                Ok(()) => {
                    // its own clock: kept two blocks and a bit ahead of it, resampled to stay so
                    let out = DriftOutput::new(self.sample_rate, self.block, self.block * 2 + 256);
                    rings.push(ExtraRt { src: node, ring: producer, out });
                    opened.push((node, device));
                }
                Err(e) => failed.push(format!("{device}: {e}")),
            }
        }
        let _ = self.commands.push(ToRt::Extras(rings));
        // (what failed is tried again when the mixer next changes)
        self.extras = opened;
        failed
    }

    /// A strip's sound to listen to (the co-host hears it): mono at [`LISTEN_RATE`], from `tap`
    /// (silent while `muted`). Stops when the consumer is dropped, or this engine stops (the
    /// consumer is then abandoned).
    pub fn listen(&mut self, id: la::NodeId, tap: la::Tap, muted: Arc<AtomicBool>) -> rtrb::Consumer<i16> {
        let (ring, consumer) = rtrb::RingBuffer::new(LISTEN_RATE as usize * 4);
        let step = LISTEN_RATE as f64 / self.sample_rate as f64;
        let l = ListenRt { id, tap, muted, ring, step, phase: 0.0, sum: 0.0, count: 0 };
        let _ = self.commands.push(ToRt::Listen(l));
        consumer
    }

    /// Which tracks' meter cells (the mixer UI's) show which engine strips.
    pub fn set_meter_cells(&mut self, cells: Vec<(la::NodeId, Arc<crate::meters::MeterCell>)>) {
        let pairs = cells.into_iter().map(|(id, cell)| (self.engine.meter(id), cell)).collect();
        *self.cells.lock() = pairs;
    }
}

impl Drop for AudioHost {
    fn drop(&mut self) {
        self.stop_multitrack();
        self.device_thread = None; // closes the device streams
        let inputs: Vec<_> = self.captures.keys().copied().collect();
        for i in inputs {
            self.release(i);
        }
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        if let Some(t) = self.pump.take() {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
mod tests;
